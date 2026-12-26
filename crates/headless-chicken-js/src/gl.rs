//! Native functions behind `webgl.js`: WebGL contexts that draw in memory.
//!
//! All functions are named `gl...` and take the number of a context first.
//! Objects of WebGL are numbers too, 0 means none. Bytes come in as base64,
//! which QuickJS writes natively: reading a typed array's memory directly
//! needs `unsafe`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use data_url::forgiving_base64::decode_to_vec;
use headless_chicken_gl::{Context, Options, consts};
use rquickjs::{Ctx, Exception, Function, Object, Result, TypedArray};

/// Most WebGL contexts a page can have at a time. Each may take some 400 MB.
const MAX_CONTEXTS: usize = 4;

type Shared = Rc<RefCell<HashMap<u32, Context>>>;

/// The WebGL contexts of a page.
#[derive(Clone, Default)]
pub(crate) struct Contexts(Shared);

impl Contexts {
    /// Width, height and picture of a context: RGBA, top row first, colors
    /// not multiplied by alpha.
    pub(crate) fn picture(&self, id: u32) -> Option<(u32, u32, Vec<u8>)> {
        let contexts = self.0.borrow();
        let context = contexts.get(&id)?;
        let (width, height) = context.size();
        Some((width, height, context.picture()))
    }
}

fn bytes(ctx: &Ctx<'_>, base64: &str) -> Result<Vec<u8>> {
    decode_to_vec(base64.as_bytes()).map_err(|_| Exception::throw_type(ctx, "invalid data"))
}

/// The number at a position of a list, 0 if the list is shorter.
fn at(n: &[f64], i: usize) -> f64 {
    n.get(i).copied().unwrap_or(0.0)
}

fn int(n: &[f64], i: usize) -> i32 {
    at(n, i) as i32
}

fn uint(n: &[f64], i: usize) -> u32 {
    at(n, i) as u32
}

fn float(n: &[f64], i: usize) -> f32 {
    at(n, i) as f32
}

fn floats<const N: usize>(n: &[f64], from: usize) -> [f32; N] {
    std::array::from_fn(|i| float(n, from + i))
}

fn ints<const N: usize>(n: &[f64], from: usize) -> [i32; N] {
    std::array::from_fn(|i| int(n, from + i))
}

