//! Turns shaded vertices into pixels: clipping, triangle, line and point
//! coverage, interpolation, the depth test and blending.
//!
//! The target is cut into bands of rows, and each thread takes the next
//! band until none is left. Within a band the shapes are drawn in order, so
//! the picture does not depend on the number of threads.

use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use crate::compile::Module;
use crate::consts as gl;
use crate::texture::{Sampler, to_byte};
use crate::vm::{Gate, Machine, Meter, N, R};

/// Values of a shaded vertex in front of its varyings: position and size.
pub(crate) const HEAD: usize = 5;
/// Largest point, in pixels.
pub(crate) const MAX_POINT: f32 = 1024.0;
/// How far outside the picture a triangle may reach before it is clipped,
/// in multiples of the viewport.
const GUARD: f32 = 8.0;
/// Fractions of a pixel in vertex positions.
const STEPS: f64 = 256.0;
/// Rows of a band when several threads draw.
const BAND_ROWS: usize = 32;
/// Work (see [`crate::vm::Op::cost`]) that is worth one more thread.
const WORK_PER_THREAD: u64 = 60_000;

/// A varying on its way from a register of the vertex shader to one of the
/// fragment shader.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Route {
    pub(crate) from: R,
    pub(crate) to: R,
    pub(crate) flat: bool,
}

/// Blend function and equation, for color and for alpha.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Blend {
    pub(crate) source: [u32; 2],
    pub(crate) target: [u32; 2],
    pub(crate) equation: [u32; 2],
    pub(crate) constant: [f32; 4],
}

/// Everything about a draw call that does not depend on the shapes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Settings {
    pub(crate) width: i32,
    pub(crate) height: i32,
    /// Left, bottom, right, top of the part that may change.
    pub(crate) clip: [i32; 4],
    pub(crate) viewport: [i32; 4],
    pub(crate) depth_range: [f32; 2],
    /// Comparison, if the depth test is on.
    pub(crate) depth_test: Option<u32>,
    pub(crate) depth_write: bool,
    pub(crate) blend: Option<Blend>,
    pub(crate) color_mask: [bool; 4],
    /// The target has no alpha channel.
    pub(crate) opaque: bool,
    /// Side to leave out: `FRONT`, `BACK` or `FRONT_AND_BACK`.
    pub(crate) cull: Option<u32>,
    pub(crate) front_is_ccw: bool,
    /// Factor and units of the polygon offset.
    pub(crate) offset: Option<[f32; 2]>,
}

/// The color storage of a target.
pub(crate) enum Colors<'a> {
    U8(&'a mut [u8]),
    F32(&'a mut [f32]),
}

/// `a + b * x + c * y`, with x and y counted from the origin of the shape.
type Plane = [f32; 3];

#[derive(Debug, Clone, Copy)]
struct Edge {
    a: i64,
    b: i64,
    c: i64,
}

#[derive(Debug, Clone, Copy)]
enum Shape {
    Triangle([Edge; 3]),
    /// The bounds are filled completely.
    Point,
    /// One pixel for each step along x or y.
    Line {
        along_x: bool,
        /// Position on the other axis at the origin, and its change.
        start: f32,
        slope: f32,
    },
}

#[derive(Debug, Clone, Copy)]
struct Prim {
    shape: Shape,
    /// Left, bottom, right, top in pixels.
    bounds: [i32; 4],
    origin: [f32; 2],
    depth: Plane,
    /// One over w.
    inverse_w: Plane,
    first_plane: u32,
    front: bool,
}

/// Shapes ready to be drawn.
#[derive(Default)]
pub(crate) struct Prims {
    list: Vec<Prim>,
    planes: Vec<Plane>,
}

/// A vertex after the vertex shader: position, size, varyings as bits.
type Vertex<'a> = &'a [u32];

fn at(v: Vertex<'_>, i: usize) -> f32 {
    f32::from_bits(v.get(i).copied().unwrap_or(0))
}

/// Distances to the planes that shapes are clipped at; negative is outside.
fn distances(v: Vertex<'_>) -> [f32; 7] {
    let [x, y, z, w] = [at(v, 0), at(v, 1), at(v, 2), at(v, 3)];
    [
        w - 1e-6,
        w + z,
        w - z,
        GUARD * w + x,
        GUARD * w - x,
        GUARD * w + y,
        GUARD * w - y,
    ]
}

/// The position after division, in pixels, with depth and 1/w.
struct Screen {
    x: f64,
    y: f64,
    z: f64,
    w: f64,
}

impl Screen {
    /// Whether the position is one that clipping can leave. Rounding of
    /// absurdly large input may break that.
    fn is_sane(&self) -> bool {
        self.x.abs() < 1e6 && self.y.abs() < 1e6
    }
}

/// Builds [`Prims`] from shaded vertices.
pub(crate) struct Assembler<'a> {
    pub(crate) settings: &'a Settings,
    pub(crate) routes: &'a [Route],
    /// The fragment shader wants `gl_PointCoord`.
    pub(crate) point_coord: bool,
    pub(crate) prims: Prims,
}

