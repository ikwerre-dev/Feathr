//! The objects of a context: shaders, programs, buffers, textures and
//! framebuffers.

use std::collections::HashMap;
use std::sync::Arc;

use crate::compile::{Module, compile_source};
use crate::consts as gl;
use crate::context::{ActiveInfo, Context, MAX_SIZE, UniformValue};
use crate::draw::type_size;
use crate::parse::Base;
use crate::program::{Linked, link};
use crate::texture::{Image, Layout, Mip, Sampler, Wrap};
use crate::token::fail;

/// Most mipmap levels, enough for the largest texture.
const MAX_LEVELS: usize = MAX_SIZE.ilog2() as usize + 1;

#[derive(Debug, Default)]
pub(crate) struct Shader {
    kind: u32,
    source: String,
    module: Option<Arc<Module>>,
    log: String,
    /// Deleted, but still attached to a program.
    deleted: bool,
    bytes: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Program {
    /// Vertex and fragment shader.
    shaders: [u32; 2],
    bound: HashMap<String, u32>,
    pub(crate) linked: Option<Linked>,
    log: String,
    /// Deleted, but still in use.
    deleted: bool,
    bytes: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Buffer {
    pub(crate) data: Vec<u8>,
}

/// Settings of one vertex attribute.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Attribute {
    pub(crate) enabled: bool,
    pub(crate) buffer: u32,
    pub(crate) size: u32,
    pub(crate) kind: u32,
    pub(crate) normalized: bool,
    pub(crate) integer: bool,
    pub(crate) stride: usize,
    pub(crate) offset: usize,
    pub(crate) divisor: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct VertexArray {
    pub(crate) attributes: Vec<Attribute>,
    pub(crate) elements: u32,
}

impl Default for VertexArray {
    fn default() -> Self {
        let attribute = Attribute {
            enabled: false,
            buffer: 0,
            size: 4,
            kind: gl::FLOAT,
            normalized: false,
            integer: false,
            stride: 0,
            offset: 0,
            divisor: 0,
        };
        Self {
            attributes: vec![attribute; gl::LIMIT_ATTRIBS as usize],
            elements: 0,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Texture {
    /// Set by the first bind.
    cube: Option<bool>,
    /// The levels of each face; a flat texture only uses the first.
    pub(crate) faces: [Vec<Image>; 6],
    min: u32,
    mag: u32,
    wrap: [u32; 2],
    /// `TEXTURE_MAX_LEVEL`: later levels are not used.
    max_level: u32,
}

impl Default for Texture {
    fn default() -> Self {
        Self {
            cube: None,
            faces: Default::default(),
            min: gl::NEAREST_MIPMAP_LINEAR,
            mag: gl::LINEAR,
            wrap: [gl::REPEAT; 2],
            max_level: 1000,
        }
    }
}

impl Texture {
    fn bytes(&self) -> usize {
        self.faces.iter().flatten().map(|i| i.texels.bytes()).sum()
    }

    /// The texture with its settings, or `None` if it is incomplete, which
    /// makes it black.
    pub(crate) fn sampler(&self, webgl2: bool) -> Option<Sampler<'_>> {
        let cube = self.cube?;
        let first = self.faces[0].first()?;
        let (w, h) = (first.width, first.height);
        let faces = if cube {
            &self.faces[..]
        } else {
            &self.faces[..1]
        };
        let mip = match self.min {
            gl::NEAREST | gl::LINEAR => Mip::None,
            gl::NEAREST_MIPMAP_NEAREST | gl::LINEAR_MIPMAP_NEAREST => Mip::Nearest,
            _ => Mip::Linear,
        };
        let levels = if mip == Mip::None {
            1
        } else {
            w.max(h).max(1).ilog2().min(self.max_level) + 1
        };
        for face in faces {
            for level in 0..levels {
                let image = face.get(level as usize)?;
                let want = ((w >> level).max(1), (h >> level).max(1));
                if w == 0 || h == 0 || (image.width, image.height) != want {
                    return None;
                }
            }
        }
        let odd_size = !w.is_power_of_two() || !h.is_power_of_two();
        let clamped = self.wrap == [gl::CLAMP_TO_EDGE; 2];
        if !webgl2 && odd_size && (mip != Mip::None || !(clamped || cube)) {
            return None;
        }
        let wrap = self.wrap.map(|w| match w {
            gl::CLAMP_TO_EDGE => Wrap::Clamp,
            gl::MIRRORED_REPEAT => Wrap::Mirror,
            _ => Wrap::Repeat,
        });
        let mut slices: [&[Image]; 6] = [&[]; 6];
        for (to, from) in slices.iter_mut().zip(faces) {
            let used = from.len().min(self.max_level as usize + 1);
            *to = from.get(..used)?;
        }
        Some(Sampler {
            faces: slices,
            cube,
            min_linear: matches!(
                self.min,
                gl::LINEAR | gl::LINEAR_MIPMAP_NEAREST | gl::LINEAR_MIPMAP_LINEAR
            ),
            mag_linear: self.mag == gl::LINEAR,
            mip,
            wrap,
        })
    }
}

impl Image {
    /// The image as a texture of one level.
    pub(crate) fn as_sampler(&self, linear: bool) -> Sampler<'_> {
        Sampler {
            faces: [std::slice::from_ref(self), &[], &[], &[], &[], &[]],
            cube: false,
            min_linear: linear,
            mag_linear: linear,
            mip: Mip::None,
            wrap: [Wrap::Clamp; 2],
        }
    }
}

/// What a framebuffer draws to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attachment {
    Texture { id: u32, face: usize, level: usize },
    Renderbuffer(u32),
}

#[derive(Debug, Default)]
pub(crate) struct Framebuffer {
    pub(crate) color: Option<Attachment>,
    pub(crate) depth: Option<Attachment>,
}

#[derive(Debug, Default)]
pub(crate) struct Renderbuffer {
    pub(crate) color: Option<Image>,
    pub(crate) depth: Option<Vec<f32>>,
    width: u32,
    height: u32,
    format: u32,
}

impl Renderbuffer {
    fn bytes(&self) -> usize {
        self.color.as_ref().map_or(0, |i| i.texels.bytes())
            + self.depth.as_ref().map_or(0, |d| d.len() * 4)
    }
}

/// The face of a texture target, and whether it belongs to a cube.
fn face_of(target: u32) -> Option<(usize, bool)> {
    match target {
        gl::TEXTURE_2D => Some((0, false)),
        gl::TEXTURE_CUBE_MAP_POSITIVE_X..=0x851A => {
            Some(((target - gl::TEXTURE_CUBE_MAP_POSITIVE_X) as usize, true))
        }
        _ => None,
    }
}

impl Context {
    // ------------------------------------------------------------ shaders

    /// `createShader`; 0 for an unknown kind.
    pub fn create_shader(&mut self, kind: u32) -> u32 {
        if !matches!(kind, gl::VERTEX_SHADER | gl::FRAGMENT_SHADER) {
            self.fail(gl::INVALID_ENUM);
            return 0;
        }
        let id = self.new_id();
        if id != 0 {
            let shader = Shader {
                kind,
                ..Shader::default()
            };
            self.shaders.insert(id, shader);
        }
        id
    }

    /// `shaderSource`
    pub fn shader_source(&mut self, shader: u32, source: &str) {
        let Some(old) = self.shaders.get(&shader).map(|s| s.source.len()) else {
            return self.fail(gl::INVALID_VALUE);
        };
        if self.reserve(source.len(), old) {
            if let Some(shader) = self.shaders.get_mut(&shader) {
                source.clone_into(&mut shader.source);
            }
        }
    }

    /// `getShaderSource`
    pub fn get_shader_source(&self, shader: u32) -> Option<&str> {
        Some(&self.shaders.get(&shader)?.source)
    }

    /// `compileShader`. See [`shader_ok`](Context::shader_ok) and
    /// [`shader_log`](Context::shader_log) for the result.
    pub fn compile_shader(&mut self, shader: u32) {
        let Some(s) = self.shaders.get(&shader) else {
            return self.fail(gl::INVALID_VALUE);
        };
        let (freed, result) = (
            s.bytes,
            compile_source(&s.source, s.kind == gl::FRAGMENT_SHADER),
        );
        let result = result.and_then(|module| {
            if module.es3 && !self.options.webgl2 {
                return fail(1, "'300 es' : this version needs WebGL 2");
            }
            Ok(module)
        });
        let bytes = result.as_ref().map_or(0, Module::bytes);
        let fits = self.reserve(bytes, freed);
        let Some(s) = self.shaders.get_mut(&shader) else {
            return;
        };
        s.log.clear();
        s.module = None;
        if fits {
            s.bytes = bytes;
        }
        match result {
            Ok(module) if fits => s.module = Some(Arc::new(module)),
            Ok(_) => s.log = "ERROR: 0:0: out of memory\n".into(),
            Err(e) => s.log = format!("ERROR: 0:{}: {}\n", e.line, e.message),
        }
    }

    /// Whether the last compilation of a shader worked.
    pub fn shader_ok(&self, shader: u32) -> bool {
        self.shaders
            .get(&shader)
            .is_some_and(|s| s.module.is_some())
    }

    /// `getShaderInfoLog`
    pub fn shader_log(&self, shader: u32) -> &str {
        self.shaders.get(&shader).map_or("", |s| &s.log)
    }

    /// `deleteShader`. It goes away once no program uses it.
    pub fn delete_shader(&mut self, shader: u32) {
        if let Some(s) = self.shaders.get_mut(&shader) {
            s.deleted = true;
        }
        self.drop_shader(shader);
    }

    fn drop_shader(&mut self, shader: u32) {
        let attached = self.programs.values().any(|p| p.shaders.contains(&shader));
        if !attached && self.shaders.get(&shader).is_some_and(|s| s.deleted) {
            if let Some(s) = self.shaders.remove(&shader) {
                self.release(s.bytes + s.source.len());
            }
        }
    }

    // ----------------------------------------------------------- programs

    /// `createProgram`
    pub fn create_program(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.programs.insert(id, Program::default());
        }
        id
    }

    fn side(&self, shader: u32) -> Option<usize> {
        let kind = self.shaders.get(&shader)?.kind;
        Some(usize::from(kind == gl::FRAGMENT_SHADER))
    }

    /// `attachShader`
    pub fn attach_shader(&mut self, program: u32, shader: u32) {
        let side = self.side(shader);
        let place = side.and_then(|side| self.programs.get_mut(&program)?.shaders.get_mut(side));
        match place {
            Some(place) if *place == 0 => *place = shader,
            Some(_) => self.fail(gl::INVALID_OPERATION),
            None => self.fail(gl::INVALID_VALUE),
        }
    }

    /// `detachShader`
    pub fn detach_shader(&mut self, program: u32, shader: u32) {
        let place = self
            .programs
            .get_mut(&program)
            .and_then(|p| p.shaders.iter_mut().find(|s| **s == shader && shader != 0));
        match place {
            Some(place) => *place = 0,
            None => return self.fail(gl::INVALID_OPERATION),
        }
        self.drop_shader(shader);
    }

    /// `bindAttribLocation`; counts from the next link on.
    pub fn bind_attrib_location(&mut self, program: u32, location: u32, name: &str) {
        if location >= gl::LIMIT_ATTRIBS || name.len() > 1024 {
            return self.fail(gl::INVALID_VALUE);
        }
        match self.programs.get_mut(&program) {
            Some(p) if p.bound.len() < 1024 => {
                p.bound.insert(name.to_owned(), location);
            }
            _ => self.fail(gl::INVALID_VALUE),
        }
    }

    /// `linkProgram`. See [`program_ok`](Context::program_ok) and
    /// [`program_log`](Context::program_log) for the result.
    pub fn link_program(&mut self, program: u32) {
        let Some(p) = self.programs.get(&program) else {
            return self.fail(gl::INVALID_VALUE);
        };
        let [vertex, fragment] = p.shaders.map(|id| {
            let shader = self.shaders.get(&id);
            shader.and_then(|s| s.module.as_ref()).map(Arc::clone)
        });
        let result = match (vertex, fragment) {
            (Some(v), Some(f)) => link(&v, &f, &p.bound),
            _ => Err("A compiled vertex and fragment shader are needed".into()),
        };
        // A program keeps its shaders alive, so their size counts again.
        let bytes = result
            .as_ref()
            .map_or(0, |l| l.bytes() + l.vertex.bytes() + l.fragment.bytes());
        let freed = p.bytes;
        let fits = self.reserve(bytes, freed);
        let Some(p) = self.programs.get_mut(&program) else {
            return;
        };
        p.linked = None;
        p.log.clear();
        if fits {
            p.bytes = bytes;
        }
        match result {
            Ok(linked) if fits => p.linked = Some(linked),
            Ok(_) => p.log = "out of memory".into(),
            Err(log) => p.log = log,
        }
    }

    /// Whether the last link of a program worked.
    pub fn program_ok(&self, program: u32) -> bool {
        self.linked(program).is_some()
    }

    /// `getProgramInfoLog`
    pub fn program_log(&self, program: u32) -> &str {
        self.programs.get(&program).map_or("", |p| &p.log)
    }

    fn linked(&self, program: u32) -> Option<&Linked> {
        self.programs.get(&program)?.linked.as_ref()
    }

    /// `useProgram`; 0 for none.
    pub fn use_program(&mut self, program: u32) {
        if program != 0 && !self.program_ok(program) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let old = std::mem::replace(&mut self.program, program);
        self.drop_program(old);
    }

    /// `deleteProgram`. It goes away once it is no longer in use.
    pub fn delete_program(&mut self, program: u32) {
        if let Some(p) = self.programs.get_mut(&program) {
            p.deleted = true;
        }
        self.drop_program(program);
    }

    fn drop_program(&mut self, program: u32) {
        let gone = self.programs.get(&program).is_some_and(|p| p.deleted);
        if gone && self.program != program {
            if let Some(p) = self.programs.remove(&program) {
                self.release(p.bytes);
                for shader in p.shaders {
                    self.drop_shader(shader);
                }
            }
        }
    }

    /// The vertex attributes a linked program uses, for `getActiveAttrib`.
    pub fn active_attribs(&self, program: u32) -> Vec<ActiveInfo> {
        let attributes = self.linked(program).map(|l| l.attributes.as_slice());
        attributes
            .unwrap_or_default()
            .iter()
            .map(|a| ActiveInfo {
                name: a.name.clone(),
                size: 1,
                kind: a.kind,
            })
            .collect()
    }

    /// The uniforms a linked program uses, for `getActiveUniform`.
    pub fn active_uniforms(&self, program: u32) -> Vec<ActiveInfo> {
        let uniforms = self.linked(program).map(|l| l.uniforms.as_slice());
        uniforms
            .unwrap_or_default()
            .iter()
            .map(|u| ActiveInfo {
                name: if u.array {
                    format!("{}[0]", u.name)
                } else {
                    u.name.clone()
                },
                size: u.count,
                kind: u.kind,
            })
            .collect()
    }

    /// `getAttribLocation`, -1 if the program does not use the name.
    pub fn attrib_location(&self, program: u32, name: &str) -> i32 {
        self.linked(program)
            .and_then(|l| l.attributes.iter().find(|a| a.name == name))
            .map_or(-1, |a| a.location as i32)
    }

    /// `getUniformLocation`, `None` if the program does not use the name.
    pub fn uniform_location(&self, program: u32, name: &str) -> Option<i32> {
        self.linked(program)?.location(name)
    }

    /// `getUniform`
    pub fn uniform(&self, program: u32, location: i32) -> Option<UniformValue> {
        let (kind, values) = self.linked(program)?.value(location)?;
        let signed = matches!(
            kind,
            gl::INT | gl::INT_VEC2..=0x8B55 | gl::SAMPLER_2D | gl::SAMPLER_CUBE
        );
        let flag = matches!(kind, gl::BOOL | gl::BOOL_VEC2..=0x8B59);
        let unsigned = matches!(kind, gl::UNSIGNED_INT | gl::UNSIGNED_INT_VEC2..=0x8DC8);
        let number = |v: &u32| {
            if signed {
                f64::from(*v as i32)
            } else if flag {
                f64::from(*v & 1)
            } else if unsigned {
                f64::from(*v)
            } else {
                f64::from(f32::from_bits(*v))
            }
        };
        Some(UniformValue {
            kind,
            values: values.iter().map(number).collect(),
        })
    }

    fn set_uniform(&mut self, location: i32, base: Base, size: u32, matrix: bool, bits: &[u32]) {
        let program = self.programs.get_mut(&self.program);
        let result = match program.and_then(|p| p.linked.as_mut()) {
            Some(linked) => linked.set(location, base, size, matrix, bits),
            None => Err(gl::INVALID_OPERATION),
        };
        if let Err(code) = result {
            self.fail(code);
        }
    }

    /// `uniform1f` to `uniform4fv`: `size` numbers for each element.
    pub fn uniform_f(&mut self, location: i32, size: u32, values: &[f32]) {
        let bits: Vec<u32> = values.iter().map(|v| v.to_bits()).collect();
        self.set_uniform(location, Base::Float, size, false, &bits);
    }

    /// `uniform1i` to `uniform4iv`: `size` numbers for each element.
    pub fn uniform_i(&mut self, location: i32, size: u32, values: &[i32]) {
        let bits: Vec<u32> = values.iter().map(|v| *v as u32).collect();
        self.set_uniform(location, Base::Int, size, false, &bits);
    }

    /// `uniform1ui` to `uniform4uiv`: `size` numbers for each element.
    pub fn uniform_ui(&mut self, location: i32, size: u32, values: &[u32]) {
        self.set_uniform(location, Base::Uint, size, false, values);
    }

    /// `uniformMatrix2fv` to `uniformMatrix4x3fv`.
    pub fn uniform_matrix(
        &mut self,
        location: i32,
        columns: u32,
        rows: u32,
        transpose: bool,
        values: &[f32],
    ) {
        if !(2..=4).contains(&columns) || !(2..=4).contains(&rows) {
            return self.fail(gl::INVALID_VALUE);
        }
        if transpose && !self.options.webgl2 {
            return self.fail(gl::INVALID_VALUE);
        }
        let size = (columns * rows) as usize;
        let mut bits: Vec<u32> = values.iter().map(|v| v.to_bits()).collect();
        if transpose {
            for matrix in bits.chunks_exact_mut(size) {
                let old = matrix.to_vec();
                for (i, v) in matrix.iter_mut().enumerate() {
                    let (c, r) = (i / rows as usize, i % rows as usize);
                    *v = old.get(r * columns as usize + c).copied().unwrap_or(0);
                }
            }
        }
        self.set_uniform(location, Base::Float, size as u32, true, &bits);
    }

    // ------------------------------------------------------------ buffers

    /// `createBuffer`
    pub fn create_buffer(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.buffers.insert(id, Buffer::default());
        }
        id
    }

