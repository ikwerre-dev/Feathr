//! The WebGL state machine: settings, drawing, clearing and reading.

use std::collections::HashMap;

use crate::consts as gl;
use crate::draw::{Array, Call, Feed, Order, type_size};
use crate::objects::{
    Attachment, Attribute, Buffer, Framebuffer, Program, Renderbuffer, Shader, Texture, VertexArray,
};
use crate::raster::{Blend, Colors, MAX_POINT, Settings};
use crate::texture::{Image, Sampler, Texels};
use crate::vm::Gate;

/// Largest width and height of a canvas, texture or renderbuffer.
pub const MAX_SIZE: u32 = 4096;
/// Most bytes the buffers, textures and shaders of a context may take.
pub const MAX_MEMORY: usize = 256 << 20;
/// Most objects of all kinds a context keeps.
const MAX_OBJECTS: u32 = 100_000;
/// Work allowed for one draw call, in units of roughly 5 ns on one core.
const DEFAULT_WORK: u64 = 8_000_000_000;
/// Most threads used for one draw call.
const MAX_THREADS: usize = 8;

/// How a [`Context`] is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// The canvas has an alpha channel.
    pub alpha: bool,
    /// The canvas has a depth buffer.
    pub depth: bool,
    /// Colors in the canvas are already multiplied by their alpha.
    pub premultiplied_alpha: bool,
    /// Follow the rules of WebGL 2 where they differ.
    pub webgl2: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            alpha: true,
            depth: true,
            premultiplied_alpha: true,
            webgl2: false,
        }
    }
}

/// An attribute or uniform that a program uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveInfo {
    /// Its name; an array ends in `[0]`.
    pub name: String,
    /// Number of elements, 1 if it is no array.
    pub size: u32,
    /// Its type as a WebGL constant such as `FLOAT_VEC3`.
    pub kind: u32,
}

/// The value of a uniform.
#[derive(Debug, Clone, PartialEq)]
pub struct UniformValue {
    /// Its type as a WebGL constant such as `FLOAT_VEC3`.
    pub kind: u32,
    /// The numbers it is made of; booleans are 0 or 1.
    pub values: Vec<f64>,
}

/// A WebGL context that draws into memory.
///
/// Objects are numbers handed out by the `create_...` methods; 0 means
/// none. Wrong calls change nothing and leave a code for
/// [`error`](Context::error), as in WebGL.
#[derive(Debug)]
pub struct Context {
    pub(crate) options: Options,
    pub(crate) canvas: Image,
    pub(crate) canvas_depth: Vec<f32>,
    errors: Vec<u32>,
    lost: bool,
    work_limit: u64,
    threads: usize,
    next_id: u32,
    pub(crate) memory: usize,

    pub(crate) shaders: HashMap<u32, Shader>,
    pub(crate) programs: HashMap<u32, Program>,
    pub(crate) buffers: HashMap<u32, Buffer>,
    pub(crate) textures: HashMap<u32, Texture>,
    pub(crate) framebuffers: HashMap<u32, Framebuffer>,
    pub(crate) renderbuffers: HashMap<u32, Renderbuffer>,
    pub(crate) vertex_arrays: HashMap<u32, VertexArray>,

    pub(crate) program: u32,
    pub(crate) array_buffer: u32,
    /// Bindings of targets that only store data, by target.
    pub(crate) other_buffers: HashMap<u32, u32>,
    pub(crate) vertex_array: u32,
    pub(crate) attribute_values: [[u32; 4]; gl::LIMIT_ATTRIBS as usize],
    pub(crate) active_unit: usize,
    /// Flat and cube texture of each unit.
    pub(crate) units: Vec<[u32; 2]>,
    pub(crate) draw_framebuffer: u32,
    pub(crate) read_framebuffer: u32,
    pub(crate) renderbuffer: u32,

    enabled: Vec<u32>,
    viewport: [i32; 4],
    scissor: [i32; 4],
    clear_color: [f32; 4],
    clear_depth: f32,
    color_mask: [bool; 4],
    depth_mask: bool,
    depth_func: u32,
    depth_range: [f32; 2],
    blend: Blend,
    cull_face: u32,
    front_face: u32,
    polygon_offset: [f32; 2],
    line_width: f32,
}