/// The calls that take numbers and return nothing.
fn call(c: &mut Context, name: &str, n: &[f64]) {
    let on = |i: usize| at(n, i) != 0.0;
    match name {
        "enable" => c.set_enabled(uint(n, 0), on(1)),
        "viewport" => c.viewport(int(n, 0), int(n, 1), int(n, 2), int(n, 3)),
        "scissor" => c.scissor(int(n, 0), int(n, 1), int(n, 2), int(n, 3)),
        "clear" => c.clear(uint(n, 0)),
        "clearColor" => c.clear_color(floats(n, 0)),
        "clearDepth" => c.clear_depth(float(n, 0)),
        "colorMask" => c.color_mask([on(0), on(1), on(2), on(3)]),
        "depthMask" => c.depth_mask(on(0)),
        "depthFunc" => c.depth_func(uint(n, 0)),
        "depthRange" => c.depth_range(float(n, 0), float(n, 1)),
        // Source and target for color, then for alpha.
        "blendFunc" => c.blend_func([uint(n, 0), uint(n, 2)], [uint(n, 1), uint(n, 3)]),
        "blendEquation" => c.blend_equation([uint(n, 0), uint(n, 1)]),
        "blendColor" => c.blend_color(floats(n, 0)),
        "cullFace" => c.cull_face(uint(n, 0)),
        "frontFace" => c.front_face(uint(n, 0)),
        "polygonOffset" => c.polygon_offset(float(n, 0), float(n, 1)),
        "lineWidth" => c.line_width(float(n, 0)),

        "compileShader" => c.compile_shader(uint(n, 0)),
        "attachShader" => c.attach_shader(uint(n, 0), uint(n, 1)),
        "detachShader" => c.detach_shader(uint(n, 0), uint(n, 1)),
        "linkProgram" => c.link_program(uint(n, 0)),
        "useProgram" => c.use_program(uint(n, 0)),

        "bindBuffer" => c.bind_buffer(uint(n, 0), uint(n, 1)),
        "bufferSize" => c.buffer_size(uint(n, 0), at(n, 1) as usize),
        "bindVertexArray" => c.bind_vertex_array(uint(n, 0)),
        "enableAttrib" => c.enable_vertex_attrib(uint(n, 0), on(1)),
        "attribDivisor" => c.vertex_attrib_divisor(uint(n, 0), uint(n, 1)),
        "attrib" => c.vertex_attrib(uint(n, 0), floats(n, 1)),
        "attribInt" => {
            // Through i64, so that -1 and 4294967295 keep their bits.
            let bits = std::array::from_fn(|i| at(n, 1 + i) as i64 as u32);
            c.vertex_attrib_int(uint(n, 0), bits);
        }
        // Index, size, type, normalized, integer, stride, offset.
        "attribPointer" => c.vertex_attrib_pointer(
            uint(n, 0),
            int(n, 1),
            uint(n, 2),
            on(3),
            on(4),
            int(n, 5),
            int(n, 6),
        ),

        "activeTexture" => c.active_texture(uint(n, 0)),
        "bindTexture" => c.bind_texture(uint(n, 0), uint(n, 1)),
        "texParameter" => c.tex_parameter(uint(n, 0), uint(n, 1), uint(n, 2)),
        "generateMipmap" => c.generate_mipmap(uint(n, 0)),
        // Target, level, format, x, y, width, height.
        "copyTexImage" => c.copy_tex_image(uint(n, 0), int(n, 1), uint(n, 2), ints(n, 3)),
        // Target, level, position in the texture, x, y, width, height.
        "copyTexSubImage" => {
            c.copy_tex_sub_image(uint(n, 0), int(n, 1), ints(n, 2), ints(n, 4));
        }

        "bindFramebuffer" => c.bind_framebuffer(uint(n, 0), uint(n, 1)),
        "framebufferTexture" => {
            c.framebuffer_texture(uint(n, 0), uint(n, 1), uint(n, 2), uint(n, 3), int(n, 4))
        }
        "framebufferRenderbuffer" => {
            c.framebuffer_renderbuffer(uint(n, 0), uint(n, 1), uint(n, 2));
        }
        "blitFramebuffer" => c.blit_framebuffer(ints(n, 0), ints(n, 4), on(8)),
        "bindRenderbuffer" => c.bind_renderbuffer(uint(n, 0)),
        "renderbufferStorage" => c.renderbuffer_storage(uint(n, 0), int(n, 1), int(n, 2)),
        _ => {}
    }
}

