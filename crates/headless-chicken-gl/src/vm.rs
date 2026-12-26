//! The machine that runs compiled shaders.
//!
//! A shader is a flat list of operations on registers. Every register holds
//! one 32-bit value for each of sixteen lanes (sixteen vertices, or four
//! blocks of 2x2 pixels), so one dispatch does the work of sixteen and the
//! inner loops become vector instructions. Control flow uses masks: lanes
//! that did not take a branch keep running along but their writes to
//! variables are held back.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::math;
use crate::texture::Sampler;

/// Lanes in a register.
pub(crate) const N: usize = 16;
/// One 32-bit value per lane: a float or an integer by its bits, or a
/// boolean as all zeros or all ones.
pub(crate) type Lane = [u32; N];
const ZERO: Lane = [0; N];
/// Index of a register.
pub(crate) type R = u16;
/// Stands for "no register".
pub(crate) const NONE: R = R::MAX;
/// Added to a base register, leads to nothing; see [`Op::Index`].
const OUTSIDE: u32 = 1 << 24;
/// Work done between two looks at the stop flag, in units of about 5 ns.
const POLL_EVERY: u64 = 200_000;

#[inline(always)]
fn f(v: u32) -> f32 {
    f32::from_bits(v)
}
#[inline(always)]
fn b(v: f32) -> u32 {
    v.to_bits()
}
#[inline(always)]
fn t(v: bool) -> u32 {
    if v { u32::MAX } else { 0 }
}
#[inline(always)]
fn i(v: u32) -> i32 {
    v as i32
}

