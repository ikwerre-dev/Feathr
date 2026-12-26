//! Draw calls: reading vertices, running the vertex shader and handing
//! shapes to the rasterizer.

use crate::compile::Module;
use crate::consts as gl;
use crate::math::half_to_f32;
use crate::program::Linked;
use crate::raster::{
    Assembler, Colors, HEAD, Painter, Prims, Settings, clear_outputs, machine, spread,
};
use crate::texture::Sampler;
use crate::vm::{Gate, Meter, N};

/// Vertices shaded together, fewer if they carry many varyings. Shapes of
/// one part of a draw call are drawn before the next part begins.
const PART: usize = 24_576;
/// Most entries of the table that finds vertices used a moment ago.
const RECENT: usize = 4096;

/// Where the values of a vertex attribute come from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Feed<'a> {
    /// Bytes and layout, if an array is enabled.
    pub(crate) array: Option<Array<'a>>,
    /// The value for all vertices otherwise, as bits.
    pub(crate) constant: [u32; 4],
}

/// Layout of an attribute in a buffer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Array<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) size: u32,
    pub(crate) kind: u32,
    pub(crate) normalized: bool,
    pub(crate) stride: usize,
    pub(crate) offset: usize,
    /// Instances per value, 0 for a value per vertex.
    pub(crate) divisor: u32,
    /// The values stay integers.
    pub(crate) integer: bool,
}

/// Bytes of a component of a vertex attribute type.
pub(crate) fn type_size(kind: u32) -> Option<usize> {
    Some(match kind {
        gl::BYTE | gl::UNSIGNED_BYTE => 1,
        gl::SHORT | gl::UNSIGNED_SHORT | gl::HALF_FLOAT => 2,
        gl::INT | gl::UNSIGNED_INT | gl::FLOAT => 4,
        _ => return None,
    })
}

/// `len` bytes at a position, zeros where there are none.
fn bytes<const L: usize>(data: &[u8], at: usize) -> [u8; L] {
    data.get(at..)
        .and_then(|d| d.first_chunk::<L>())
        .copied()
        .unwrap_or([0; L])
}

impl Array<'_> {
    fn component(&self, at: usize) -> u32 {
        let d = self.data;
        let (value, max) = match self.kind {
            gl::FLOAT => return u32::from_le_bytes(bytes(d, at)),
            gl::HALF_FLOAT => return half_to_f32(u16::from_le_bytes(bytes(d, at))).to_bits(),
            gl::BYTE => (i64::from(i8::from_le_bytes(bytes(d, at))), 127.0),
            gl::UNSIGNED_BYTE => (i64::from(u8::from_le_bytes(bytes(d, at))), 255.0),
            gl::SHORT => (i64::from(i16::from_le_bytes(bytes(d, at))), 32_767.0),
            gl::UNSIGNED_SHORT => (i64::from(u16::from_le_bytes(bytes(d, at))), 65_535.0),
            gl::INT => (i64::from(i32::from_le_bytes(bytes(d, at))), 2_147_483_647.0),
            _ => (i64::from(u32::from_le_bytes(bytes(d, at))), 4_294_967_295.0),
        };
        if self.integer {
            return value as u32;
        }
        let v = value as f32;
        let v = if self.normalized {
            (v / max).max(-1.0)
        } else {
            v
        };
        v.to_bits()
    }
}

/// Which vertices a draw call uses.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Order<'a> {
    /// One after the other from here on.
    From(u32),
    /// As listed in a buffer.
    Listed { data: &'a [u8], kind: u32 },
}

impl Order<'_> {
    fn vertex(self, i: u32) -> u32 {
        match self {
            Order::From(first) => first.wrapping_add(i),
            Order::Listed { data, kind } => {
                let i = i as usize;
                match kind {
                    gl::UNSIGNED_BYTE => u32::from(data.get(i).copied().unwrap_or(0)),
                    gl::UNSIGNED_SHORT => u32::from(u16::from_le_bytes(bytes(data, i * 2))),
                    _ => u32::from_le_bytes(bytes(data, i * 4)),
                }
            }
        }
    }
}