impl Assembler<'_> {
    fn screen(&self, v: Vertex<'_>) -> Screen {
        let s = self.settings;
        let w = 1.0 / f64::from(at(v, 3));
        let place = |i: usize, start: i32, size: i32| {
            let half = f64::from(size) * 0.5;
            let p = f64::from(at(v, i)) * w * half + half + f64::from(start);
            // Fixed fractions make shared edges agree exactly.
            (p * STEPS).round() / STEPS
        };
        let [near, far] = s.depth_range.map(f64::from);
        let depth = f64::from(at(v, 2)) * w;
        Screen {
            x: place(0, s.viewport[0], s.viewport[2]),
            y: place(1, s.viewport[1], s.viewport[3]),
            z: depth * (far - near) * 0.5 + (far + near) * 0.5,
            w,
        }
    }

    fn inside(&self, bounds: [i32; 4], in_viewport: bool) -> Option<[i32; 4]> {
        let s = self.settings;
        let mut clip = s.clip;
        if in_viewport {
            let [x, y, w, h] = s.viewport;
            clip = [
                clip[0].max(x),
                clip[1].max(y),
                clip[2].min(x.saturating_add(w)),
                clip[3].min(y.saturating_add(h)),
            ];
        }
        let b = [
            bounds[0].max(clip[0]),
            bounds[1].max(clip[1]),
            bounds[2].min(clip[2]),
            bounds[3].min(clip[3]),
        ];
        (b[0] < b[2] && b[1] < b[3]).then_some(b)
    }

    /// Adds a point.
    pub(crate) fn point(&mut self, v: Vertex<'_>) {
        let [x, y, z, w, size] = [at(v, 0), at(v, 1), at(v, 2), at(v, 3), at(v, 4)];
        let visible = w > 0.0 && x.abs() <= w && y.abs() <= w && z.abs() <= w && size > 0.0;
        if !visible {
            return;
        }
        let size = size.clamp(1.0, MAX_POINT);
        let p = self.screen(v);
        let half = f64::from(size) * 0.5;
        let edge = |v: f64| (v - 0.5).ceil() as i32;
        let bounds = [
            edge(p.x - half),
            edge(p.y - half),
            edge(p.x + half),
            edge(p.y + half),
        ];
        let Some(bounds) = self.inside(bounds, false) else {
            return;
        };
        let first_plane = self.prims.planes.len() as u32;
        for (i, route) in self.routes.iter().enumerate() {
            let bits = v.get(HEAD + i).copied().unwrap_or(0);
            let value = f32::from_bits(bits);
            let value = if route.flat {
                value
            } else {
                value * p.w as f32
            };
            self.prims.planes.push([value, 0.0, 0.0]);
        }
        if self.point_coord {
            // Multiplied by w when used, like every plane.
            let scale = p.w as f32;
            self.prims.planes.push([0.5 * scale, scale / size, 0.0]);
            self.prims.planes.push([0.5 * scale, 0.0, -scale / size]);
        }
        self.prims.list.push(Prim {
            shape: Shape::Point,
            bounds,
            origin: [p.x as f32, p.y as f32],
            depth: [p.z as f32, 0.0, 0.0],
            inverse_w: [p.w as f32, 0.0, 0.0],
            first_plane,
            front: true,
        });
    }

    fn no_point_coord(&mut self) {
        if self.point_coord {
            self.prims.planes.extend([[0.0; 3]; 2]);
        }
    }

    /// Adds a line.
    pub(crate) fn line(&mut self, a: Vertex<'_>, b: Vertex<'_>) {
        let (da, db) = (distances(a), distances(b));
        let (mut from, mut to) = (0f32, 1f32);
        for (da, db) in da.into_iter().zip(db) {
            if da.is_nan() || db.is_nan() || (da < 0.0 && db < 0.0) {
                return;
            }
            let t = da / (da - db);
            if da < 0.0 {
                from = from.max(t);
            } else if db < 0.0 {
                to = to.min(t);
            }
        }
        if from >= to {
            return;
        }
        let part = |t: f32| -> Vec<u32> {
            a.iter()
                .zip(b)
                .map(|(a, b)| {
                    let (a, b) = (f32::from_bits(*a), f32::from_bits(*b));
                    (a + (b - a) * t).to_bits()
                })
                .collect()
        };
        let provoking = b;
        let (start, end) = (part(from), part(to));
        let (p, q) = (self.screen(&start), self.screen(&end));
        if !p.is_sane() || !q.is_sane() {
            return;
        }
        let (dx, dy) = (q.x - p.x, q.y - p.y);
        let along_x = dx.abs() >= dy.abs();
        let (major, minor, first, last) = if along_x {
            (dx, dy, p.x, q.x)
        } else {
            (dy, dx, p.y, q.y)
        };
        if major == 0.0 {
            return;
        }
        let edge = |v: f64| (v - 0.5).ceil() as i32;
        let span = [edge(first.min(last)), edge(first.max(last))];
        let side = if along_x { [p.y, q.y] } else { [p.x, q.x] };
        let reach = [
            side[0].min(side[1]).floor() as i32,
            side[0].max(side[1]).floor() as i32 + 1,
        ];
        let bounds = if along_x {
            [span[0], reach[0], span[1], reach[1]]
        } else {
            [reach[0], span[0], reach[1], span[1]]
        };
        let Some(bounds) = self.inside(bounds, true) else {
            return;
        };
        let plane = |a: f64, b: f64| -> Plane {
            let change = ((b - a) / major) as f32;
            if along_x {
                [a as f32, change, 0.0]
            } else {
                [a as f32, 0.0, change]
            }
        };
        let first_plane = self.prims.planes.len() as u32;
        for (i, route) in self.routes.iter().enumerate() {
            let i = HEAD + i;
            self.prims.planes.push(if route.flat {
                [at(provoking, i), 0.0, 0.0]
            } else {
                let (a, b) = (f64::from(at(&start, i)), f64::from(at(&end, i)));
                plane(a * p.w, b * q.w)
            });
        }
        self.no_point_coord();
        self.prims.list.push(Prim {
            shape: Shape::Line {
                along_x,
                start: side[0] as f32,
                slope: (minor / major) as f32,
            },
            bounds,
            origin: [p.x as f32, p.y as f32],
            depth: plane(p.z, q.z),
            inverse_w: plane(p.w, q.w),
            first_plane,
            front: true,
        });
    }

    /// Adds a triangle.
    pub(crate) fn triangle(&mut self, a: Vertex<'_>, b: Vertex<'_>, c: Vertex<'_>) {
        let sides = [distances(a), distances(b), distances(c)];
        let mut crossed = [false; 7];
        for (i, crossed) in crossed.iter_mut().enumerate() {
            // Written so that NaN counts as outside.
            let inside = sides.iter().filter(|d| d[i] >= 0.0).count();
            if inside == 0 {
                return;
            }
            *crossed = inside < 3;
        }
        if !crossed.contains(&true) {
            self.flat_triangle(a, b, c, c);
            return;
        }
        if sides.iter().flatten().any(|d| !d.is_finite()) {
            return;
        }
        let mut shape: Vec<Vec<u32>> = vec![a.to_vec(), b.to_vec(), c.to_vec()];
        for (plane, _) in crossed.iter().enumerate().filter(|(_, c)| **c) {
            let mut kept = Vec::with_capacity(shape.len() + 1);
            for (i, v) in shape.iter().enumerate() {
                let Some(next) = shape.get(i + 1).or(shape.first()) else {
                    continue;
                };
                let (d, e) = (distances(v)[plane], distances(next)[plane]);
                if d >= 0.0 {
                    kept.push(v.clone());
                }
                if (d >= 0.0) != (e >= 0.0) {
                    // Always from the inside out, so that triangles sharing
                    // the edge get the same point.
                    let (from, to, t) = if d >= 0.0 {
                        (v, next, d / (d - e))
                    } else {
                        (next, v, e / (e - d))
                    };
                    kept.push(
                        from.iter()
                            .zip(to)
                            .map(|(a, b)| {
                                let (a, b) = (f32::from_bits(*a), f32::from_bits(*b));
                                (a + (b - a) * t).to_bits()
                            })
                            .collect(),
                    );
                }
            }
            shape = kept;
        }
        if let Some((first, rest)) = shape.split_first() {
            for pair in rest.windows(2) {
                if let [p, q] = pair {
                    self.flat_triangle(first, p, q, c);
                }
            }
        }
    }

    /// Adds a triangle that needs no clipping. Flat varyings come from the
    /// last vertex of the original triangle.
    fn flat_triangle(
        &mut self,
        a: Vertex<'_>,
        b: Vertex<'_>,
        c: Vertex<'_>,
        provoking: Vertex<'_>,
    ) {
        let s = self.settings;
        let (p, mut q, mut r) = (self.screen(a), self.screen(b), self.screen(c));
        if ![&p, &q, &r].iter().all(|v| v.is_sane()) {
            return;
        }
        let (mut b, mut c) = (b, c);
        let mut area = (q.x - p.x) * (r.y - p.y) - (r.x - p.x) * (q.y - p.y);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let front = (area > 0.0) == s.front_is_ccw;
        match s.cull {
            Some(gl::FRONT_AND_BACK) => return,
            Some(gl::FRONT) if front => return,
            Some(gl::BACK) if !front => return,
            _ => {}
        }
        if area < 0.0 {
            std::mem::swap(&mut q, &mut r);
            std::mem::swap(&mut b, &mut c);
            area = -area;
        }
        let low = |v: [f64; 3]| (v[0].min(v[1]).min(v[2]) - 0.5).ceil() as i32;
        let high = |v: [f64; 3]| (v[0].max(v[1]).max(v[2]) - 0.5).floor() as i32 + 1;
        let (xs, ys) = ([p.x, q.x, r.x], [p.y, q.y, r.y]);
        let bounds = [low(xs), low(ys), high(xs), high(ys)];
        let Some(bounds) = self.inside(bounds, true) else {
            return;
        };
        let edge = |from: &Screen, to: &Screen| {
            let fixed = |v: f64| (v * STEPS) as i64;
            let (x, y) = (fixed(from.x), fixed(from.y));
            let (dx, dy) = (fixed(to.x) - x, fixed(to.y) - y);
            // Pixels exactly on an edge belong to the triangle whose left or
            // top edge it is.
            let owns = dy < 0 || (dy == 0 && dx < 0);
            Edge {
                a: -dy,
                b: dx,
                c: dy * x - dx * y - i64::from(!owns),
            }
        };
        let edges = [edge(&p, &q), edge(&q, &r), edge(&r, &p)];
        let ([qx, qy], [rx, ry]) = ([q.x - p.x, q.y - p.y], [r.x - p.x, r.y - p.y]);
        let plane = |v: [f64; 3]| -> Plane {
            let (d, e) = (v[1] - v[0], v[2] - v[0]);
            [
                v[0] as f32,
                ((d * ry - e * qy) / area) as f32,
                ((e * qx - d * rx) / area) as f32,
            ]
        };
        let mut depth = plane([p.z, q.z, r.z]);
        if let Some([factor, units]) = s.offset {
            // The smallest step of a 24 bit depth buffer.
            let step = 1.0 / 16_777_216.0;
            depth[0] += depth[1].abs().max(depth[2].abs()) * factor + units * step;
        }
        let first_plane = self.prims.planes.len() as u32;
        for (i, route) in self.routes.iter().enumerate() {
            let i = HEAD + i;
            self.prims.planes.push(if route.flat {
                [at(provoking, i), 0.0, 0.0]
            } else {
                plane([
                    f64::from(at(a, i)) * p.w,
                    f64::from(at(b, i)) * q.w,
                    f64::from(at(c, i)) * r.w,
                ])
            });
        }
        self.no_point_coord();
        self.prims.list.push(Prim {
            shape: Shape::Triangle(edges),
            bounds,
            origin: [p.x as f32, p.y as f32],
            depth,
            inverse_w: plane([p.w, q.w, r.w]),
            first_plane,
            front,
        });
    }
}