/// Defines a kind of operation. Each takes up to three values, called by
/// the names in brackets; `lanes` works on whole registers.
macro_rules! operations {
    ($(#[$doc:meta])* $kind:ident ($x:ident, $y:ident, $z:ident) $($name:ident => $e:expr;)*) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum $kind { $($name),* }

        impl $kind {
            #[inline(always)]
            #[allow(unused_variables)] // most operations take fewer values
            fn lanes(self, $x: &Lane, $y: &Lane, $z: &Lane) -> Lane {
                match self {
                    $($kind::$name => {
                        let mut out = [0u32; N];
                        // Indices, because chained iterators do not vectorize.
                        #[allow(clippy::needless_range_loop)]
                        for n in 0..N {
                            let ($x, $y, $z) = ($x[n], $y[n], $z[n]);
                            out[n] = $e;
                        }
                        out
                    })*
                }
            }

            /// The result for single values, used to fold constants.
            #[allow(unused_variables)]
            pub(crate) fn scalar(self, $x: u32, $y: u32, $z: u32) -> u32 {
                match self { $($kind::$name => $e),* }
            }
        }
    };
}

operations! {
    /// Operations on one value.
    Un (x, y, z)
    FNeg => x ^ 0x8000_0000;
    FAbs => x & 0x7FFF_FFFF;
    Sign => b(if f(x) > 0.0 { 1.0 } else if f(x) < 0.0 { -1.0 } else { 0.0 });
    Floor => b(math::floor(f(x)));
    Ceil => b(-math::floor(-f(x)));
    Fract => b(f(x) - math::floor(f(x)));
    Trunc => b(math::floor(f(x).abs()).copysign(f(x)));
    Round => b(math::floor(f(x) + 0.5));
    RoundEven => b(f(x).round_ties_even());
    Sqrt => b(f(x).sqrt());
    InvSqrt => b(1.0 / f(x).sqrt());
    Sin => b(math::sin(f(x)));
    Cos => b(math::cos(f(x)));
    Tan => b(math::tan(f(x)));
    Asin => b(math::asin(f(x)));
    Acos => b(math::acos(f(x)));
    Atan => b(math::atan(f(x)));
    Exp => b(math::exp(f(x)));
    Ln => b(math::ln(f(x)));
    Exp2 => b(math::exp2(f(x)));
    Log2 => b(math::log2(f(x)));
    Sinh => b(f(x).sinh());
    Cosh => b(f(x).cosh());
    Tanh => b(f(x).tanh());
    Asinh => b(f(x).asinh());
    Acosh => b(f(x).acosh());
    Atanh => b(f(x).atanh());
    IsNan => t(f(x).is_nan());
    IsInf => t(f(x).is_infinite());
    INeg => x.wrapping_neg();
    IAbs => i(x).wrapping_abs() as u32;
    ISign => i(x).signum() as u32;
    Not => !x;
    F2I => f(x) as i32 as u32;
    F2U => f(x) as i64 as u32;
    I2F => b(i(x) as f32);
    U2F => b(x as f32);
    B2F => x & 0x3F80_0000;
    B2I => x & 1;
    F2B => t(f(x) != 0.0);
    I2B => t(x != 0);
}

operations! {
    /// Operations on two values.
    Bin (x, y, z)
    FAdd => b(f(x) + f(y));
    FSub => b(f(x) - f(y));
    FMul => b(f(x) * f(y));
    FDiv => b(f(x) / f(y));
    FMin => if f(y) < f(x) { y } else { x };
    FMax => if f(x) < f(y) { y } else { x };
    FMod => b(math::modulo(f(x), f(y)));
    Pow => b(math::pow(f(x), f(y)));
    Atan2 => b(math::atan2(f(x), f(y)));
    Step => b(if f(y) < f(x) { 0.0 } else { 1.0 });
    FEq => t(f(x) == f(y));
    FNe => t(f(x) != f(y));
    FLt => t(f(x) < f(y));
    FLe => t(f(x) <= f(y));
    IAdd => x.wrapping_add(y);
    ISub => x.wrapping_sub(y);
    IMul => x.wrapping_mul(y);
    IDiv => if y == 0 { 0 } else { i(x).wrapping_div(i(y)) as u32 };
    IRem => if y == 0 { 0 } else { i(x).wrapping_rem(i(y)) as u32 };
    UDiv => x.checked_div(y).unwrap_or(0);
    URem => x.checked_rem(y).unwrap_or(0);
    IMin => i(x).min(i(y)) as u32;
    IMax => i(x).max(i(y)) as u32;
    UMin => x.min(y);
    UMax => x.max(y);
    And => x & y;
    Or => x | y;
    Xor => x ^ y;
    Shl => x.wrapping_shl(y);
    IShr => i(x).wrapping_shr(y) as u32;
    UShr => x.wrapping_shr(y);
    IEq => t(x == y);
    INe => t(x != y);
    ILt => t(i(x) < i(y));
    ILe => t(i(x) <= i(y));
    ULt => t(x < y);
    ULe => t(x <= y);
}

operations! {
    /// Operations on three values.
    Tri (x, y, z)
    Mad => b(f(x) * f(y) + f(z));
    Clamp => {
        let low = if f(x) < f(y) { f(y) } else { f(x) };
        b(if f(z) < low { f(z) } else { low })
    };
    Mix => b(f(x) * (1.0 - f(z)) + f(y) * f(z));
    Smoothstep => {
        let s = (f(z) - f(x)) / (f(y) - f(x));
        let s = if s > 0.0 { s } else { 0.0 };
        let s = if s < 1.0 { s } else { 1.0 };
        b(s * s * (3.0 - 2.0 * s))
    };
    // `x ? y : z`
    Select => (x & y) | (!x & z);
}

/// One step of a compiled shader. The first register is the destination.
/// `slot`s are places where masks are kept; `to` is an index into the code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Op {
    Un(Un, R, R),
    Bin(Bin, R, R, R),
    Tri(Tri, R, R, R, R),
    Mov(R, R),
    /// Copies only in the lanes that are running.
    MovMasked(R, R),
    /// `d = i * stride`, or a value leading nowhere unless `0 <= i < count`.
    Index {
        d: R,
        i: R,
        count: u16,
        stride: u16,
    },
    /// Reads the register `base + off`, 0 if there is none.
    Load {
        d: R,
        base: R,
        off: R,
    },
    /// Writes the register `base + off` in the lanes that are running.
    Store {
        base: R,
        off: R,
        s: R,
    },
    /// Difference to the pixel on the right.
    Dx(R, R),
    /// Difference to the pixel above.
    Dy(R, R),
    /// Samples a flat texture into four registers.
    Tex {
        d: R,
        s: R,
        u: R,
        v: R,
        lod: R,
    },
    /// Samples a cube texture into four registers.
    TexCube {
        d: R,
        s: R,
        u: R,
        v: R,
        w: R,
    },
    /// Reads one texel into four registers.
    Fetch {
        d: R,
        s: R,
        x: R,
        y: R,
        lod: R,
    },
    /// Width and height of a texture level.
    Size {
        d: R,
        s: R,
        lod: R,
    },
    /// Runs on with the lanes where `c` holds; keeps all in `slot` and the
    /// others in `slot + 1`.
    If {
        c: R,
        slot: u8,
        to: u32,
    },
    /// Switches to the lanes kept in `slot + 1`.
    Else {
        slot: u8,
        to: u32,
    },
    /// Keeps the running lanes in `slot`.
    Save(u8),
    /// Goes back to the lanes kept in `slot`.
    Restore(u8),
    /// Keeps the running lanes in `slot` and `slot + 1`.
    LoopBegin(u8),
    /// Leaves the loop in the lanes where `c` does not hold.
    LoopTest {
        c: R,
        slot: u8,
        to: u32,
    },
    /// Brings back the lanes that used `continue`.
    LoopNext {
        slot: u8,
        to: u32,
    },
    /// Jumps back to the start of a loop, whose body costs `cost`.
    LoopBack {
        to: u32,
        cost: u32,
    },
    /// Removes the running lanes from the slots `from..to`.
    Kill {
        from: u8,
        to: u8,
        discard: bool,
    },
    /// Jumps if no lane is running.
    JumpNone(u32),
}