impl Context {
    /// A context with a canvas of the given size, at least 1 and at most
    /// [`MAX_SIZE`] pixels wide and high, and default [`Options`].
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_options(width, height, Options::default())
    }

    /// A context with a canvas of the given size, at least 1 and at most
    /// [`MAX_SIZE`] pixels wide and high.
    pub fn with_options(width: u32, height: u32, options: Options) -> Self {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let mut context = Self {
            options,
            canvas: Image::new(0, 0, false),
            canvas_depth: Vec::new(),
            errors: Vec::new(),
            lost: false,
            work_limit: DEFAULT_WORK,
            threads: threads.min(MAX_THREADS),
            next_id: 1,
            memory: 0,
            shaders: HashMap::new(),
            programs: HashMap::new(),
            buffers: HashMap::new(),
            textures: HashMap::new(),
            framebuffers: HashMap::new(),
            renderbuffers: HashMap::new(),
            vertex_arrays: HashMap::from([(0, VertexArray::default())]),
            program: 0,
            array_buffer: 0,
            other_buffers: HashMap::new(),
            vertex_array: 0,
            attribute_values: [[0, 0, 0, 1f32.to_bits()]; gl::LIMIT_ATTRIBS as usize],
            active_unit: 0,
            units: vec![[0; 2]; gl::LIMIT_UNITS as usize],
            draw_framebuffer: 0,
            read_framebuffer: 0,
            renderbuffer: 0,
            enabled: vec![gl::DITHER],
            viewport: [0; 4],
            scissor: [0; 4],
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            color_mask: [true; 4],
            depth_mask: true,
            depth_func: gl::LESS,
            depth_range: [0.0, 1.0],
            blend: Blend {
                source: [gl::ONE; 2],
                target: [gl::ZERO; 2],
                equation: [gl::FUNC_ADD; 2],
                constant: [0.0; 4],
            },
            cull_face: gl::BACK,
            front_face: gl::CCW,
            polygon_offset: [0.0; 2],
            line_width: 1.0,
        };
        context.resize(width, height);
        let size = [context.canvas.width as i32, context.canvas.height as i32];
        context.viewport = [0, 0, size[0], size[1]];
        context.scissor = context.viewport;
        context
    }

    // -------------------------------------------------- errors and limits

    pub(crate) fn fail(&mut self, code: u32) {
        if !self.errors.contains(&code) {
            self.errors.push(code);
        }
    }

    /// The oldest error not asked for yet, `NO_ERROR` if there is none.
    pub fn error(&mut self) -> u32 {
        if self.errors.is_empty() {
            gl::NO_ERROR
        } else {
            self.errors.remove(0)
        }
    }

    /// Whether the context was lost, because a draw call was stopped or by
    /// [`lose`](Context::lose). A lost context ignores draw calls.
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Makes the context lost, as `WEBGL_lose_context` does.
    pub fn lose(&mut self) {
        if !self.lost {
            self.lost = true;
            self.fail(gl::CONTEXT_LOST_WEBGL);
        }
    }

    /// Limits the work of each later draw call, in units of roughly 5 ns on
    /// one core. A call that needs more is stopped and the context is lost.
    pub fn set_work_limit(&mut self, units: u64) {
        self.work_limit = units;
    }

    /// Sets how many threads a draw call may use, 1 to 8.
    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.clamp(1, MAX_THREADS);
    }

    /// Counts memory about to be used, after `freed` bytes are released.
    /// Reports `OUT_OF_MEMORY` and returns false if it is too much.
    pub(crate) fn reserve(&mut self, wanted: usize, freed: usize) -> bool {
        let rest = self.memory.saturating_sub(freed);
        if wanted > MAX_MEMORY || rest.saturating_add(wanted) > MAX_MEMORY {
            self.fail(gl::OUT_OF_MEMORY);
            return false;
        }
        self.memory = rest + wanted;
        true
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        self.memory = self.memory.saturating_sub(bytes);
    }

    /// A number for a new object, 0 if there are too many.
    pub(crate) fn new_id(&mut self) -> u32 {
        let objects = self.shaders.len()
            + self.programs.len()
            + self.buffers.len()
            + self.textures.len()
            + self.framebuffers.len()
            + self.renderbuffers.len()
            + self.vertex_arrays.len();
        if objects >= MAX_OBJECTS as usize || self.next_id == u32::MAX {
            self.fail(gl::OUT_OF_MEMORY);
            return 0;
        }
        self.next_id += 1;
        self.next_id - 1
    }

    // ------------------------------------------------------------- canvas

    /// Changes the size of the canvas, which also clears it. Sizes are kept
    /// between 1 and [`MAX_SIZE`]. The viewport stays as it is.
    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.clamp(1, MAX_SIZE), height.clamp(1, MAX_SIZE));
        let pixels = width as usize * height as usize;
        let mut canvas = Image::new(width, height, false);
        if let (false, Texels::U8(v)) = (self.options.alpha, &mut canvas.texels) {
            v.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        }
        self.canvas = canvas;
        self.canvas_depth = if self.options.depth {
            vec![1.0; pixels]
        } else {
            Vec::new()
        };
    }

    /// Width and height of the canvas.
    pub fn size(&self) -> (u32, u32) {
        (self.canvas.width, self.canvas.height)
    }

    /// The options the context was made with.
    pub fn options(&self) -> Options {
        self.options
    }

    /// The finished picture as RGBA, top row first, with colors that are not
    /// multiplied by alpha.
    pub fn picture(&self) -> Vec<u8> {
        let Texels::U8(pixels) = &self.canvas.texels else {
            return Vec::new();
        };
        let row = self.canvas.width as usize * 4;
        let mut out = Vec::with_capacity(pixels.len());
        for line in pixels.rchunks_exact(row.max(1)) {
            out.extend_from_slice(line);
        }
        if self.options.alpha && self.options.premultiplied_alpha {
            for p in out.chunks_exact_mut(4) {
                let a = u32::from(p[3]);
                if a != 0 && a != 255 {
                    for c in p.iter_mut().take(3) {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
        }
        out
    }

    // ----------------------------------------------------------- settings

    fn known_switch(&mut self, what: u32) -> bool {
        let known = matches!(
            what,
            gl::BLEND
                | gl::CULL_FACE
                | gl::DEPTH_TEST
                | gl::DITHER
                | gl::POLYGON_OFFSET_FILL
                | gl::SAMPLE_ALPHA_TO_COVERAGE
                | gl::SAMPLE_COVERAGE
                | gl::SCISSOR_TEST
                | gl::STENCIL_TEST
        ) || (what == gl::RASTERIZER_DISCARD && self.options.webgl2);
        if !known {
            self.fail(gl::INVALID_ENUM);
        }
        known
    }

    /// `enable` and `disable`.
    pub fn set_enabled(&mut self, what: u32, on: bool) {
        if self.known_switch(what) {
            self.enabled.retain(|e| *e != what);
            if on {
                self.enabled.push(what);
            }
        }
    }

    /// `isEnabled`
    pub fn is_enabled(&self, what: u32) -> bool {
        self.enabled.contains(&what)
    }

    /// `viewport`
    pub fn viewport(&mut self, x: i32, y: i32, width: i32, height: i32) {
        if width < 0 || height < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        let near = |v: i32| v.clamp(-32_768, 32_767);
        let most = MAX_SIZE as i32;
        self.viewport = [near(x), near(y), width.min(most), height.min(most)];
    }

    /// `scissor`
    pub fn scissor(&mut self, x: i32, y: i32, width: i32, height: i32) {
        if width < 0 || height < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        self.scissor = [x, y, width, height];
    }

    /// `clearColor`
    pub fn clear_color(&mut self, color: [f32; 4]) {
        self.clear_color = color;
    }

    /// `clearDepth`
    pub fn clear_depth(&mut self, depth: f32) {
        self.clear_depth = depth.clamp(0.0, 1.0);
    }

    /// `colorMask`
    pub fn color_mask(&mut self, mask: [bool; 4]) {
        self.color_mask = mask;
    }

    /// `depthMask`
    pub fn depth_mask(&mut self, write: bool) {
        self.depth_mask = write;
    }

    /// `depthFunc`
    pub fn depth_func(&mut self, func: u32) {
        if !(gl::NEVER..=gl::ALWAYS).contains(&func) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.depth_func = func;
    }

    /// `depthRange`
    pub fn depth_range(&mut self, near: f32, far: f32) {
        if near > far {
            return self.fail(gl::INVALID_OPERATION);
        }
        self.depth_range = [near.clamp(0.0, 1.0), far.clamp(0.0, 1.0)];
    }

    /// `blendFuncSeparate`: factors for color and for alpha.
    pub fn blend_func(&mut self, source: [u32; 2], target: [u32; 2]) {
        let known = |f: u32| {
            matches!(f, gl::ZERO | gl::ONE)
                || (gl::SRC_COLOR..=gl::SRC_ALPHA_SATURATE).contains(&f)
                || (gl::CONSTANT_COLOR..=gl::ONE_MINUS_CONSTANT_ALPHA).contains(&f)
        };
        if !source.into_iter().chain(target).all(known) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.blend.source = source;
        self.blend.target = target;
    }

    /// `blendEquationSeparate`: equations for color and for alpha.
    pub fn blend_equation(&mut self, equation: [u32; 2]) {
        let known = |e: u32| {
            matches!(
                e,
                gl::FUNC_ADD | gl::FUNC_SUBTRACT | gl::FUNC_REVERSE_SUBTRACT | gl::MIN | gl::MAX
            )
        };
        if !equation.into_iter().all(known) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.blend.equation = equation;
    }

    /// `blendColor`
    pub fn blend_color(&mut self, color: [f32; 4]) {
        self.blend.constant = color;
    }

    /// `cullFace`
    pub fn cull_face(&mut self, side: u32) {
        if !matches!(side, gl::FRONT | gl::BACK | gl::FRONT_AND_BACK) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.cull_face = side;
    }

    /// `frontFace`
    pub fn front_face(&mut self, turn: u32) {
        if !matches!(turn, gl::CW | gl::CCW) {
            return self.fail(gl::INVALID_ENUM);
        }
        self.front_face = turn;
    }

    /// `polygonOffset`
    pub fn polygon_offset(&mut self, factor: f32, units: f32) {
        self.polygon_offset = [factor, units];
    }

    /// `lineWidth`. Lines are always one pixel wide.
    pub fn line_width(&mut self, width: f32) {
        if width > 0.0 {
            self.line_width = width;
        } else {
            self.fail(gl::INVALID_VALUE);
        }
    }

    /// The numbers `getParameter` answers with: settings, limits and the
    /// objects in use. Switches are 0 or 1. `None` for a name that is
    /// unknown or stands for text.
    pub fn parameter(&self, name: u32) -> Option<Vec<f64>> {
        let one = |v: u32| Some(vec![f64::from(v)]);
        let floats = |v: &[f32]| Some(v.iter().map(|v| f64::from(*v)).collect());
        let ints = |v: &[i32]| Some(v.iter().map(|v| f64::from(*v)).collect());
        let size = f64::from(MAX_SIZE);
        let unit = self.units.get(self.active_unit).copied().unwrap_or([0; 2]);
        let (_, _, _, has_depth) = self.target_info(self.draw_framebuffer);
        match name {
            0x0B21 => floats(&[self.line_width]),
            0x0B44 | 0x0BE2 | 0x0BD0 | 0x0B90 | 0x0B71 | 0x0C11 | 0x8037 | 0x809E | 0x80A0
            | 0x8C89 => one(u32::from(self.is_enabled(name))),
            0x0B45 => one(self.cull_face),
            0x0B46 => one(self.front_face),
            0x0B70 => floats(&self.depth_range),
            0x0B72 => one(u32::from(self.depth_mask)),
            0x0B73 => floats(&[self.clear_depth]),
            0x0B74 => one(self.depth_func),
            0x0BA2 => ints(&self.viewport),
            0x0C10 => ints(&self.scissor),
            0x0C22 => floats(&self.clear_color),
            0x0C23 => Some(self.color_mask.iter().map(|v| f64::from(*v)).collect()),
            0x8005 => floats(&self.blend.constant),
            0x8009 => one(self.blend.equation[0]),
            0x883D => one(self.blend.equation[1]),
            0x80C9 => one(self.blend.source[0]),
            0x80CB => one(self.blend.source[1]),
            0x80C8 => one(self.blend.target[0]),
            0x80CA => one(self.blend.target[1]),
            0x8038 => floats(&[self.polygon_offset[0]]),
            0x2A00 => floats(&[self.polygon_offset[1]]),
            // Bits of red, green, blue, alpha, depth and stencil.
            0x0D52..=0x0D54 => one(8),
            0x0D55 => one(if self.draw_framebuffer != 0 || self.options.alpha {
                8
            } else {
                0
            }),
            0x0D56 => one(if has_depth { 24 } else { 0 }),
            0x0D57 | 0x80A8 | 0x80A9 | 0x8B8C => one(0),
            0x0D50 => one(8),
            // Largest texture, cube texture, renderbuffer and viewport.
            0x0D33 | 0x851C | 0x84E8 => Some(vec![size]),
            0x0D3A => Some(vec![size, size]),
            0x846D => floats(&[1.0, MAX_POINT]),
            0x846E => floats(&[1.0, 1.0]),
            0x8869 => one(gl::LIMIT_ATTRIBS),
            0x8872 | 0x8B4C => one(gl::LIMIT_UNITS / 2),
            0x8B4D => one(gl::LIMIT_UNITS),
            0x8DFB | 0x8DFD => one(1024),
            0x8DFC => one(16),
            0x8B49 | 0x8B4A => one(4096),
            0x8B4B => one(64),
            0x8824 | 0x8CDF => one(1),
            0x84E0 => one(0x84C0 + self.active_unit as u32),
            0x8B8D => one(self.program),
            0x8894 => one(self.array_buffer),
            0x8895 => one(self.vertex_array().elements),
            0x85B5 => one(self.vertex_array),
            0x8069 => one(unit[0]),
            0x8514 => one(unit[1]),
            0x8CA6 => one(self.draw_framebuffer),
            0x8CAA => one(self.read_framebuffer),
            0x8CA7 => one(self.renderbuffer),
            // The preferred format and type of `readPixels`.
            0x8B9B => one(gl::RGBA),
            0x8B9A => one(gl::UNSIGNED_BYTE),
            _ => None,
        }
    }

    // ------------------------------------------------------------ targets

    /// Width, height, whether the format is float, and whether there is a
    /// depth buffer, for a framebuffer.
    pub(crate) fn target_info(&self, framebuffer: u32) -> (u32, u32, bool, bool) {
        if framebuffer == 0 {
            let (w, h) = self.size();
            return (w, h, false, self.options.depth);
        }
        let Some(fb) = self.framebuffers.get(&framebuffer) else {
            return (0, 0, false, false);
        };
        let image = fb.color.and_then(|a| self.attached(a));
        let depth = fb.depth.and_then(|a| match a {
            Attachment::Renderbuffer(id) => self.renderbuffers.get(&id)?.depth.as_ref(),
            Attachment::Texture { .. } => None,
        });
        let (w, h, float) =
            image.map_or((0, 0, false), |i| (i.width, i.height, i.texels.is_float()));
        (w, h, float, depth.is_some())
    }

    /// The image behind an attachment.
    pub(crate) fn attached(&self, attachment: Attachment) -> Option<&Image> {
        match attachment {
            Attachment::Texture { id, face, level } => {
                self.textures.get(&id)?.faces.get(face)?.get(level)
            }
            Attachment::Renderbuffer(id) => self.renderbuffers.get(&id)?.color.as_ref(),
        }
    }

    fn attached_mut(&mut self, attachment: Attachment) -> Option<&mut Image> {
        match attachment {
            Attachment::Texture { id, face, level } => {
                let texture = self.textures.get_mut(&id)?;
                texture.faces.get_mut(face)?.get_mut(level)
            }
            Attachment::Renderbuffer(id) => self.renderbuffers.get_mut(&id)?.color.as_mut(),
        }
    }

    /// Takes the color and depth storage of the current target out of the
    /// context, so that drawing can read everything else. A texture that is
    /// drawn to reads as empty meanwhile.
    fn take_target(&mut self) -> Option<Target> {
        let nothing = Texels::U8(Vec::new());
        if self.draw_framebuffer == 0 {
            return Some(Target {
                width: self.canvas.width,
                height: self.canvas.height,
                colors: std::mem::replace(&mut self.canvas.texels, nothing),
                depth: Some(std::mem::take(&mut self.canvas_depth)).filter(|d| !d.is_empty()),
                opaque: !self.options.alpha,
            });
        }
        let fb = self.framebuffers.get(&self.draw_framebuffer)?;
        let (color, depth) = (fb.color?, fb.depth);
        let image = self.attached_mut(color)?;
        let mut target = Target {
            width: image.width,
            height: image.height,
            colors: std::mem::replace(&mut image.texels, nothing),
            depth: None,
            opaque: false,
        };
        if let Some(Attachment::Renderbuffer(id)) = depth {
            let buffer = self.renderbuffers.get_mut(&id);
            target.depth = buffer.and_then(|b| b.depth.as_mut()).map(std::mem::take);
        }
        Some(target)
    }

    fn put_target(&mut self, target: Target) {
        let Target { colors, depth, .. } = target;
        if self.draw_framebuffer == 0 {
            self.canvas.texels = colors;
            self.canvas_depth = depth.unwrap_or_default();
            return;
        }
        let Some(fb) = self.framebuffers.get(&self.draw_framebuffer) else {
            return;
        };
        let (color, depth_at) = (fb.color, fb.depth);
        if let Some(image) = color.and_then(|c| self.attached_mut(c)) {
            image.texels = colors;
        }
        if let (Some(depth), Some(Attachment::Renderbuffer(id))) = (depth, depth_at) {
            if let Some(buffer) = self.renderbuffers.get_mut(&id) {
                buffer.depth = Some(depth);
            }
        }
    }

    /// The part of a target the scissor lets through: left, bottom, right,
    /// top.
    fn clip(&self, width: u32, height: u32) -> [i32; 4] {
        let mut clip = [0, 0, width as i32, height as i32];
        if self.is_enabled(gl::SCISSOR_TEST) {
            let [x, y, w, h] = self.scissor;
            clip = [
                x.max(0),
                y.max(0),
                x.saturating_add(w).min(clip[2]),
                y.saturating_add(h).min(clip[3]),
            ];
        }
        clip
    }

    /// Whether drawing is possible now; reports why not.
    fn can_draw(&mut self) -> bool {
        if self.lost {
            return false;
        }
        if self.framebuffer_status(gl::DRAW_FRAMEBUFFER) != gl::FRAMEBUFFER_COMPLETE {
            self.fail(gl::INVALID_FRAMEBUFFER_OPERATION);
            return false;
        }
        true
    }

    /// `clear`
    pub fn clear(&mut self, mask: u32) {
        if mask & !(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        if !self.can_draw() {
            return;
        }
        let Some(mut target) = self.take_target() else {
            return;
        };
        let [x0, y0, x1, y1] = self.clip(target.width, target.height);
        let mut color = self.clear_color;
        if target.opaque {
            color[3] = 1.0;
        }
        for y in y0..y1 {
            if x0 >= x1 {
                break;
            }
            let row = y as usize * target.width as usize;
            let span = row + x0 as usize..row + x1 as usize;
            if mask & gl::COLOR_BUFFER_BIT != 0 {
                target.fill(span.clone(), color, self.color_mask);
            }
            if mask & gl::DEPTH_BUFFER_BIT != 0 && self.depth_mask {
                let depth = target.depth.as_mut().and_then(|d| d.get_mut(span));
                depth.unwrap_or_default().fill(self.clear_depth);
            }
        }
        self.put_target(target);
    }

    // ------------------------------------------------------------ drawing

    /// `drawArrays`, and `drawArraysInstanced` with `instances` above 1.
    ///
    /// `stop` is asked every few milliseconds, always on this thread. Once
    /// it answers true the call ends and the context is lost.
    pub fn draw_arrays(
        &mut self,
        mode: u32,
        first: i32,
        count: i32,
        instances: i32,
        stop: &dyn Fn() -> bool,
    ) {
        if first < 0 || count < 0 || instances < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        self.draw(mode, DrawOrder::From(first), count, instances, stop);
    }

    /// `drawElements`, and `drawElementsInstanced` with `instances` above 1.
    /// See [`draw_arrays`](Context::draw_arrays) for `stop`.
    pub fn draw_elements(
        &mut self,
        mode: u32,
        count: i32,
        kind: u32,
        offset: i32,
        instances: i32,
        stop: &dyn Fn() -> bool,
    ) {
        if offset < 0 || count < 0 || instances < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        if !matches!(
            kind,
            gl::UNSIGNED_BYTE | gl::UNSIGNED_SHORT | gl::UNSIGNED_INT
        ) {
            return self.fail(gl::INVALID_ENUM);
        }
        let size = type_size(kind).unwrap_or(4);
        let elements = self.vertex_array().elements;
        let have = self.buffers.get(&elements).map(|b| b.data.len());
        let need = (offset as usize).saturating_add(count as usize * size);
        if offset as usize % size != 0 || have.is_none_or(|have| need > have) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let order = DrawOrder::Listed {
            kind,
            offset: offset as usize,
        };
        self.draw(mode, order, count, instances, stop);
    }

    fn draw(
        &mut self,
        mode: u32,
        order: DrawOrder,
        count: i32,
        instances: i32,
        stop: &dyn Fn() -> bool,
    ) {
        if mode > gl::TRIANGLE_FAN {
            return self.fail(gl::INVALID_ENUM);
        }
        if !self.can_draw() {
            return;
        }
        let linked = self.programs.get(&self.program);
        if linked.is_none_or(|p| p.linked.is_none()) {
            return self.fail(gl::INVALID_OPERATION);
        }
        if count == 0 || instances == 0 || self.is_enabled(gl::RASTERIZER_DISCARD) {
            return;
        }
        let Some(mut target) = self.take_target() else {
            return;
        };
        let gate = Gate::new(self.work_limit);
        self.draw_into(
            &mut target,
            mode,
            order,
            [count as u32, instances as u32],
            &gate,
            stop,
        );
        self.put_target(target);
        if gate.is_stopped() {
            self.lose();
        }
    }

    fn draw_into(
        &self,
        target: &mut Target,
        mode: u32,
        order: DrawOrder,
        [count, instances]: [u32; 2],
        gate: &Gate,
        stop: &dyn Fn() -> bool,
    ) {
        let program = self.programs.get(&self.program);
        let Some(program) = program.and_then(|p| p.linked.as_ref()) else {
            return;
        };
        let units: Vec<Option<Sampler<'_>>> = self
            .units
            .iter()
            .enumerate()
            .map(|(i, unit)| {
                // Which of the two textures is meant depends on the type of
                // the uniform that points to this unit.
                let cube = program.uniforms.iter().any(|u| {
                    u.kind == gl::SAMPLER_CUBE
                        && (0..u.count).any(|n| program.sampler_unit(u, n) == Some(i as u32))
                });
                let texture = self.textures.get(&unit[usize::from(cube)])?;
                texture.sampler(self.options.webgl2)
            })
            .collect();
        let feeds: Vec<Feed<'_>> = self
            .vertex_array()
            .attributes
            .iter()
            .zip(self.attribute_values)
            .map(|(a, constant)| Feed {
                array: self.array_of(a),
                constant,
            })
            .collect();
        let settings = Settings {
            width: target.width as i32,
            height: target.height as i32,
            clip: self.clip(target.width, target.height),
            viewport: self.viewport,
            depth_range: self.depth_range,
            depth_test: self.is_enabled(gl::DEPTH_TEST).then_some(self.depth_func),
            depth_write: self.depth_mask,
            blend: self.is_enabled(gl::BLEND).then_some(self.blend),
            color_mask: self.color_mask,
            opaque: target.opaque,
            cull: self.is_enabled(gl::CULL_FACE).then_some(self.cull_face),
            front_is_ccw: self.front_face == gl::CCW,
            offset: self
                .is_enabled(gl::POLYGON_OFFSET_FILL)
                .then_some(self.polygon_offset),
        };
        let order = match order {
            DrawOrder::From(first) => Order::From(first as u32),
            DrawOrder::Listed { kind, offset } => Order::Listed {
                data: self
                    .buffers
                    .get(&self.vertex_array().elements)
                    .and_then(|b| b.data.get(offset..))
                    .unwrap_or_default(),
                kind,
            },
        };
        let call = Call {
            program,
            feeds: &feeds,
            units: &units,
            settings: &settings,
            mode,
            order,
            count,
            instances,
            threads: self.threads,
        };
        let colors = match &mut target.colors {
            Texels::U8(v) => Colors::U8(v),
            Texels::F32(v) => Colors::F32(v),
        };
        call.run(colors, target.depth.as_deref_mut(), gate, stop);
    }

    fn array_of(&self, a: &Attribute) -> Option<Array<'_>> {
        if !a.enabled {
            return None;
        }
        let packed = a.size as usize * type_size(a.kind).unwrap_or(4);
        Some(Array {
            data: self
                .buffers
                .get(&a.buffer)
                .map_or(&[][..], |b| b.data.as_slice()),
            size: a.size,
            kind: a.kind,
            normalized: a.normalized,
            stride: if a.stride == 0 { packed } else { a.stride },
            offset: a.offset,
            divisor: a.divisor,
            integer: a.integer,
        })
    }

    // ------------------------------------------------------------ reading

    /// `readPixels` with format `RGBA`: bytes for `UNSIGNED_BYTE`, or
    /// little-endian floats for `FLOAT`. Bottom row first, rows not padded.
    /// Pixels outside the target are 0. `None` after an error.
    pub fn read_pixels(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        kind: u32,
    ) -> Option<Vec<u8>> {
        let most = 2 * MAX_SIZE as i32;
        if !(0..=most).contains(&width) || !(0..=most).contains(&height) {
            self.fail(gl::INVALID_VALUE);
            return None;
        }
        if !matches!(kind, gl::UNSIGNED_BYTE | gl::FLOAT) {
            self.fail(gl::INVALID_ENUM);
            return None;
        }
        if self.framebuffer_status(gl::READ_FRAMEBUFFER) != gl::FRAMEBUFFER_COMPLETE {
            self.fail(gl::INVALID_FRAMEBUFFER_OPERATION);
            return None;
        }
        let float = kind == gl::FLOAT;
        let pixel = if float { 16 } else { 4 };
        let size = width as usize * height as usize * pixel;
        if size > MAX_MEMORY {
            self.fail(gl::OUT_OF_MEMORY);
            return None;
        }
        let image = self.read_source()?;
        let mut out = vec![0; size];
        for row in 0..height {
            for col in 0..width {
                let (sx, sy) = (x.saturating_add(col), y.saturating_add(row));
                let inside =
                    sx >= 0 && sy >= 0 && (sx as u32) < image.width && (sy as u32) < image.height;
                if !inside {
                    continue;
                }
                let from = sy as usize * image.width as usize + sx as usize;
                let to = (row as usize * width as usize + col as usize) * pixel;
                let Some(to) = out.get_mut(to..to + pixel) else {
                    continue;
                };
                if let (false, Texels::U8(v)) = (float, &image.texels) {
                    to.copy_from_slice(v.get(from * 4..from * 4 + 4).unwrap_or(&[0; 4]));
                    continue;
                }
                let color = image.texels.get(from);
                if float {
                    for (to, c) in to.chunks_exact_mut(4).zip(color) {
                        to.copy_from_slice(&c.to_le_bytes());
                    }
                } else {
                    to.copy_from_slice(&color.map(crate::texture::to_byte));
                }
            }
        }
        Some(out)
    }

    /// The image that reading calls use.
    pub(crate) fn read_source(&self) -> Option<&Image> {
        if self.read_framebuffer == 0 {
            return Some(&self.canvas);
        }
        let fb = self.framebuffers.get(&self.read_framebuffer)?;
        self.attached(fb.color?)
    }

    /// `blitFramebuffer`, for colors. Areas are left, bottom, right, top.
    pub fn blit_framebuffer(&mut self, from: [i32; 4], to: [i32; 4], linear: bool) {
        if !self.can_draw() {
            return;
        }
        let Some(source) = self.read_source().cloned() else {
            return;
        };
        let Some(mut target) = self.take_target() else {
            return;
        };
        let clip = self.clip(target.width, target.height);
        let [fx, fy, fw, fh] = [from[0], from[1], from[2], from[3]].map(i64::from);
        let (fw, fh) = (fw - fx, fh - fy);
        let [tx, ty, tr, tt] = to.map(i64::from);
        let (left, right) = (tx.min(tr), tx.max(tr));
        let (bottom, top) = (ty.min(tt), ty.max(tt));
        let sampler = source.as_sampler(linear);
        let (sw, sh) = (f64::from(source.width), f64::from(source.height));
        for y in bottom.max(i64::from(clip[1]))..top.min(i64::from(clip[3])) {
            for x in left.max(i64::from(clip[0]))..right.min(i64::from(clip[2])) {
                let u = ((x - tx) as f64 + 0.5) / (tr - tx) as f64;
                let v = ((y - ty) as f64 + 0.5) / (tt - ty) as f64;
                let (sx, sy) = (fx as f64 + u * fw as f64, fy as f64 + v * fh as f64);
                if sx < 0.0 || sy < 0.0 || sx >= sw || sy >= sh {
                    continue;
                }
                let color = sampler.sample(0, (sx / sw) as f32, (sy / sh) as f32, 0.0);
                let at = y as usize * target.width as usize + x as usize;
                target.fill(at..at + 1, color, [true; 4]);
            }
        }
        self.put_target(target);
    }
}

/// The storage a draw call writes to.
struct Target {
    width: u32,
    height: u32,
    colors: Texels,
    depth: Option<Vec<f32>>,
    opaque: bool,
}

impl Target {
    fn fill(&mut self, span: std::ops::Range<usize>, color: [f32; 4], mask: [bool; 4]) {
        let span = span.start * 4..span.end * 4;
        match &mut self.colors {
            Texels::U8(v) => {
                let color = color.map(crate::texture::to_byte);
                for p in v.get_mut(span).unwrap_or_default().chunks_exact_mut(4) {
                    if mask == [true; 4] {
                        p.copy_from_slice(&color);
                        continue;
                    }
                    for ((p, c), on) in p.iter_mut().zip(color).zip(mask) {
                        if on {
                            *p = c;
                        }
                    }
                }
            }
            Texels::F32(v) => {
                for p in v.get_mut(span).unwrap_or_default().chunks_exact_mut(4) {
                    for ((p, c), on) in p.iter_mut().zip(color).zip(mask) {
                        if on {
                            *p = c;
                        }
                    }
                }
            }
        }
    }
}

/// Which vertices to draw, before buffers are looked up.
#[derive(Debug, Clone, Copy)]
enum DrawOrder {
    From(i32),
    Listed { kind: u32, offset: usize },
}