    /// `bindBuffer`; 0 for none.
    pub fn bind_buffer(&mut self, target: u32, buffer: u32) {
        if buffer != 0 && !self.buffers.contains_key(&buffer) {
            return self.fail(gl::INVALID_OPERATION);
        }
        match target {
            gl::ARRAY_BUFFER => self.array_buffer = buffer,
            gl::ELEMENT_ARRAY_BUFFER => {
                if let Some(vao) = self.vertex_arrays.get_mut(&self.vertex_array) {
                    vao.elements = buffer;
                }
            }
            // Copy, pixel, uniform and transform feedback buffers.
            0x8F36 | 0x8F37 | 0x88EB | 0x88EC | 0x8A11 | 0x8C8E if self.options.webgl2 => {
                self.other_buffers.insert(target, buffer);
            }
            _ => self.fail(gl::INVALID_ENUM),
        }
    }

    fn bound_buffer(&self, target: u32) -> u32 {
        match target {
            gl::ARRAY_BUFFER => self.array_buffer,
            gl::ELEMENT_ARRAY_BUFFER => self.vertex_array().elements,
            _ => self.other_buffers.get(&target).copied().unwrap_or(0),
        }
    }

    /// `bufferData` with the bytes to store.
    pub fn buffer_data(&mut self, target: u32, data: Vec<u8>) {
        let id = self.bound_buffer(target);
        let Some(freed) = self.buffers.get(&id).map(|b| b.data.len()) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        if self.reserve(data.len(), freed) {
            self.buffers.insert(id, Buffer { data });
        }
    }