/// Adds the functions to `api`. `stop` is asked every few milliseconds
/// while a page draws; true ends the drawing and the context is lost.
pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    api: &Object<'js>,
    stop: Rc<dyn Fn() -> bool>,
) -> Result<Contexts> {
    let contexts = Contexts::default();

    // Runs the body with the context whose number comes first. Without such
    // a context the result is the default of its type.
    macro_rules! native {
        ($name:literal, |$c:ident $(, $arg:ident: $ty:ty)*| -> $out:ty $body:block) => {{
            let contexts = Rc::clone(&contexts.0);
            let f = move |id: u32 $(, $arg: $ty)*| -> $out {
                let mut contexts = contexts.borrow_mut();
                let Some($c) = contexts.get_mut(&id) else {
                    return Default::default();
                };
                $body
            };
            api.set($name, Function::new(ctx.clone(), f)?)?;
        }};
    }

    // Flags: 1 alpha, 2 depth, 4 premultiplied alpha, 8 WebGL 2.
    let shared = Rc::clone(&contexts.0);
    let next = RefCell::new(0u32);
    api.set(
        "glNew",
        Function::new(ctx.clone(), move |width: u32, height: u32, flags: u32| {
            let mut contexts = shared.borrow_mut();
            if contexts.len() >= MAX_CONTEXTS {
                return 0;
            }
            let options = Options {
                alpha: flags & 1 != 0,
                depth: flags & 2 != 0,
                premultiplied_alpha: flags & 4 != 0,
                webgl2: flags & 8 != 0,
            };
            let mut id = next.borrow_mut();
            *id += 1;
            contexts.insert(*id, Context::with_options(width, height, options));
            *id
        })?,
    )?;
    let shared = Rc::clone(&contexts.0);
    api.set(
        "glFree",
        Function::new(ctx.clone(), move |id: u32| {
            shared.borrow_mut().remove(&id);
        })?,
    )?;
    native!("glResize", |c, width: u32, height: u32| -> () {
        c.resize(width, height);
    });
    native!("glError", |c| -> u32 { c.error() });
    native!("glLose", |c| -> () { c.lose() });
    native!("glCall", |c, name: String, numbers: Vec<f64>| -> () {
        call(c, &name, &numbers);
    });
    native!("glParameter", |c, name: u32| -> Option<Vec<f64>> {
        c.parameter(name)
    });
    native!("glEnabled", |c, what: u32| -> bool { c.is_enabled(what) });

    // Mode, first, count, instances, and for elements also the type and the
    // offset. Returns false once the context is lost.
    let ask = Rc::clone(&stop);
    native!("glDraw", |c, n: Vec<f64>| -> bool {
        let (mode, first, count, instances) = (uint(&n, 0), int(&n, 1), int(&n, 2), int(&n, 3));
        if n.len() > 4 {
            c.draw_elements(mode, count, uint(&n, 4), int(&n, 5), instances, &*ask);
        } else {
            c.draw_arrays(mode, first, count, instances, &*ask);
        }
        !c.is_lost()
    });

    // Kinds: the two shader types, or 0 program, 1 buffer, 2 texture,
    // 3 framebuffer, 4 renderbuffer, 5 vertex array.
    native!("glCreate", |c, kind: u32| -> u32 {
        match kind {
            0 => c.create_program(),
            1 => c.create_buffer(),
            2 => c.create_texture(),
            3 => c.create_framebuffer(),
            4 => c.create_renderbuffer(),
            5 => c.create_vertex_array(),
            _ => c.create_shader(kind),
        }
    });
    native!("glDelete", |c, kind: u32, object: u32| -> () {
        match kind {
            0 => c.delete_program(object),
            1 => c.delete_buffer(object),
            2 => c.delete_texture(object),
            3 => c.delete_framebuffer(object),
            4 => c.delete_renderbuffer(object),
            5 => c.delete_vertex_array(object),
            _ => c.delete_shader(object),
        }
    });

    native!("glShaderSource", |c, shader: u32, source: String| -> () {
        c.shader_source(shader, &source);
    });
    native!("glOk", |c, is_program: bool, object: u32| -> bool {
        if is_program {
            c.program_ok(object)
        } else {
            c.shader_ok(object)
        }
    });
    native!("glLog", |c, is_program: bool, object: u32| -> String {
        if is_program {
            c.program_log(object).to_owned()
        } else {
            c.shader_log(object).to_owned()
        }
    });
    native!("glBindAttrib", |c,
                             program: u32,
                             index: u32,
                             name: String|
     -> () {
        c.bind_attrib_location(program, index, &name);
    });
    // -1 if there is none.
    native!("glLocation", |c,
                           uniform: bool,
                           program: u32,
                           name: String|
     -> i32 {
        if uniform {
            c.uniform_location(program, &name).unwrap_or(-1)
        } else {
            c.attrib_location(program, &name)
        }
    });
    // Name, size and type of each attribute or uniform, one after the other.
    native!("glActive", |c,
                         uniforms: bool,
                         program: u32|
     -> Vec<String> {
        let list = if uniforms {
            c.active_uniforms(program)
        } else {
            c.active_attribs(program)
        };
        list.into_iter()
            .flat_map(|a| [a.name, a.size.to_string(), a.kind.to_string()])
            .collect()
    });
    // Kind is "f", "i" or "u".
    native!("glUniform", |c,
                          location: i32,
                          kind: String,
                          size: u32,
                          values: Vec<f64>|
     -> () {
        match kind.as_str() {
            "f" => {
                let values: Vec<f32> = values.iter().map(|v| *v as f32).collect();
                c.uniform_f(location, size, &values);
            }
            "i" => {
                let values: Vec<i32> = values.iter().map(|v| *v as i32).collect();
                c.uniform_i(location, size, &values);
            }
            _ => {
                let values: Vec<u32> = values.iter().map(|v| *v as u32).collect();
                c.uniform_ui(location, size, &values);
            }
        }
    });
    native!("glUniformMatrix", |c,
                                location: i32,
                                columns: u32,
                                rows: u32,
                                transpose: bool,
                                values: Vec<f64>|
     -> () {
        let values: Vec<f32> = values.iter().map(|v| *v as f32).collect();
        c.uniform_matrix(location, columns, rows, transpose, &values);
    });
    // The type and then the values.
    native!("glGetUniform", |c,
                             program: u32,
                             location: i32|
     -> Option<Vec<f64>> {
        let value = c.uniform(program, location)?;
        let mut out = vec![f64::from(value.kind)];
        out.extend(value.values);
        Some(out)
    });
    // Enabled, buffer, size, type, normalized, stride, offset, divisor, and
    // the four numbers used while it is disabled.
    native!("glVertexAttrib", |c, index: u32| -> Option<Vec<f64>> {
        c.vertex_attrib_info(index).map(|v| v.to_vec())
    });
    // -1 if no buffer is bound.
    native!("glBufferSize", |c, target: u32| -> f64 {
        c.bound_buffer_size(target).map_or(-1.0, |v| v as f64)
    });
    native!("glTexParameter", |c,
                               target: u32,
                               name: u32|
     -> Option<u32> {
        c.get_tex_parameter(target, name)
    });
    native!("glFramebufferStatus", |c, target: u32| -> u32 {
        c.framebuffer_status(target)
    });
    // Width, height and format of the bound renderbuffer.
    native!("glRenderbufferInfo", |c| -> Option<Vec<u32>> {
        c.renderbuffer_info().map(|v| v.to_vec())
    });

    // Functions that move bytes can fail and need the JavaScript context.
    macro_rules! data {
        ($name:literal, |$ctx:ident, $c:ident $(, $arg:ident: $ty:ty)*| -> $out:ty $body:block) => {{
            let contexts = Rc::clone(&contexts.0);
            let f = move |$ctx: Ctx<'js>, id: u32 $(, $arg: $ty)*| -> Result<$out> {
                let mut contexts = contexts.borrow_mut();
                let Some($c) = contexts.get_mut(&id) else {
                    return Ok(Default::default());
                };
                $body
            };
            api.set($name, Function::new(ctx.clone(), f)?)?;
        }};
    }

    data!("glBufferData", |ctx, c, target: u32, data: String| -> () {
        c.buffer_data(target, bytes(&ctx, &data)?);
        Ok(())
    });
    data!("glBufferSubData", |ctx,
                              c,
                              target: u32,
                              offset: f64,
                              data: String|
     -> () {
        c.buffer_sub_data(target, offset as usize, &bytes(&ctx, &data)?);
        Ok(())
    });
    // Target, level, internal format, width, height, format, type, alignment.
    data!("glTexImage", |ctx,
                         c,
                         n: Vec<f64>,
                         data: Option<String>|
     -> () {
        let data = match data {
            Some(data) => Some(bytes(&ctx, &data)?),
            None => None,
        };
        c.tex_image(
            uint(&n, 0),
            int(&n, 1),
            uint(&n, 2),
            int(&n, 3),
            int(&n, 4),
            uint(&n, 5),
            uint(&n, 6),
            uint(&n, 7),
            data.as_deref(),
        );
        Ok(())
    });
    // Target, level, x, y, width, height, format, type, alignment.
    data!("glTexSubImage", |ctx, c, n: Vec<f64>, data: String| -> () {
        c.tex_sub_image(
            uint(&n, 0),
            int(&n, 1),
            ints(&n, 2),
            uint(&n, 6),
            uint(&n, 7),
            uint(&n, 8),
            &bytes(&ctx, &data)?,
        );
        Ok(())
    });
    // Target, level, internal format, width, height, format, flip,
    // premultiply, and to replace only a part of the texture also x and y.
    data!("glTexPicture", |ctx, c, n: Vec<f64>, rgba: String| -> () {
        c.tex_picture(
            uint(&n, 0),
            int(&n, 1),
            uint(&n, 2),
            ints(&n, 3),
            uint(&n, 5),
            (n.len() > 8).then(|| ints(&n, 8)),
            at(&n, 6) != 0.0,
            at(&n, 7) != 0.0,
            bytes(&ctx, &rgba)?,
        );
        Ok(())
    });
    // x, y, width, height and the type of the numbers.
    data!("glReadPixels", |ctx,
                           c,
                           n: Vec<f64>|
     -> Option<TypedArray<'js, u8>> {
        let kind = uint(&n, 4);
        let kind = if kind == 0 {
            consts::UNSIGNED_BYTE
        } else {
            kind
        };
        c.read_pixels(int(&n, 0), int(&n, 1), int(&n, 2), int(&n, 3), kind)
            .map(|data| TypedArray::<u8>::new(ctx.clone(), data))
            .transpose()
    });
    data!("glPicture", |ctx, c| -> Option<TypedArray<'js, u8>> {
        TypedArray::<u8>::new(ctx.clone(), c.picture()).map(Some)
    });

    Ok(contexts)
}