impl Op {
    /// The one register this operation writes and nothing else, if it is
    /// plain arithmetic.
    pub(crate) fn plain_dst(&mut self) -> Option<&mut R> {
        match self {
            Op::Un(_, d, _)
            | Op::Bin(_, d, ..)
            | Op::Tri(_, d, ..)
            | Op::Mov(d, _)
            | Op::Index { d, .. }
            | Op::Load { d, .. }
            | Op::Dx(d, _)
            | Op::Dy(d, _) => Some(d),
            _ => None,
        }
    }

    /// Whether a plain operation may read a register.
    pub(crate) fn may_read(&self, r: R) -> bool {
        match *self {
            Op::Un(_, _, x) | Op::Mov(_, x) | Op::Dx(_, x) | Op::Dy(_, x) => x == r,
            Op::Bin(_, _, x, y) => x == r || y == r,
            Op::Tri(_, _, x, y, z) => x == r || y == r || z == r,
            Op::Index { i, .. } => i == r,
            _ => true,
        }
    }

    /// Changes every register index.
    pub(crate) fn remap(&mut self, map: impl Fn(R) -> R) {
        let all = |rs: &mut [&mut R]| {
            for r in rs {
                **r = map(**r);
            }
        };
        match self {
            Op::Un(_, d, x) | Op::Mov(d, x) | Op::MovMasked(d, x) | Op::Dx(d, x) | Op::Dy(d, x) => {
                all(&mut [d, x]);
            }
            Op::Bin(_, d, x, y) => all(&mut [d, x, y]),
            Op::Tri(_, d, x, y, z) => all(&mut [d, x, y, z]),
            Op::Index { d, i, .. } => all(&mut [d, i]),
            Op::Load { d, base, off } => all(&mut [d, base, off]),
            Op::Store { base, off, s } => all(&mut [base, off, s]),
            Op::Tex { d, s, u, v, lod } => all(&mut [d, s, u, v, lod]),
            Op::TexCube { d, s, u, v, w } => all(&mut [d, s, u, v, w]),
            Op::Fetch { d, s, x, y, lod } => all(&mut [d, s, x, y, lod]),
            Op::Size { d, s, lod } => all(&mut [d, s, lod]),
            Op::If { c, .. } | Op::LoopTest { c, .. } => all(&mut [c]),
            _ => {}
        }
    }