/// The part of a target one worker draws into.
struct Band<'a> {
    /// First row and the row after the last.
    from: i32,
    to: i32,
    colors: Colors<'a>,
    depth: Option<&'a mut [f32]>,
    prims: Vec<u32>,
}

/// Four pixels waiting for the fragment shader.
#[derive(Debug, Clone, Copy, Default)]
struct Quad {
    x: i32,
    y: i32,
    /// Which of the pixels are covered, as bits.
    cover: u8,
    prim: u32,
}

/// What the workers share.
pub(crate) struct Painter<'a> {
    pub(crate) settings: &'a Settings,
    pub(crate) routes: &'a [Route],
    pub(crate) module: &'a Module,
    pub(crate) units: &'a [Option<Sampler<'a>>],
    /// Registers that keep one value for the whole draw call.
    pub(crate) preset: &'a [(R, u32)],
}

/// A machine for a shader with its constants and uniforms in place.
pub(crate) fn machine<'a>(
    module: &Module,
    preset: &[(R, u32)],
    units: &'a [Option<Sampler<'a>>],
) -> Machine<'a> {
    let mut machine = Machine::new(module.registers(), units);
    let constants = machine.regs.get_mut(module.first_constant..);
    for (reg, v) in constants
        .unwrap_or_default()
        .iter_mut()
        .zip(&module.constants)
    {
        *reg = [*v; N];
    }
    for (r, v) in preset {
        machine.set(*r, [*v; N]);
    }
    machine
}