/// Everything a draw call needs.
pub(crate) struct Call<'a> {
    pub(crate) program: &'a Linked,
    pub(crate) feeds: &'a [Feed<'a>],
    pub(crate) units: &'a [Option<Sampler<'a>>],
    pub(crate) settings: &'a Settings,
    pub(crate) mode: u32,
    pub(crate) order: Order<'a>,
    pub(crate) count: u32,
    pub(crate) instances: u32,
    pub(crate) threads: usize,
}

/// Number of shapes and of vertices in each.
fn shapes(mode: u32, count: u32) -> (u32, usize) {
    match mode {
        gl::POINTS => (count, 1),
        gl::LINES => (count / 2, 2),
        gl::LINE_LOOP if count > 1 => (count, 2),
        gl::LINE_STRIP => (count.saturating_sub(1), 2),
        gl::TRIANGLES => (count / 3, 3),
        gl::TRIANGLE_STRIP | gl::TRIANGLE_FAN => (count.saturating_sub(2), 3),
        _ => (0, 1),
    }
}

/// Positions in the order of the vertices of a shape.
fn corners(mode: u32, shape: u32, count: u32) -> [u32; 3] {
    match mode {
        gl::LINES => [shape * 2, shape * 2 + 1, 0],
        gl::LINE_LOOP => [shape, if shape + 1 == count { 0 } else { shape + 1 }, 0],
        gl::LINE_STRIP => [shape, shape + 1, 0],
        gl::TRIANGLES => [shape * 3, shape * 3 + 1, shape * 3 + 2],
        // Every other triangle of a strip is turned round.
        gl::TRIANGLE_STRIP if shape % 2 == 1 => [shape + 1, shape, shape + 2],
        gl::TRIANGLE_STRIP => [shape, shape + 1, shape + 2],
        gl::TRIANGLE_FAN => [0, shape + 1, shape + 2],
        _ => [shape, 0, 0],
    }
}