    /// Rough cost for the work budget; 1 is a simple operation.
    pub(crate) fn cost(&self) -> u32 {
        match self {
            Op::Tex { .. } | Op::TexCube { .. } => 40,
            Op::Fetch { .. } | Op::Size { .. } => 10,
            Op::Load { .. } | Op::Store { .. } => 4,
            Op::Bin(Bin::Pow | Bin::Atan2 | Bin::IDiv | Bin::IRem | Bin::UDiv | Bin::URem, ..) => {
                10
            }
            Op::Un(k, ..) if *k as u32 >= Un::Sin as u32 && *k as u32 <= Un::Log2 as u32 => 8,
            Op::Un(k, ..) if *k as u32 >= Un::Sinh as u32 && *k as u32 <= Un::Atanh as u32 => 30,
            _ => 1,
        }
    }
}

/// Counts the work of one draw call across threads and carries the request
/// to stop it.
#[derive(Debug)]
pub(crate) struct Gate {
    stopped: AtomicBool,
    spent: AtomicU64,
    limit: u64,
}

impl Gate {
    pub(crate) fn new(limit: u64) -> Self {
        Self {
            stopped: AtomicBool::new(false),
            spent: AtomicU64::new(0),
            limit,
        }
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

/// One thread's view of the [`Gate`]. Only the thread that made the draw
/// call can ask the caller whether to stop; the others see the flag.
pub(crate) struct Meter<'a> {
    pub(crate) gate: &'a Gate,
    pub(crate) ask: Option<&'a dyn Fn() -> bool>,
    pending: u64,
}

impl<'a> Meter<'a> {
    pub(crate) fn new(gate: &'a Gate, ask: Option<&'a dyn Fn() -> bool>) -> Self {
        Self {
            gate,
            ask,
            pending: 0,
        }
    }

    /// Counts work; false means stop.
    #[inline(always)]
    pub(crate) fn spend(&mut self, cost: u64) -> bool {
        self.pending += cost;
        if self.pending < POLL_EVERY {
            return true;
        }
        self.poll()
    }

    /// Looks at the limits now; false means stop.
    #[cold]
    pub(crate) fn poll(&mut self) -> bool {
        let before = self.gate.spent.fetch_add(self.pending, Ordering::Relaxed);
        if before.saturating_add(self.pending) > self.gate.limit
            || self.ask.is_some_and(|ask| ask())
        {
            self.gate.stop();
        }
        self.pending = 0;
        !self.gate.is_stopped()
    }
}

const BIT: Lane = {
    let mut bits = [0; N];
    let mut n = 0;
    while n < N {
        bits[n] = 1 << n;
        n += 1;
    }
    bits
};

/// The lanes of a boolean register as bits.
#[inline(always)]
fn to_bits(c: &Lane) -> u16 {
    let mut bits = 0;
    for (c, bit) in c.iter().zip(&BIT) {
        bits |= c & bit;
    }
    bits as u16
}

/// Registers and masks of one thread.
pub(crate) struct Machine<'a> {
    pub(crate) regs: Vec<Lane>,
    masks: [u16; 256],
    /// Lanes that are running.
    live: u16,
    /// Lanes that used `discard`.
    pub(crate) dead: u16,
    units: &'a [Option<Sampler<'a>>],
}