/// Clears the registers of outputs and global variables.
pub(crate) fn clear_outputs(machine: &mut Machine<'_>, module: &Module) {
    for (first, n) in &module.cleared {
        let first = usize::from(*first);
        if let Some(regs) = machine.regs.get_mut(first..first + *n as usize) {
            regs.fill([0; N]);
        }
    }
}

/// Gives jobs to threads. The calling thread works too, and keeps asking
/// whether to stop until all others are done.
pub(crate) fn spread<J: Send>(
    jobs: Vec<J>,
    threads: usize,
    gate: &Gate,
    ask: &dyn Fn() -> bool,
    work: impl Fn(&dyn Fn() -> Option<J>, &mut Meter<'_>) + Sync,
) {
    let threads = threads.min(jobs.len());
    let queue = Mutex::new(jobs.into_iter());
    let next = || {
        if gate.is_stopped() {
            return None;
        }
        match queue.lock() {
            Ok(mut queue) => queue.next(),
            Err(poisoned) => poisoned.into_inner().next(),
        }
    };
    std::thread::scope(|scope| {
        let (done, finished) = mpsc::channel::<()>();
        for _ in 1..threads {
            let done = done.clone();
            let (next, work) = (&next, &work);
            // If no thread can be started the others do the work.
            let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
                work(next, &mut Meter::new(gate, None));
                drop(done);
            });
        }
        drop(done);
        work(&next, &mut Meter::new(gate, Some(ask)));
        while finished.recv_timeout(Duration::from_millis(2))
            == Err(mpsc::RecvTimeoutError::Timeout)
        {
            if ask() {
                gate.stop();
            }
        }
    });
}