impl Call<'_> {
    /// Runs the draw call. The gate tells whether it was stopped.
    pub(crate) fn run(
        &self,
        mut colors: Colors<'_>,
        mut depth: Option<&mut [f32]>,
        gate: &Gate,
        ask: &dyn Fn() -> bool,
    ) {
        let (total, size) = shapes(self.mode, self.count);
        let vertex_presets = self.program.preset(true);
        let fragment_presets = self.program.preset(false);
        let mut meter = Meter::new(gate, Some(ask));
        // (vertex, instance) of each vertex to shade, and the shapes as
        // positions in that list.
        let mut wanted: Vec<(u32, u32)> = Vec::new();
        let mut list: Vec<u32> = Vec::new();
        let part = PART / (1 + self.program.routes.len() / 16);
        let entries = (self.count as usize).clamp(16, RECENT);
        let mut recent = vec![(0u32, 0u32, u32::MAX); entries];
        for instance in 0..self.instances {
            for shape in 0..total {
                let corners = corners(self.mode, shape, self.count);
                for i in corners.iter().take(size) {
                    let vertex = self.order.vertex(*i);
                    let Some(entry) = recent.get_mut(vertex as usize % entries) else {
                        continue;
                    };
                    if entry.2 == u32::MAX || entry.0 != vertex || entry.1 != instance {
                        *entry = (vertex, instance, wanted.len() as u32);
                        wanted.push((vertex, instance));
                    }
                    list.push(entry.2);
                }
                let last = instance + 1 == self.instances && shape + 1 == total;
                if wanted.len() < part && list.len() < part * 3 && !last {
                    continue;
                }
                let shaded = self.shade(&wanted, &vertex_presets, gate, ask);
                let prims = self.assemble(&shaded, &list, size);
                let painter = Painter {
                    settings: self.settings,
                    routes: &self.program.routes,
                    module: &self.program.fragment,
                    units: self.units,
                    preset: &fragment_presets,
                };
                let target = match &mut colors {
                    Colors::U8(v) => Colors::U8(v),
                    Colors::F32(v) => Colors::F32(v),
                };
                painter.draw(
                    &prims,
                    target,
                    depth.as_deref_mut(),
                    self.threads,
                    gate,
                    ask,
                );
                let work = (list.len() + wanted.len() * 4) as u64;
                wanted.clear();
                list.clear();
                recent.fill((0, 0, u32::MAX));
                if !meter.spend(work) || !meter.poll() {
                    return;
                }
            }
        }
    }

    /// Runs the vertex shader. Returns the values of each vertex.
    fn shade(
        &self,
        wanted: &[(u32, u32)],
        presets: &[(u16, u32)],
        gate: &Gate,
        ask: &dyn Fn() -> bool,
    ) -> Vec<u32> {
        let module = &*self.program.vertex;
        let stride = HEAD + self.program.routes.len();
        let mut out = vec![0u32; wanted.len() * stride];
        let work = wanted.len() as u64 * (module.cost + 30) / N as u64;
        let threads = self.threads.min((work / 60_000) as usize).max(1);
        let size = if threads == 1 { wanted.len() } else { 64 * N };
        let jobs: Vec<_> = wanted
            .chunks(size.max(1))
            .zip(out.chunks_mut(size.max(1) * stride))
            .collect();
        spread(jobs, threads, gate, ask, |next, meter| {
            let mut machine = machine(module, presets, self.units);
            while let Some((wanted, out)) = next() {
                for (wanted, out) in wanted.chunks(N).zip(out.chunks_mut(N * stride)) {
                    clear_outputs(&mut machine, module);
                    self.fetch(&mut machine, module, wanted);
                    let lanes = u16::MAX >> (N - wanted.len().clamp(1, N));
                    let going = machine.run(&module.code, lanes, meter);
                    if !going || !meter.spend(module.cost + 30) {
                        return;
                    }
                    let position = module.fixed.position;
                    let head = (0..4).map(|i| position + i);
                    let regs = head
                        .chain([module.fixed.point_size])
                        .chain(self.program.routes.iter().map(|r| r.from));
                    for (i, r) in regs.enumerate() {
                        let lane = machine.get(r);
                        for (vertex, v) in out.chunks_exact_mut(stride).zip(lane) {
                            if let Some(to) = vertex.get_mut(i) {
                                *to = v;
                            }
                        }
                    }
                }
            }
        });
        out
    }

    fn fetch(&self, machine: &mut crate::vm::Machine<'_>, module: &Module, wanted: &[(u32, u32)]) {
        let mut vertex = [0; N];
        let mut instance = [0; N];
        for (i, (v, n)) in wanted.iter().enumerate().take(N) {
            vertex[i] = *v;
            instance[i] = *n;
        }
        machine.set(module.fixed.vertex_id, vertex);
        machine.set(module.fixed.instance_id, instance);
        for attribute in &self.program.attributes {
            let rows = attribute.slots / attribute.columns.max(1);
            for column in 0..attribute.columns {
                let feed = self.feeds.get((attribute.location + column) as usize);
                let Some(feed) = feed else { continue };
                for row in 0..rows {
                    let mut lane = [feed.constant[row as usize & 3]; N];
                    if let Some(array) = &feed.array {
                        let size = type_size(array.kind).unwrap_or(4);
                        let missing = match (row, array.integer) {
                            (3, true) => 1,
                            (3, false) => 1f32.to_bits(),
                            _ => 0,
                        };
                        for (n, v) in lane.iter_mut().enumerate() {
                            let index = match array.divisor {
                                0 => vertex[n],
                                d => instance[n] / d,
                            };
                            let at = (index as usize)
                                .saturating_mul(array.stride)
                                .saturating_add(array.offset + row as usize * size);
                            *v = if row < array.size {
                                array.component(at)
                            } else {
                                missing
                            };
                        }
                    }
                    machine.set(attribute.reg + (column * rows + row) as u16, lane);
                }
            }
        }
    }

    fn assemble(&self, shaded: &[u32], list: &[u32], size: usize) -> Prims {
        let stride = HEAD + self.program.routes.len();
        let mut assembler = Assembler {
            settings: self.settings,
            routes: &self.program.routes,
            point_coord: self.program.fragment.fixed.reads_point_coord,
            prims: Prims::default(),
        };
        let vertex = |i: u32| {
            let from = i as usize * stride;
            shaded.get(from..from + stride).unwrap_or_default()
        };
        for shape in list.chunks_exact(size) {
            match shape {
                [a] => assembler.point(vertex(*a)),
                [a, b] => assembler.line(vertex(*a), vertex(*b)),
                [a, b, c] => assembler.triangle(vertex(*a), vertex(*b), vertex(*c)),
                _ => {}
            }
        }
        assembler.prims
    }
}