impl<'a> Machine<'a> {
    pub(crate) fn new(regs: usize, units: &'a [Option<Sampler<'a>>]) -> Self {
        Self {
            regs: vec![[0; N]; regs],
            masks: [0; 256],
            live: 0,
            dead: 0,
            units,
        }
    }

    #[inline(always)]
    fn at(&self, r: R) -> &Lane {
        self.regs.get(usize::from(r)).unwrap_or(&ZERO)
    }

    /// A copy of a register, 0 if there is none.
    #[inline(always)]
    pub(crate) fn get(&self, r: R) -> Lane {
        *self.at(r)
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, r: R, v: Lane) {
        if let Some(to) = self.regs.get_mut(usize::from(r)) {
            *to = v;
        }
    }

    fn unit(&self, s: R, cube: bool) -> Option<&'a Sampler<'a>> {
        // A sampler has the same value in every lane.
        let unit = self.get(s)[0] as usize;
        self.units.get(unit)?.as_ref().filter(|u| u.cube == cube)
    }

    fn set_colors(&mut self, d: R, colors: &[[f32; 4]; N]) {
        for channel in 0..4 {
            let mut out = [0; N];
            for (o, color) in out.iter_mut().zip(colors) {
                *o = b(color[channel]);
            }
            self.set(d.wrapping_add(channel as u16), out);
        }
    }

    /// The level of detail of each 2x2 block, from how far apart the
    /// coordinates of its pixels are in texels.
    fn lods(&self, coords: &[(Lane, f32)]) -> [f32; N] {
        let mut out = [0.0; N];
        for (quad, lods) in out.chunks_exact_mut(4).enumerate() {
            let at = quad * 4;
            let (mut across, mut up) = (0.0, 0.0);
            for (lane, size) in coords {
                let dx = (f(lane[at + 1]) - f(lane[at])) * size;
                let dy = (f(lane[at + 2]) - f(lane[at])) * size;
                across += dx * dx;
                up += dy * dy;
            }
            lods.fill(0.5 * math::log2(f32::max(across, up)));
        }
        out
    }

    /// Runs a shader with the given lanes. Returns false if it was stopped.
    pub(crate) fn run(&mut self, code: &[Op], lanes: u16, meter: &mut Meter<'_>) -> bool {
        self.live = lanes;
        self.dead = 0;
        let mut pc = 0usize;
        while let Some(op) = code.get(pc) {
            pc += 1;
            match *op {
                Op::Bin(k, d, x, y) => {
                    let v = k.lanes(self.at(x), self.at(y), &ZERO);
                    self.set(d, v);
                }
                Op::Tri(k, d, x, y, z) => {
                    let v = k.lanes(self.at(x), self.at(y), self.at(z));
                    self.set(d, v);
                }
                Op::Un(k, d, x) => {
                    let v = k.lanes(self.at(x), &ZERO, &ZERO);
                    self.set(d, v);
                }
                Op::Mov(d, x) => self.set(d, self.get(x)),
                Op::MovMasked(d, x) => {
                    let x = self.get(x);
                    let live = u32::from(self.live);
                    if let Some(d) = self.regs.get_mut(usize::from(d)) {
                        for n in 0..N {
                            let m = t(live & BIT[n] != 0);
                            d[n] = (x[n] & m) | (d[n] & !m);
                        }
                    }
                }
                Op::Index {
                    d,
                    i,
                    count,
                    stride,
                } => {
                    let v = self.get(i).map(|i| {
                        if i < u32::from(count) {
                            i * u32::from(stride)
                        } else {
                            OUTSIDE
                        }
                    });
                    self.set(d, v);
                }
                Op::Load { d, base, off } => {
                    let off = self.get(off);
                    let first = off[0];
                    let at = |off: u32| self.regs.get((u32::from(base) + off) as usize);
                    let v = if off.iter().all(|o| *o == first) {
                        at(first).copied().unwrap_or_default()
                    } else {
                        std::array::from_fn(|n| at(off[n]).map_or(0, |r| r[n]))
                    };
                    self.set(d, v);
                }
                Op::Store { base, off, s } => {
                    let (off, s) = (self.get(off), self.get(s));
                    for n in 0..N {
                        if self.live >> n & 1 != 0 {
                            let at = (u32::from(base) + off[n]) as usize;
                            if let Some(r) = self.regs.get_mut(at) {
                                r[n] = s[n];
                            }
                        }
                    }
                }
                Op::Dx(d, x) => {
                    let x = self.get(x);
                    let v = std::array::from_fn(|n| b(f(x[n | 1]) - f(x[n & !1])));
                    self.set(d, v);
                }
                Op::Dy(d, x) => {
                    let x = self.get(x);
                    let v = std::array::from_fn(|n| b(f(x[n | 2]) - f(x[n & !2])));
                    self.set(d, v);
                }
                Op::Tex { d, s, u, v, lod } => {
                    let mut out = [[0.0, 0.0, 0.0, 1.0]; N];
                    if let Some(unit) = self.unit(s, false) {
                        let (u, v) = (self.get(u), self.get(v));
                        let lods = if lod != NONE {
                            self.get(lod).map(f)
                        } else if unit.needs_lod() {
                            let (w, h) = unit.size(0);
                            self.lods(&[(u, w as f32), (v, h as f32)])
                        } else {
                            [0.0; N]
                        };
                        for (n, out) in out.iter_mut().enumerate() {
                            if self.live >> n & 1 != 0 {
                                *out = unit.sample(0, f(u[n]), f(v[n]), lods[n]);
                            }
                        }
                    }
                    self.set_colors(d, &out);
                }
                Op::TexCube { d, s, u, v, w } => {
                    let mut out = [[0.0, 0.0, 0.0, 1.0]; N];
                    if let Some(unit) = self.unit(s, true) {
                        let (u, v, w) = (self.get(u), self.get(v), self.get(w));
                        let lods = if unit.needs_lod() {
                            let half = unit.size(0).0 as f32 * 0.5;
                            self.lods(&[(u, half), (v, half), (w, half)])
                        } else {
                            [0.0; N]
                        };
                        for (n, out) in out.iter_mut().enumerate() {
                            *out = unit.sample_cube(f(u[n]), f(v[n]), f(w[n]), lods[n]);
                        }
                    }
                    self.set_colors(d, &out);
                }
                Op::Fetch { d, s, x, y, lod } => {
                    let (x, y, lod) = (self.get(x), self.get(y), self.get(lod));
                    let levels = self.unit(s, false).map(|u| u.faces[0]).unwrap_or_default();
                    let out = std::array::from_fn(|n| {
                        levels
                            .get(lod[n] as usize)
                            .map_or([0.0; 4], |image| image.texel(x[n], y[n]))
                    });
                    self.set_colors(d, &out);
                }
                Op::Size { d, s, lod } => {
                    let lod = self.get(lod)[0] as usize;
                    let (w, h) = self.unit(s, false).map_or((0, 0), |u| u.size(lod));
                    self.set(d, [w; N]);
                    self.set(d.wrapping_add(1), [h; N]);
                }
                Op::If { c, slot, to } => {
                    let c = to_bits(&self.get(c));
                    self.masks[usize::from(slot)] = self.live;
                    self.masks[usize::from(slot.wrapping_add(1))] = self.live & !c;
                    self.live &= c;
                    if self.live == 0 {
                        pc = to as usize;
                    }
                }
                Op::Else { slot, to } => {
                    self.live = self.masks[usize::from(slot.wrapping_add(1))];
                    if self.live == 0 {
                        pc = to as usize;
                    }
                }
                Op::Save(slot) => self.masks[usize::from(slot)] = self.live,
                Op::Restore(slot) => self.live = self.masks[usize::from(slot)],
                Op::LoopBegin(slot) => {
                    self.masks[usize::from(slot)] = self.live;
                    self.masks[usize::from(slot.wrapping_add(1))] = self.live;
                }
                Op::LoopTest { c, slot, to } => {
                    self.live &= to_bits(&self.get(c));
                    self.masks[usize::from(slot.wrapping_add(1))] = self.live;
                    if self.live == 0 {
                        pc = to as usize;
                    }
                }
                Op::LoopNext { slot, to } => {
                    self.live = self.masks[usize::from(slot.wrapping_add(1))];
                    if self.live == 0 {
                        pc = to as usize;
                    }
                }
                Op::LoopBack { to, cost } => {
                    if !meter.spend(u64::from(cost)) {
                        return false;
                    }
                    pc = to as usize;
                }
                Op::Kill { from, to, discard } => {
                    for slot in from..to {
                        self.masks[usize::from(slot)] &= !self.live;
                    }
                    if discard {
                        self.dead |= self.live;
                    }
                    self.live = 0;
                }
                Op::JumpNone(to) => {
                    if self.live == 0 {
                        pc = to as usize;
                    }
                }
            }
        }
        true
    }
}