impl Painter<'_> {
    /// Draws shapes into a target.
    pub(crate) fn draw(
        &self,
        prims: &Prims,
        colors: Colors<'_>,
        depth: Option<&mut [f32]>,
        threads: usize,
        gate: &Gate,
        ask: &dyn Fn() -> bool,
    ) {
        let mut work = 0u64;
        let (mut low, mut high) = (i32::MAX, 0);
        for prim in &prims.list {
            let [x0, y0, x1, y1] = prim.bounds;
            let pixels = match prim.shape {
                Shape::Triangle(_) => i64::from(x1 - x0) * i64::from(y1 - y0) / 2,
                Shape::Point => i64::from(x1 - x0) * i64::from(y1 - y0),
                Shape::Line { .. } => i64::from((x1 - x0).max(y1 - y0)) * 4,
            };
            work += pixels as u64 * (self.module.cost + 20) / N as u64 + 10;
            low = low.min(y0);
            high = high.max(y1);
        }
        if low >= high {
            return;
        }
        let threads = threads.min((work / WORK_PER_THREAD) as usize).max(1);
        let rows = if threads == 1 {
            self.settings.height as usize
        } else {
            BAND_ROWS
        };
        let width = self.settings.width as usize;
        let mut bands: Vec<Band<'_>> = Vec::new();
        let mut add = |i: usize, colors| {
            bands.push(Band {
                from: (i * rows) as i32,
                to: ((i + 1) * rows).min(self.settings.height as usize) as i32,
                colors,
                depth: None,
                prims: Vec::new(),
            });
        };
        let size = (rows * width * 4).max(1);
        match colors {
            Colors::U8(v) => {
                for (i, part) in v.chunks_mut(size).enumerate() {
                    add(i, Colors::U8(part));
                }
            }
            Colors::F32(v) => {
                for (i, part) in v.chunks_mut(size).enumerate() {
                    add(i, Colors::F32(part));
                }
            }
        }
        if let Some(depth) = depth {
            for (band, part) in bands
                .iter_mut()
                .zip(depth.chunks_mut((rows * width).max(1)))
            {
                band.depth = Some(part);
            }
        }
        for (i, prim) in prims.list.iter().enumerate() {
            let first = prim.bounds[1].max(0) as usize / rows;
            let last = (prim.bounds[3] - 1).max(0) as usize / rows;
            for band in bands.get_mut(first..=last).unwrap_or_default() {
                band.prims.push(i as u32);
            }
        }
        bands.retain(|band| !band.prims.is_empty());
        spread(bands, threads, gate, ask, |next, meter| {
            let mut worker = Worker {
                painter: self,
                prims,
                machine: machine(self.module, self.preset, self.units),
                quads: [Quad::default(); 4],
                waiting: 0,
            };
            while let Some(mut band) = next() {
                worker.band(&mut band, meter);
            }
        });
    }
}

struct Worker<'a> {
    painter: &'a Painter<'a>,
    prims: &'a Prims,
    machine: Machine<'a>,
    quads: [Quad; 4],
    waiting: usize,
}