    /// `bufferData` with a size only; the buffer is filled with zeros.
    pub fn buffer_size(&mut self, target: u32, size: usize) {
        if size > crate::context::MAX_MEMORY {
            return self.fail(gl::OUT_OF_MEMORY);
        }
        self.buffer_data(target, vec![0; size]);
    }

    /// `bufferSubData`
    pub fn buffer_sub_data(&mut self, target: u32, offset: usize, data: &[u8]) {
        let id = self.bound_buffer(target);
        let Some(buffer) = self.buffers.get_mut(&id) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        let end = offset.saturating_add(data.len());
        match buffer.data.get_mut(offset..end) {
            Some(to) => to.copy_from_slice(data),
            None => self.fail(gl::INVALID_VALUE),
        }
    }

    /// Size of the buffer bound to a target, in bytes.
    pub fn bound_buffer_size(&self, target: u32) -> Option<usize> {
        Some(self.buffers.get(&self.bound_buffer(target))?.data.len())
    }

    /// `deleteBuffer`
    pub fn delete_buffer(&mut self, buffer: u32) {
        let Some(old) = self.buffers.remove(&buffer) else {
            return;
        };
        self.release(old.data.len());
        if self.array_buffer == buffer {
            self.array_buffer = 0;
        }
        self.other_buffers.retain(|_, b| *b != buffer);
        for vao in self.vertex_arrays.values_mut() {
            if vao.elements == buffer {
                vao.elements = 0;
            }
            for a in &mut vao.attributes {
                if a.buffer == buffer {
                    a.buffer = 0;
                }
            }
        }
    }