/// First and last pixel of a row inside all three edges.
fn span(edges: &[Edge; 3], y: i32, bounds: &[i32; 4]) -> (i32, i32) {
    let (mut from, mut to) = (i64::from(bounds[0]), i64::from(bounds[2]) - 1);
    let py = i64::from(y) * STEPS as i64 + STEPS as i64 / 2;
    for e in edges {
        // a * (256 * x + 128) + rest >= 0
        let rest = e.b * py + e.c + e.a * (STEPS as i64 / 2);
        let step = e.a * STEPS as i64;
        match step {
            0 if rest < 0 => return (0, -1),
            0 => {}
            1.. => from = from.max(-rest.div_euclid(step)),
            _ => to = to.min(rest.div_euclid(-step)),
        }
    }
    (from as i32, to as i32)
}

impl Worker<'_> {
    fn band(&mut self, band: &mut Band<'_>, meter: &mut Meter<'_>) {
        let list = std::mem::take(&mut band.prims);
        for i in list {
            let Some(prim) = self.prims.list.get(i as usize) else {
                continue;
            };
            let going = match &prim.shape {
                Shape::Triangle(edges) => self.triangle(band, i, prim, Some(edges), meter),
                Shape::Point => self.triangle(band, i, prim, None, meter),
                Shape::Line {
                    along_x,
                    start,
                    slope,
                } => self.line(band, i, prim, (*along_x, *start, *slope), meter),
            };
            if !going {
                self.waiting = 0;
                return;
            }
        }
        self.flush(band, meter);
        self.waiting = 0;
    }

    /// Covers a triangle, or a rectangle if there are no edges.
    fn triangle(
        &mut self,
        band: &mut Band<'_>,
        index: u32,
        prim: &Prim,
        edges: Option<&[Edge; 3]>,
        meter: &mut Meter<'_>,
    ) -> bool {
        let b = &prim.bounds;
        let (low, high) = (b[1].max(band.from), b[3].min(band.to));
        let mut y = low & !1;
        while y < high {
            let mut spans = [(0, -1); 2];
            for (span_of, row) in spans.iter_mut().zip([y, y + 1]) {
                if row >= low && row < high {
                    *span_of = match edges {
                        Some(edges) => span(edges, row, b),
                        None => (b[0], b[2] - 1),
                    };
                }
            }
            let [(a0, a1), (b0, b1)] = spans;
            let (from, to) = match (a0 <= a1, b0 <= b1) {
                (true, true) => (a0.min(b0), a1.max(b1)),
                (true, false) => (a0, a1),
                (false, true) => (b0, b1),
                _ => (0, -1),
            };
            let mut x = from & !1;
            while x <= to {
                let bit = |at: i32, (from, to): (i32, i32)| u8::from(at >= from && at <= to);
                let cover = bit(x, spans[0])
                    | bit(x + 1, spans[0]) << 1
                    | bit(x, spans[1]) << 2
                    | bit(x + 1, spans[1]) << 3;
                let quad = Quad {
                    x,
                    y,
                    cover,
                    prim: index,
                };
                if cover != 0 && !self.add(band, prim, quad, meter) {
                    return false;
                }
                x += 2;
            }
            if !meter.spend(2 + (to - from).max(0) as u64 / 8) {
                return false;
            }
            y += 2;
        }
        true
    }

    fn line(
        &mut self,
        band: &mut Band<'_>,
        index: u32,
        prim: &Prim,
        (along_x, start, slope): (bool, f32, f32),
        meter: &mut Meter<'_>,
    ) -> bool {
        let b = &prim.bounds;
        let (from, to, origin) = if along_x {
            (b[0], b[2], prim.origin[0])
        } else {
            (b[1].max(band.from), b[3].min(band.to), prim.origin[1])
        };
        let mut last = Quad::default();
        for i in from..to {
            let other = start + (i as f32 + 0.5 - origin) * slope;
            let other = other.floor() as i32;
            let (x, y) = if along_x { (i, other) } else { (other, i) };
            let seen = x >= b[0] && x < b[2] && y >= b[1].max(band.from) && y < b[3].min(band.to);
            if !seen {
                continue;
            }
            let bit = 1 << ((x & 1) | (y & 1) << 1);
            let (x, y) = (x & !1, y & !1);
            if last.cover != 0 && last.x == x && last.y == y {
                last.cover |= bit;
                continue;
            }
            if last.cover != 0 && !self.add(band, prim, last, meter) {
                return false;
            }
            last = Quad {
                x,
                y,
                cover: bit,
                prim: index,
            };
        }
        (last.cover == 0 || self.add(band, prim, last, meter))
            && meter.spend((to - from).max(0) as u64 / 4 + 1)
    }

    /// Queues four pixels, unless the depth test already rules them out.
    fn add(&mut self, band: &mut Band<'_>, prim: &Prim, quad: Quad, meter: &mut Meter<'_>) -> bool {
        let s = self.painter.settings;
        // Pixels still waiting only make these comparisons stricter.
        let early = matches!(
            s.depth_test,
            Some(gl::LESS | gl::LEQUAL | gl::GREATER | gl::GEQUAL)
        ) && self.painter.module.fixed.depth.is_none();
        if let (true, Some(test), Some(depth)) = (early, s.depth_test, &band.depth) {
            let mut seen = false;
            for n in 0..4 {
                if quad.cover >> n & 1 == 0 {
                    continue;
                }
                let (x, y) = (quad.x + (n & 1), quad.y + (n >> 1));
                let z = depth_at(prim, x, y);
                let at = (y - band.from) as usize * s.width as usize + x as usize;
                let old = depth.get(at).copied().unwrap_or(0.0);
                seen |= passes(test, z, old);
            }
            if !seen {
                return true;
            }
        }
        if let Some(to) = self.quads.get_mut(self.waiting) {
            *to = quad;
        }
        self.waiting += 1;
        if self.waiting < self.quads.len() {
            return true;
        }
        self.flush(band, meter)
    }

    /// Shades the waiting pixels and merges them into the target.
    fn flush(&mut self, band: &mut Band<'_>, meter: &mut Meter<'_>) -> bool {
        let count = std::mem::take(&mut self.waiting);
        if count == 0 {
            return true;
        }
        let (painter, module) = (self.painter, self.painter.module);
        let s = painter.settings;
        let mut quads = self.quads;
        let last = quads.get(count - 1).copied().unwrap_or_default();
        for quad in quads.iter_mut().skip(count) {
            *quad = Quad { cover: 0, ..last };
        }
        let prims: [Option<&Prim>; 4] = quads.map(|q| self.prims.list.get(q.prim as usize));
        let (mut dx, mut dy) = ([0f32; N], [0f32; N]);
        let (mut z, mut w, mut inverse) = ([0f32; N], [0f32; N], [0f32; N]);
        let (mut px, mut py, mut front) = ([0u32; N], [0u32; N], [0u32; N]);
        for (q, (quad, prim)) in quads.iter().zip(prims).enumerate() {
            let Some(prim) = prim else { continue };
            for l in 0..4 {
                let n = q * 4 + l;
                let x = (quad.x + (l as i32 & 1)) as f32 + 0.5;
                let y = (quad.y + (l as i32 >> 1)) as f32 + 0.5;
                px[n] = x.to_bits();
                py[n] = y.to_bits();
                dx[n] = x - prim.origin[0];
                dy[n] = y - prim.origin[1];
                let [a, b, c] = prim.depth;
                z[n] = (a + b * dx[n] + c * dy[n]).clamp(0.0, 1.0);
                let [a, b, c] = prim.inverse_w;
                inverse[n] = a + b * dx[n] + c * dy[n];
                w[n] = 1.0 / inverse[n];
                front[n] = if prim.front { u32::MAX } else { 0 };
            }
        }
        let machine = &mut self.machine;
        let fixed = &module.fixed;
        clear_outputs(machine, module);
        machine.set(fixed.frag_coord, px);
        machine.set(fixed.frag_coord + 1, py);
        machine.set(fixed.frag_coord + 2, z.map(f32::to_bits));
        machine.set(fixed.frag_coord + 3, inverse.map(f32::to_bits));
        machine.set(fixed.front_facing, front);
        let point = [
            Route {
                from: 0,
                to: fixed.point_coord,
                flat: false,
            },
            Route {
                from: 0,
                to: fixed.point_coord + 1,
                flat: false,
            },
        ];
        let extra = if fixed.reads_point_coord {
            &point[..]
        } else {
            &[]
        };
        for (i, route) in painter.routes.iter().chain(extra).enumerate() {
            let mut lane = [0u32; N];
            for (q, prim) in prims.iter().enumerate() {
                let Some(plane) =
                    prim.and_then(|p| self.prims.planes.get(p.first_plane as usize + i))
                else {
                    continue;
                };
                let [a, b, c] = *plane;
                for n in q * 4..q * 4 + 4 {
                    lane[n] = if route.flat {
                        a.to_bits()
                    } else {
                        ((a + b * dx[n] + c * dy[n]) * w[n]).to_bits()
                    };
                }
            }
            machine.set(route.to, lane);
        }
        let lanes = u16::MAX >> (16 - 4 * count.min(4));
        if !machine.run(&module.code, lanes, meter) || !meter.spend(module.cost + 20) {
            return false;
        }
        if let Some(r) = fixed.depth {
            z = machine.get(r).map(|v| f32::from_bits(v).clamp(0.0, 1.0));
        }
        let mut colors = [[0.0, 0.0, 0.0, 1.0]; N];
        for channel in 0..fixed.color_slots.min(4) as usize {
            let lane = machine.get(fixed.color + channel as R);
            for (color, v) in colors.iter_mut().zip(lane) {
                color[channel] = f32::from_bits(v);
            }
        }
        let dead = machine.dead;
        for (q, quad) in quads.iter().enumerate() {
            for l in 0..4usize {
                let n = q * 4 + l;
                if quad.cover >> l & 1 == 0 || dead >> n & 1 != 0 {
                    continue;
                }
                let x = quad.x as usize + (l & 1);
                let y = (quad.y - band.from) as usize + (l >> 1);
                let at = y * s.width as usize + x;
                if let (Some(test), Some(depth)) = (s.depth_test, &mut band.depth) {
                    if let Some(old) = depth.get_mut(at) {
                        if !passes(test, z[n], *old) {
                            continue;
                        }
                        if s.depth_write {
                            *old = z[n];
                        }
                    }
                }
                merge(s, &mut band.colors, at * 4, colors[n]);
            }
        }
        true
    }
}

fn depth_at(prim: &Prim, x: i32, y: i32) -> f32 {
    let [a, b, c] = prim.depth;
    let dx = x as f32 + 0.5 - prim.origin[0];
    let dy = y as f32 + 0.5 - prim.origin[1];
    (a + b * dx + c * dy).clamp(0.0, 1.0)
}

/// The depth comparison.
fn passes(test: u32, new: f32, old: f32) -> bool {
    match test {
        gl::NEVER => false,
        gl::LESS => new < old,
        gl::EQUAL => new == old,
        gl::LEQUAL => new <= old,
        gl::GREATER => new > old,
        gl::NOTEQUAL => new != old,
        gl::GEQUAL => new >= old,
        _ => true,
    }
}

fn factor(kind: u32, channel: usize, new: &[f32; 4], old: &[f32; 4], constant: &[f32; 4]) -> f32 {
    match kind {
        gl::ZERO => 0.0,
        gl::SRC_COLOR => new[channel],
        gl::ONE_MINUS_SRC_COLOR => 1.0 - new[channel],
        gl::SRC_ALPHA => new[3],
        gl::ONE_MINUS_SRC_ALPHA => 1.0 - new[3],
        gl::DST_ALPHA => old[3],
        gl::ONE_MINUS_DST_ALPHA => 1.0 - old[3],
        gl::DST_COLOR => old[channel],
        gl::ONE_MINUS_DST_COLOR => 1.0 - old[channel],
        gl::SRC_ALPHA_SATURATE if channel == 3 => 1.0,
        gl::SRC_ALPHA_SATURATE => new[3].min(1.0 - old[3]),
        gl::CONSTANT_COLOR => constant[channel],
        gl::ONE_MINUS_CONSTANT_COLOR => 1.0 - constant[channel],
        gl::CONSTANT_ALPHA => constant[3],
        gl::ONE_MINUS_CONSTANT_ALPHA => 1.0 - constant[3],
        _ => 1.0,
    }
}