    // --------------------------------------------------- vertex attributes

    pub(crate) fn vertex_array(&self) -> &VertexArray {
        static NONE: std::sync::LazyLock<VertexArray> =
            std::sync::LazyLock::new(VertexArray::default);
        self.vertex_arrays.get(&self.vertex_array).unwrap_or(&NONE)
    }

    fn attribute(&mut self, index: u32) -> Option<&mut Attribute> {
        let vao = self.vertex_arrays.get_mut(&self.vertex_array)?;
        vao.attributes.get_mut(index as usize)
    }

    /// `createVertexArray`
    pub fn create_vertex_array(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.vertex_arrays.insert(id, VertexArray::default());
        }
        id
    }

    /// `bindVertexArray`; 0 for the one every context starts with.
    pub fn bind_vertex_array(&mut self, array: u32) {
        if self.vertex_arrays.contains_key(&array) {
            self.vertex_array = array;
        } else {
            self.fail(gl::INVALID_OPERATION);
        }
    }

    /// `deleteVertexArray`
    pub fn delete_vertex_array(&mut self, array: u32) {
        if array != 0 && self.vertex_arrays.remove(&array).is_some() && self.vertex_array == array {
            self.vertex_array = 0;
        }
    }

    /// `enableVertexAttribArray` and `disableVertexAttribArray`.
    pub fn enable_vertex_attrib(&mut self, index: u32, on: bool) {
        match self.attribute(index) {
            Some(a) => a.enabled = on,
            None => self.fail(gl::INVALID_VALUE),
        }
    }

    /// `vertexAttribPointer`, or `vertexAttribIPointer` with `integer`.
    #[allow(clippy::too_many_arguments)] // the arguments of the WebGL call
    pub fn vertex_attrib_pointer(
        &mut self,
        index: u32,
        size: i32,
        kind: u32,
        normalized: bool,
        integer: bool,
        stride: i32,
        offset: i32,
    ) {
        if !(1..=4).contains(&size) || !(0..=255).contains(&stride) || offset < 0 {
            return self.fail(gl::INVALID_VALUE);
        }
        let Some(bytes) = type_size(kind) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let buffer = self.array_buffer;
        let aligned = stride as usize % bytes == 0 && offset as usize % bytes == 0;
        if !aligned || (buffer == 0 && offset != 0) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let Some(a) = self.attribute(index) else {
            return self.fail(gl::INVALID_VALUE);
        };
        *a = Attribute {
            enabled: a.enabled,
            divisor: a.divisor,
            buffer,
            size: size as u32,
            kind,
            normalized,
            integer,
            stride: stride as usize,
            offset: offset as usize,
        };
    }

    /// `vertexAttribDivisor`
    pub fn vertex_attrib_divisor(&mut self, index: u32, divisor: u32) {
        match self.attribute(index) {
            Some(a) => a.divisor = divisor,
            None => self.fail(gl::INVALID_VALUE),
        }
    }

    /// `vertexAttrib1f` to `vertexAttrib4fv`; missing values are 0, 0, 0, 1.
    pub fn vertex_attrib(&mut self, index: u32, value: [f32; 4]) {
        self.set_attribute_value(index, value.map(f32::to_bits));
    }

    /// `vertexAttribI4i` and `vertexAttribI4ui`, with the bits of each value.
    pub fn vertex_attrib_int(&mut self, index: u32, value: [u32; 4]) {
        self.set_attribute_value(index, value);
    }

    fn set_attribute_value(&mut self, index: u32, value: [u32; 4]) {
        match self.attribute_values.get_mut(index as usize) {
            Some(to) => *to = value,
            None => self.fail(gl::INVALID_VALUE),
        }
    }

    /// Settings of an attribute, for `getVertexAttrib`: enabled, buffer,
    /// size, type, normalized, stride, offset, divisor, and the four numbers
    /// of its constant value.
    pub fn vertex_attrib_info(&self, index: u32) -> Option<[f64; 12]> {
        let a = self.vertex_array().attributes.get(index as usize)?;
        let value = self.attribute_values.get(index as usize)?;
        let [x, y, z, w] = value.map(|v| f64::from(f32::from_bits(v)));
        Some([
            f64::from(a.enabled),
            f64::from(a.buffer),
            f64::from(a.size),
            f64::from(a.kind),
            f64::from(a.normalized),
            a.stride as f64,
            a.offset as f64,
            f64::from(a.divisor),
            x,
            y,
            z,
            w,
        ])
    }

    // ----------------------------------------------------------- textures

    /// `createTexture`
    pub fn create_texture(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.textures.insert(id, Texture::default());
        }
        id
    }

    /// `activeTexture`, counted from 0.
    pub fn active_texture(&mut self, unit: u32) {
        if unit >= gl::LIMIT_UNITS {
            return self.fail(gl::INVALID_ENUM);
        }
        self.active_unit = unit as usize;
    }

    /// `bindTexture` for flat and cube textures; 0 for none.
    pub fn bind_texture(&mut self, target: u32, texture: u32) {
        let cube = match target {
            gl::TEXTURE_2D => false,
            gl::TEXTURE_CUBE_MAP => true,
            _ => return self.fail(gl::INVALID_ENUM),
        };
        if texture != 0 {
            match self.textures.get_mut(&texture) {
                Some(t) if t.cube.is_none_or(|c| c == cube) => t.cube = Some(cube),
                _ => return self.fail(gl::INVALID_OPERATION),
            }
        }
        if let Some(unit) = self.units.get_mut(self.active_unit) {
            unit[usize::from(cube)] = texture;
        }
    }

    /// `deleteTexture`
    pub fn delete_texture(&mut self, texture: u32) {
        let Some(old) = self.textures.remove(&texture) else {
            return;
        };
        self.release(old.bytes());
        for unit in self.units.iter_mut().flatten() {
            if *unit == texture {
                *unit = 0;
            }
        }
        self.detach(|a| matches!(a, Attachment::Texture { id, .. } if id == texture));
    }

    fn bound_texture(&mut self, cube: bool) -> Option<&mut Texture> {
        let id = self.units.get(self.active_unit)?[usize::from(cube)];
        self.textures.get_mut(&id)
    }

    /// `texParameteri`
    pub fn tex_parameter(&mut self, target: u32, name: u32, value: u32) {
        if !matches!(target, gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP) {
            return self.fail(gl::INVALID_ENUM);
        }
        let valid = match name {
            gl::TEXTURE_MIN_FILTER => matches!(
                value,
                gl::NEAREST | gl::LINEAR | gl::NEAREST_MIPMAP_NEAREST..=gl::LINEAR_MIPMAP_LINEAR
            ),
            gl::TEXTURE_MAG_FILTER => matches!(value, gl::NEAREST | gl::LINEAR),
            gl::TEXTURE_WRAP_S | gl::TEXTURE_WRAP_T => {
                matches!(value, gl::REPEAT | gl::CLAMP_TO_EDGE | gl::MIRRORED_REPEAT)
            }
            gl::TEXTURE_MAX_LEVEL => self.options.webgl2 && value <= 1000,
            // The first level, limits of the level, comparison, third axis
            // and anisotropy have no effect.
            0x8072 | 0x813A..=0x813C | 0x884C | 0x884D | 0x84FE => return,
            _ => false,
        };
        if !valid {
            return self.fail(gl::INVALID_ENUM);
        }
        let Some(t) = self.bound_texture(target == gl::TEXTURE_CUBE_MAP) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        match name {
            gl::TEXTURE_MIN_FILTER => t.min = value,
            gl::TEXTURE_MAG_FILTER => t.mag = value,
            gl::TEXTURE_WRAP_S => t.wrap[0] = value,
            gl::TEXTURE_MAX_LEVEL => t.max_level = value,
            _ => t.wrap[1] = value,
        }
    }

    /// `getTexParameter`
    pub fn get_tex_parameter(&mut self, target: u32, name: u32) -> Option<u32> {
        let t = self.bound_texture(target == gl::TEXTURE_CUBE_MAP)?;
        Some(match name {
            gl::TEXTURE_MIN_FILTER => t.min,
            gl::TEXTURE_MAG_FILTER => t.mag,
            gl::TEXTURE_WRAP_S => t.wrap[0],
            gl::TEXTURE_WRAP_T => t.wrap[1],
            gl::TEXTURE_MAX_LEVEL => t.max_level,
            _ => return None,
        })
    }

    /// `texImage2D`. `data` starts with the first row and has rows aligned to
    /// `align` bytes; without data the image is empty. `internal` matters
    /// for sRGB and float formats only.
    #[allow(clippy::too_many_arguments)] // the arguments of the WebGL call
    pub fn tex_image(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        align: u32,
        data: Option<&[u8]>,
    ) {
        let Some((face, cube)) = face_of(target) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let Some(layout) = Layout::new(format, kind) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let size = 0..=MAX_SIZE as i32;
        if !size.contains(&width)
            || !size.contains(&height)
            || !(0..MAX_LEVELS as i32).contains(&level)
            || (cube && width != height)
        {
            return self.fail(gl::INVALID_VALUE);
        }
        let (w, h, level) = (width as usize, height as usize, level as usize);
        if data.is_some_and(|d| d.len() < layout.needed(w, h, align as usize)) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let float = layout.is_float() || is_float_format(internal);
        let old = self.bound_texture(cube).map(|t| {
            let image = t.faces.get(face).and_then(|f| f.get(level));
            image.map_or(0, |i| i.texels.bytes())
        });
        let Some(old) = old else {
            return self.fail(gl::INVALID_OPERATION);
        };
        if !self.reserve(w * h * if float { 16 } else { 4 }, old) {
            return;
        }
        let mut image = Image::new(width as u32, height as u32, float);
        image.srgb = matches!(internal, gl::SRGB8 | gl::SRGB8_ALPHA8);
        match data {
            Some(data) => {
                let area = [0, 0, width as u32, height as u32];
                layout.store(data, align as usize, &mut image, area);
            }
            // Formats without alpha read as opaque.
            None if !matches!(format, gl::RGBA | gl::ALPHA | gl::LUMINANCE_ALPHA) => {
                for i in 0..w * h {
                    image.texels.set(i, [0.0, 0.0, 0.0, 1.0]);
                }
            }
            None => {}
        }
        let levels = self.bound_texture(cube).and_then(|t| t.faces.get_mut(face));
        if let Some(levels) = levels {
            while levels.len() <= level {
                levels.push(Image::new(0, 0, false));
            }
            if let Some(to) = levels.get_mut(level) {
                *to = image;
            }
        }
    }

    /// `texSubImage2D`; `area` is left, first row, width and height.
    #[allow(clippy::too_many_arguments)] // the arguments of the WebGL call
    pub fn tex_sub_image(
        &mut self,
        target: u32,
        level: i32,
        area: [i32; 4],
        format: u32,
        kind: u32,
        align: u32,
        data: &[u8],
    ) {
        let Some((face, cube)) = face_of(target) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let Some(layout) = Layout::new(format, kind) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let [x, y, w, h] = area;
        if level < 0 || area.iter().any(|v| *v < 0) {
            return self.fail(gl::INVALID_VALUE);
        }
        let image = self
            .bound_texture(cube)
            .and_then(|t| t.faces.get_mut(face)?.get_mut(level as usize));
        let Some(image) = image else {
            return self.fail(gl::INVALID_OPERATION);
        };
        if x.saturating_add(w) > image.width as i32 || y.saturating_add(h) > image.height as i32 {
            return self.fail(gl::INVALID_VALUE);
        }
        if data.len() < layout.needed(w as usize, h as usize, align as usize) {
            return self.fail(gl::INVALID_OPERATION);
        }
        layout.store(data, align as usize, image, area.map(|v| v as u32));
    }

    /// `texImage2D` or, with a position, `texSubImage2D` with a picture:
    /// RGBA bytes, top row first, not multiplied by alpha. Only the channels
    /// `format` names are kept. `flip` and `premultiply` are the settings
    /// `UNPACK_FLIP_Y_WEBGL` and `UNPACK_PREMULTIPLY_ALPHA_WEBGL`.
    #[allow(clippy::too_many_arguments)] // the arguments of the WebGL call
    pub fn tex_picture(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        size: [i32; 2],
        format: u32,
        at: Option<[i32; 2]>,
        flip: bool,
        premultiply: bool,
        mut rgba: Vec<u8>,
    ) {
        if premultiply {
            for p in rgba.chunks_exact_mut(4) {
                let a = u32::from(p[3]);
                for c in p.iter_mut().take(3) {
                    *c = ((u32::from(*c) * a + 127) / 255) as u8;
                }
            }
        }
        match format {
            gl::RGBA => {}
            gl::RGB => rgba.chunks_exact_mut(4).for_each(|p| p[3] = 255),
            gl::RG => rgba
                .chunks_exact_mut(4)
                .for_each(|p| (p[2], p[3]) = (0, 255)),
            gl::RED => rgba
                .chunks_exact_mut(4)
                .for_each(|p| (p[1], p[2], p[3]) = (0, 0, 255)),
            gl::ALPHA => rgba
                .chunks_exact_mut(4)
                .for_each(|p| (p[0], p[1], p[2]) = (0, 0, 0)),
            gl::LUMINANCE | gl::LUMINANCE_ALPHA => {
                for p in rgba.chunks_exact_mut(4) {
                    (p[1], p[2]) = (p[0], p[0]);
                    if format == gl::LUMINANCE {
                        p[3] = 255;
                    }
                }
            }
            _ => return self.fail(gl::INVALID_ENUM),
        }
        let [w, h] = size;
        let row = usize::try_from(w).unwrap_or(0).saturating_mul(4);
        if flip && row > 0 {
            let used = row.saturating_mul(usize::try_from(h).unwrap_or(0));
            if let Some(used) = rgba.get(..used) {
                rgba = used.rchunks_exact(row).flatten().copied().collect();
            }
        }
        let (format, kind) = (gl::RGBA, gl::UNSIGNED_BYTE);
        match at {
            Some([x, y]) => {
                self.tex_sub_image(target, level, [x, y, w, h], format, kind, 1, &rgba);
            }
            None => self.tex_image(target, level, internal, w, h, format, kind, 1, Some(&rgba)),
        }
    }

    /// `copyTexImage2D`
    pub fn copy_tex_image(&mut self, target: u32, level: i32, format: u32, area: [i32; 4]) {
        let [x, y, w, h] = area;
        if let Some(data) = self.read_pixels(x, y, w, h, gl::UNSIGNED_BYTE) {
            let (rgba, byte) = (gl::RGBA, gl::UNSIGNED_BYTE);
            self.tex_image(target, level, format, w, h, rgba, byte, 1, Some(&data));
        }
    }

    /// `copyTexSubImage2D` to the position `to`.
    pub fn copy_tex_sub_image(&mut self, target: u32, level: i32, to: [i32; 2], area: [i32; 4]) {
        let [x, y, w, h] = area;
        if let Some(data) = self.read_pixels(x, y, w, h, gl::UNSIGNED_BYTE) {
            let to = [to[0], to[1], w, h];
            let (rgba, byte) = (gl::RGBA, gl::UNSIGNED_BYTE);
            self.tex_sub_image(target, level, to, rgba, byte, 1, &data);
        }
    }

    /// `generateMipmap`
    pub fn generate_mipmap(&mut self, target: u32) {
        let cube = match target {
            gl::TEXTURE_2D => false,
            gl::TEXTURE_CUBE_MAP => true,
            _ => return self.fail(gl::INVALID_ENUM),
        };
        let webgl2 = self.options.webgl2;
        let Some(texture) = self.bound_texture(cube) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        let faces = if cube { 6 } else { 1 };
        let old = texture.bytes();
        let mut base = 0usize;
        for face in texture.faces.iter().take(faces) {
            let Some(first) = face.first().filter(|i| i.width > 0 && i.height > 0) else {
                return self.fail(gl::INVALID_OPERATION);
            };
            let odd = !first.width.is_power_of_two() || !first.height.is_power_of_two();
            if odd && !webgl2 {
                return self.fail(gl::INVALID_OPERATION);
            }
            base += first.texels.bytes();
        }
        // A thin image shrinks more slowly than by four, but to no more than
        // twice its size in all.
        if !self.reserve(base * 2, old) {
            return;
        }
        let mut new = 0;
        if let Some(texture) = self.bound_texture(cube) {
            for face in texture.faces.iter_mut().take(faces) {
                face.truncate(1);
                while let Some(last) = face.last().filter(|i| i.width > 1 || i.height > 1) {
                    let next = last.halved();
                    face.push(next);
                }
            }
            new = texture.bytes();
        }
        self.release((base * 2).saturating_sub(new));
    }

    // ------------------------------------------------------- framebuffers

    /// `createFramebuffer`
    pub fn create_framebuffer(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.framebuffers.insert(id, Framebuffer::default());
        }
        id
    }

    /// `bindFramebuffer`; 0 for the canvas.
    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: u32) {
        if framebuffer != 0 && !self.framebuffers.contains_key(&framebuffer) {
            return self.fail(gl::INVALID_OPERATION);
        }
        match target {
            gl::FRAMEBUFFER => {
                self.draw_framebuffer = framebuffer;
                self.read_framebuffer = framebuffer;
            }
            gl::DRAW_FRAMEBUFFER => self.draw_framebuffer = framebuffer,
            gl::READ_FRAMEBUFFER => self.read_framebuffer = framebuffer,
            _ => self.fail(gl::INVALID_ENUM),
        }
    }

    /// `deleteFramebuffer`
    pub fn delete_framebuffer(&mut self, framebuffer: u32) {
        if framebuffer != 0 && self.framebuffers.remove(&framebuffer).is_some() {
            for bound in [&mut self.draw_framebuffer, &mut self.read_framebuffer] {
                if *bound == framebuffer {
                    *bound = 0;
                }
            }
        }
    }

    fn detach(&mut self, gone: impl Fn(Attachment) -> bool) {
        for fb in self.framebuffers.values_mut() {
            fb.color = fb.color.filter(|a| !gone(*a));
            fb.depth = fb.depth.filter(|a| !gone(*a));
        }
    }

    fn attach(&mut self, target: u32, point: u32, attachment: Option<Attachment>) {
        let id = match target {
            gl::READ_FRAMEBUFFER => self.read_framebuffer,
            gl::FRAMEBUFFER | gl::DRAW_FRAMEBUFFER => self.draw_framebuffer,
            _ => return self.fail(gl::INVALID_ENUM),
        };
        let Some(fb) = self.framebuffers.get_mut(&id) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        match point {
            gl::COLOR_ATTACHMENT0 => fb.color = attachment,
            gl::DEPTH_ATTACHMENT | gl::DEPTH_STENCIL_ATTACHMENT => fb.depth = attachment,
            gl::STENCIL_ATTACHMENT => {}
            _ => self.fail(gl::INVALID_ENUM),
        }
    }

    /// `framebufferTexture2D`; texture 0 removes what is attached.
    pub fn framebuffer_texture(
        &mut self,
        target: u32,
        point: u32,
        texture_target: u32,
        texture: u32,
        level: i32,
    ) {
        let Some((face, _)) = face_of(texture_target) else {
            return self.fail(gl::INVALID_ENUM);
        };
        let Ok(level) = usize::try_from(level) else {
            return self.fail(gl::INVALID_VALUE);
        };
        if texture != 0 && !self.textures.contains_key(&texture) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let attachment = (texture != 0).then_some(Attachment::Texture {
            id: texture,
            face,
            level,
        });
        self.attach(target, point, attachment);
    }

    /// `framebufferRenderbuffer`; 0 removes what is attached.
    pub fn framebuffer_renderbuffer(&mut self, target: u32, point: u32, renderbuffer: u32) {
        if renderbuffer != 0 && !self.renderbuffers.contains_key(&renderbuffer) {
            return self.fail(gl::INVALID_OPERATION);
        }
        let attachment = (renderbuffer != 0).then_some(Attachment::Renderbuffer(renderbuffer));
        self.attach(target, point, attachment);
    }

    /// `checkFramebufferStatus`
    pub fn framebuffer_status(&self, target: u32) -> u32 {
        let id = if target == gl::READ_FRAMEBUFFER {
            self.read_framebuffer
        } else {
            self.draw_framebuffer
        };
        if id == 0 {
            return gl::FRAMEBUFFER_COMPLETE;
        }
        let Some(color) = self.framebuffers.get(&id).and_then(|fb| fb.color) else {
            return gl::FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        };
        let Some(image) = self.attached(color).filter(|i| i.width > 0 && i.height > 0) else {
            return gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        };
        let depth = self.framebuffers.get(&id).and_then(|fb| fb.depth);
        match depth {
            None => gl::FRAMEBUFFER_COMPLETE,
            Some(Attachment::Renderbuffer(id)) => match self.renderbuffers.get(&id) {
                Some(r) if r.depth.is_none() => gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT,
                Some(r) if (r.width, r.height) == (image.width, image.height) => {
                    gl::FRAMEBUFFER_COMPLETE
                }
                Some(_) => gl::FRAMEBUFFER_INCOMPLETE_DIMENSIONS,
                None => gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT,
            },
            Some(Attachment::Texture { .. }) => gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT,
        }
    }

    // ------------------------------------------------------ renderbuffers

    /// `createRenderbuffer`
    pub fn create_renderbuffer(&mut self) -> u32 {
        let id = self.new_id();
        if id != 0 {
            self.renderbuffers.insert(id, Renderbuffer::default());
        }
        id
    }

    /// `bindRenderbuffer`; 0 for none.
    pub fn bind_renderbuffer(&mut self, renderbuffer: u32) {
        if renderbuffer != 0 && !self.renderbuffers.contains_key(&renderbuffer) {
            return self.fail(gl::INVALID_OPERATION);
        }
        self.renderbuffer = renderbuffer;
    }

    /// `renderbufferStorage`
    pub fn renderbuffer_storage(&mut self, format: u32, width: i32, height: i32) {
        let size = 0..=MAX_SIZE as i32;
        if !size.contains(&width) || !size.contains(&height) {
            return self.fail(gl::INVALID_VALUE);
        }
        let depth = matches!(
            format,
            gl::DEPTH_COMPONENT16
                | gl::DEPTH_COMPONENT24
                | gl::DEPTH_COMPONENT32F
                | gl::DEPTH_STENCIL
                | gl::DEPTH24_STENCIL8
                | gl::DEPTH32F_STENCIL8
        );
        let float = is_float_format(format);
        let Some(old) = self.renderbuffers.get(&self.renderbuffer) else {
            return self.fail(gl::INVALID_OPERATION);
        };
        let pixels = width as usize * height as usize;
        let bytes = match format {
            gl::STENCIL_INDEX8 => 0,
            _ if float => pixels * 16,
            _ => pixels * 4,
        };
        let freed = old.bytes();
        if !self.reserve(bytes, freed) {
            return;
        }
        let (width, height) = (width as u32, height as u32);
        let new = Renderbuffer {
            color: (!depth && bytes > 0).then(|| Image::new(width, height, float)),
            depth: depth.then(|| vec![1.0; pixels]),
            width,
            height,
            format,
        };
        self.renderbuffers.insert(self.renderbuffer, new);
    }

    /// Width, height and format of the bound renderbuffer.
    pub fn renderbuffer_info(&self) -> Option<[u32; 3]> {
        let r = self.renderbuffers.get(&self.renderbuffer)?;
        Some([r.width, r.height, r.format])
    }

    /// `deleteRenderbuffer`
    pub fn delete_renderbuffer(&mut self, renderbuffer: u32) {
        let Some(old) = self.renderbuffers.remove(&renderbuffer) else {
            return;
        };
        self.release(old.bytes());
        if self.renderbuffer == renderbuffer {
            self.renderbuffer = 0;
        }
        self.detach(|a| a == Attachment::Renderbuffer(renderbuffer));
    }
}

fn is_float_format(format: u32) -> bool {
    matches!(
        format,
        gl::RGBA16F
            | gl::RGBA32F
            | gl::RGB16F
            | gl::RGB32F
            | gl::RG16F
            | gl::RG32F
            | gl::R16F
            | gl::R32F
            | gl::R11F_G11F_B10F
    )
}