fn blended(blend: &Blend, new: [f32; 4], old: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|channel| {
        let part = usize::from(channel == 3);
        let (n, o) = (new[channel], old[channel]);
        let source = || n * factor(blend.source[part], channel, &new, &old, &blend.constant);
        let target = || o * factor(blend.target[part], channel, &new, &old, &blend.constant);
        match blend.equation[part] {
            gl::FUNC_SUBTRACT => source() - target(),
            gl::FUNC_REVERSE_SUBTRACT => target() - source(),
            gl::MIN => n.min(o),
            gl::MAX => n.max(o),
            _ => source() + target(),
        }
    })
}

/// Writes a color to the pixel starting at an index, with blending.
#[inline]
fn merge(s: &Settings, colors: &mut Colors<'_>, at: usize, color: [f32; 4]) {
    match colors {
        Colors::U8(v) => {
            let Some(p) = v.get_mut(at..).and_then(|p| p.first_chunk_mut::<4>()) else {
                return;
            };
            let mut new = color.map(|v| v.clamp(0.0, 1.0));
            if let Some(blend) = &s.blend {
                new = blended(blend, new, p.map(|v| f32::from(v) * (1.0 / 255.0)));
            }
            for ((p, v), on) in p.iter_mut().zip(new).zip(s.color_mask) {
                if on {
                    *p = to_byte(v);
                }
            }
            if s.opaque {
                p[3] = 255;
            }
        }
        Colors::F32(v) => {
            let Some(p) = v.get_mut(at..).and_then(|p| p.first_chunk_mut::<4>()) else {
                return;
            };
            let new = match &s.blend {
                Some(blend) => blended(blend, color, *p),
                None => color,
            };
            for ((p, v), on) in p.iter_mut().zip(new).zip(s.color_mask) {
                if on {
                    *p = v;
                }
            }
        }
    }
}
