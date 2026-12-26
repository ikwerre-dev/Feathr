#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::consts as gl;
use crate::{Context, MAX_MEMORY, MAX_SIZE, Options};

const FLAT: &str = "attribute vec4 p; void main() { gl_Position = p; }";
/// Two triangles over the whole canvas.
const FULL: [f32; 12] = [
    -1.0, -1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0,
];

fn never() -> bool {
    false
}

fn shader(c: &mut Context, kind: u32, source: &str) -> u32 {
    let s = c.create_shader(kind);
    c.shader_source(s, source);
    c.compile_shader(s);
    assert!(c.shader_ok(s), "{}\n{source}", c.shader_log(s));
    s
}

fn program(c: &mut Context, vertex: &str, fragment: &str) -> u32 {
    let v = shader(c, gl::VERTEX_SHADER, vertex);
    let f = shader(c, gl::FRAGMENT_SHADER, fragment);
    let p = c.create_program();
    c.attach_shader(p, v);
    c.attach_shader(p, f);
    c.link_program(p);
    assert!(c.program_ok(p), "{}", c.program_log(p));
    c.use_program(p);
    p
}

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Feeds an attribute from a new buffer.
fn attribute(c: &mut Context, p: u32, name: &str, size: i32, values: &[f32]) {
    let b = c.create_buffer();
    c.bind_buffer(gl::ARRAY_BUFFER, b);
    c.buffer_data(gl::ARRAY_BUFFER, floats(values));
    let at = c.attrib_location(p, name);
    assert!(at >= 0, "{name}");
    c.vertex_attrib_pointer(at as u32, size, gl::FLOAT, false, false, 0, 0);
    c.enable_vertex_attrib(at as u32, true);
}

fn pixel(c: &mut Context, x: i32, y: i32) -> [u8; 4] {
    let out = c.read_pixels(x, y, 1, 1, gl::UNSIGNED_BYTE).unwrap();
    out.try_into().unwrap()
}

fn near(got: [u8; 4], want: [u8; 4]) {
    let far = got.iter().zip(want).any(|(a, b)| a.abs_diff(b) > 1);
    assert!(!far, "{got:?}, not {want:?}");
}

/// Draws a fragment shader over a canvas and returns the context.
fn paint(size: u32, fragment: &str) -> Context {
    let mut c = Context::with_options(
        size,
        size,
        Options {
            webgl2: true,
            ..Options::default()
        },
    );
    let vertex = if fragment.starts_with("#version 300") {
        "#version 300 es\nin vec4 p; out vec2 uv; void main() { gl_Position = p; uv = p.xy * 0.5 + 0.5; }"
    } else {
        "attribute vec4 p; varying vec2 uv; void main() { gl_Position = p; uv = p.xy * 0.5 + 0.5; }"
    };
    let p = program(&mut c, vertex, fragment);
    attribute(&mut c, p, "p", 2, &FULL);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(c.error(), gl::NO_ERROR);
    c
}

/// The color a fragment body computes for the first pixel.
fn result(body: &str) -> [u8; 4] {
    let source = format!("precision highp float; varying vec2 uv; {body}");
    pixel(&mut paint(2, &source), 0, 0)
}

/// Checks boolean expressions, one shader each.
fn holds(before: &str, tests: &[&str]) {
    for test in tests {
        let got = result(&format!(
            "{before} void main() {{ gl_FragColor = vec4(({test}) ? 1.0 : 0.0, uv, 1.0); }}"
        ));
        assert_eq!(got[0], 255, "{test}");
    }
}

fn holds3(before: &str, tests: &[&str]) {
    for test in tests {
        let source = format!(
            "#version 300 es\nprecision highp float; in vec2 uv; out vec4 o; {before} void main() {{ o = vec4(({test}) ? 1.0 : 0.0, uv, 1.0); }}"
        );
        assert_eq!(pixel(&mut paint(2, &source), 0, 0)[0], 255, "{test}");
    }
}

fn log_of(kind: u32, source: &str) -> String {
    let mut c = Context::new(1, 1);
    let s = c.create_shader(kind);
    c.shader_source(s, source);
    c.compile_shader(s);
    assert!(!c.shader_ok(s), "compiled: {source:.300}");
    c.shader_log(s).to_owned()
}

fn fragment_log(source: &str) -> String {
    log_of(gl::FRAGMENT_SHADER, source)
}

// ---------------------------------------------------------------- drawing

#[test]
fn triangle_covers_the_right_pixels() {
    let mut c = Context::new(10, 10);
    c.clear_color([0.0, 0.0, 1.0, 1.0]);
    c.clear(gl::COLOR_BUFFER_BIT);
    let p = program(
        &mut c,
        FLAT,
        "void main() { gl_FragColor = vec4(1, 0, 0, 1); }",
    );
    // The lower left half.
    attribute(&mut c, p, "p", 2, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0]);
    c.draw_arrays(gl::TRIANGLES, 0, 3, 1, &never);
    assert_eq!(pixel(&mut c, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut c, 4, 4), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut c, 6, 6), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut c, 20, 0), [0; 4]);
    // The picture starts with the top row.
    let picture = c.picture();
    assert_eq!(picture[..4], [0, 0, 255, 255]);
    assert_eq!(picture[9 * 40..9 * 40 + 4], [255, 0, 0, 255]);
}

#[test]
fn shared_edges_are_drawn_once() {
    // A fan around an odd point, so edges cross pixel centers.
    for center in [[0.0, 0.0], [0.13, -0.37], [0.25, 0.5]] {
        let mut c = Context::new(64, 64);
        let p = program(&mut c, FLAT, "void main() { gl_FragColor = vec4(0.25); }");
        let mut points = vec![center[0], center[1]];
        for corner in [
            [-1.0, -1.0],
            [0.0, -1.0],
            [1.0, -1.0],
            [1.0, 1.0],
            [-0.5, 1.0],
            [-1.0, 1.0],
            [-1.0, -1.0],
        ] {
            points.extend(corner);
        }
        attribute(&mut c, p, "p", 2, &points);
        c.set_enabled(gl::BLEND, true);
        c.blend_func([gl::ONE; 2], [gl::ONE; 2]);
        c.draw_arrays(gl::TRIANGLE_FAN, 0, 8, 1, &never);
        let all = c.read_pixels(0, 0, 64, 64, gl::UNSIGNED_BYTE).unwrap();
        assert!(all.iter().all(|v| *v == 64), "center {center:?}");
    }
}

#[test]
fn depth_test_keeps_the_nearest() {
    let mut c = Context::new(4, 4);
    let source = "uniform vec4 color; void main() { gl_FragColor = color; }";
    let p = program(
        &mut c,
        "attribute vec2 p; uniform float z; void main() { gl_Position = vec4(p, z, 1.0); }",
        &source.replace("uniform vec4", "precision mediump float; uniform vec4"),
    );
    attribute(&mut c, p, "p", 2, &FULL);
    c.set_enabled(gl::DEPTH_TEST, true);
    c.clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT);
    let z = c.uniform_location(p, "z").unwrap();
    let color = c.uniform_location(p, "color").unwrap();
    for (depth, rgba) in [
        (0.5, [1.0, 0.0, 0.0, 1.0]),
        (-0.5, [0.0, 1.0, 0.0, 1.0]),
        (0.0, [0.0, 0.0, 1.0, 1.0]),
    ] {
        c.uniform_f(z, 1, &[depth]);
        c.uniform_f(color, 4, &rgba);
        c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    }
    assert_eq!(pixel(&mut c, 1, 1), [0, 255, 0, 255]);
    // Outside the near and far plane nothing is drawn.
    c.set_enabled(gl::DEPTH_TEST, false);
    c.uniform_f(z, 1, &[1.5]);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(pixel(&mut c, 1, 1), [0, 255, 0, 255]);
    assert_eq!(c.error(), gl::NO_ERROR);
}

#[test]
fn blends_masks_and_scissors() {
    let mut c = Context::new(4, 4);
    c.clear_color([0.0, 0.0, 1.0, 1.0]);
    c.clear(gl::COLOR_BUFFER_BIT);
    let p = program(
        &mut c,
        FLAT,
        "void main() { gl_FragColor = vec4(1, 0, 0, 0.25); }",
    );
    attribute(&mut c, p, "p", 2, &FULL);
    c.set_enabled(gl::BLEND, true);
    c.blend_func([gl::SRC_ALPHA; 2], [gl::ONE_MINUS_SRC_ALPHA; 2]);
    c.set_enabled(gl::SCISSOR_TEST, true);
    c.scissor(0, 0, 2, 4);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 0, 0), [64, 0, 191, 207]);
    assert_eq!(pixel(&mut c, 2, 0), [0, 0, 255, 255]);
    c.blend_equation([gl::FUNC_REVERSE_SUBTRACT, gl::MAX]);
    c.blend_func([gl::ONE; 2], [gl::ONE; 2]);
    c.color_mask([false, true, true, true]);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 0, 0), [64, 0, 191, 207]);
    c.color_mask([true; 4]);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 0, 0), [0, 0, 191, 207]);
}

#[test]
fn culls_by_direction() {
    let mut c = Context::new(4, 4);
    let source = "void main() { gl_FragColor = gl_FrontFacing ? vec4(1) : vec4(0, 1, 0, 1); }";
    let p = program(&mut c, FLAT, source);
    attribute(&mut c, p, "p", 2, &FULL);
    c.set_enabled(gl::CULL_FACE, true);
    c.cull_face(gl::FRONT);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(pixel(&mut c, 1, 1), [0; 4]);
    c.front_face(gl::CW);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(pixel(&mut c, 1, 1), [0, 255, 0, 255]);
}

#[test]
fn draws_points_with_coordinates() {
    let mut c = Context::new(16, 16);
    let p = program(
        &mut c,
        "attribute vec2 p; void main() { gl_Position = vec4(p, 0, 1); gl_PointSize = 8.0; }",
        "precision mediump float; void main() { gl_FragColor = vec4(gl_PointCoord, 0, 1); }",
    );
    attribute(&mut c, p, "p", 2, &[0.0, 0.0]);
    c.draw_arrays(gl::POINTS, 0, 1, 1, &never);
    assert_eq!(pixel(&mut c, 3, 8), [0; 4]);
    assert_eq!(pixel(&mut c, 12, 8), [0; 4]);
    // Left and top start at 0; pixel centers are half a pixel in.
    near(pixel(&mut c, 4, 11), [16, 16, 0, 255]);
    near(pixel(&mut c, 11, 4), [239, 239, 0, 255]);
}

#[test]
fn draws_lines_once_per_step() {
    let mut c = Context::new(8, 8);
    let p = program(&mut c, FLAT, "void main() { gl_FragColor = vec4(0.5); }");
    attribute(&mut c, p, "p", 2, &[-1.0, 0.1, 0.0, 0.1, 1.0, 0.1]);
    c.set_enabled(gl::BLEND, true);
    c.blend_func([gl::ONE; 2], [gl::ONE; 2]);
    c.draw_arrays(gl::LINE_STRIP, 0, 3, 1, &never);
    let all = c.read_pixels(0, 0, 8, 8, gl::UNSIGNED_BYTE).unwrap();
    let lit: Vec<u8> = all.chunks(4).map(|p| p[0]).collect();
    assert_eq!(lit.iter().filter(|v| **v == 128).count(), 8);
    assert!(lit[4 * 8..5 * 8].iter().all(|v| *v == 128));
}

#[test]
fn uniforms_and_matrices_reach_shaders() {
    let mut c = Context::new(8, 8);
    let p = program(
        &mut c,
        "attribute vec2 p; uniform mat4 m; void main() { gl_Position = m * vec4(p, 0, 1); }",
        "precision mediump float; struct Light { vec3 color; float power[2]; };
         uniform Light lights[2]; uniform ivec2 pick; uniform bool on;
         void main() { gl_FragColor = on ? vec4(lights[1].color * lights[1].power[1], float(pick.y) / 255.0) : vec4(0); }",
    );
    attribute(&mut c, p, "p", 2, &FULL);
    let m = c.uniform_location(p, "m").unwrap();
    // Half the size, moved to the right (columns first).
    #[rustfmt::skip]
    c.uniform_matrix(m, 4, 4, false, &[
        0.5, 0.0, 0.0, 0.0,  0.0, 1.0, 0.0, 0.0,  0.0, 0.0, 1.0, 0.0,  0.5, 0.0, 0.0, 1.0,
    ]);
    let at = c.uniform_location(p, "lights[1].color").unwrap();
    c.uniform_f(at, 3, &[1.0, 0.5, 0.25]);
    let at = c.uniform_location(p, "lights[1].power[1]").unwrap();
    c.uniform_f(at, 1, &[0.5]);
    let at = c.uniform_location(p, "pick").unwrap();
    c.uniform_i(at, 2, &[7, 200]);
    assert_eq!(c.uniform(p, at).unwrap().values, [7.0, 200.0]);
    let at = c.uniform_location(p, "on").unwrap();
    c.uniform_i(at, 1, &[1]);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(c.error(), gl::NO_ERROR);
    near(pixel(&mut c, 5, 3), [128, 64, 32, 200]);
    assert_eq!(pixel(&mut c, 3, 3), [0; 4]);
    let names: Vec<String> = c.active_uniforms(p).into_iter().map(|u| u.name).collect();
    assert!(
        names.contains(&"lights[0].power[0]".to_owned()),
        "{names:?}"
    );
    // Wrong types are refused.
    c.uniform_f(at, 3, &[1.0; 3]);
    assert_eq!(c.error(), gl::INVALID_OPERATION);
    assert_eq!(c.uniform_location(p, "nothing"), None);
}

#[test]
fn varyings_follow_perspective() {
    let mut c = Context::new(100, 4);
    let p = program(
        &mut c,
        "attribute vec4 p; attribute float a; varying float v; void main() { gl_Position = p; v = a; }",
        "precision highp float; varying float v; void main() { gl_FragColor = vec4(v, 0, 0, 1); }",
    );
    // The right side is three times as far away.
    #[rustfmt::skip]
    attribute(&mut c, p, "p", 4, &[
        -1.0, -1.0, 0.0, 1.0,  3.0, -3.0, 0.0, 3.0,  -1.0, 1.0, 0.0, 1.0,  3.0, 3.0, 0.0, 3.0,
    ]);
    attribute(&mut c, p, "a", 1, &[0.0, 1.0, 0.0, 1.0]);
    c.draw_arrays(gl::TRIANGLE_STRIP, 0, 4, 1, &never);
    // At screen position s: (s / 3) / ((1 - s) + s / 3).
    for x in [10, 50, 90] {
        let s = (x as f32 + 0.5) / 100.0;
        let want = (s / 3.0) / (1.0 - s + s / 3.0);
        near(
            pixel(&mut c, x, 2),
            [(want * 255.0).round() as u8, 0, 0, 255],
        );
    }
}

#[test]
fn clips_at_the_near_plane() {
    let mut c = Context::new(20, 20);
    let p = program(
        &mut c,
        "attribute vec4 p; varying float v; void main() { gl_Position = p; v = p.w; }",
        "precision highp float; varying float v; void main() { gl_FragColor = vec4(v, 0, 0, 1); }",
    );
    // One corner is behind the eye.
    #[rustfmt::skip]
    attribute(&mut c, p, "p", 4, &[
        -1.0, -1.0, 0.0, 1.0,  1.0, -1.0, 0.0, 1.0,  0.0, 2.0, -2.0, -1.0,
    ]);
    c.draw_arrays(gl::TRIANGLES, 0, 3, 1, &never);
    let bottom = pixel(&mut c, 10, 0);
    assert!(bottom[0] > 225 && bottom[3] == 255, "{bottom:?}");
    assert_eq!(pixel(&mut c, 10, 15), [0; 4]);
    assert_eq!(c.error(), gl::NO_ERROR);
}

#[test]
fn draws_elements_and_instances() {
    let mut c = Context::new(8, 8);
    let p = program(
        &mut c,
        "attribute vec2 p; attribute vec2 shift; void main() { gl_Position = vec4(p * 0.25 + shift, 0, 1); }",
        "void main() { gl_FragColor = vec4(1); }",
    );
    attribute(
        &mut c,
        p,
        "p",
        2,
        &[-1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0],
    );
    attribute(&mut c, p, "shift", 2, &[-0.75, -0.75, 0.75, 0.75]);
    c.vertex_attrib_divisor(c.attrib_location(p, "shift") as u32, 1);
    let b = c.create_buffer();
    c.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, b);
    c.buffer_data(gl::ELEMENT_ARRAY_BUFFER, vec![9, 9, 0, 1, 2, 0, 2, 3]);
    c.draw_elements(gl::TRIANGLES, 6, gl::UNSIGNED_BYTE, 2, 2, &never);
    assert_eq!(c.error(), gl::NO_ERROR);
    let all = c.read_pixels(0, 0, 8, 8, gl::UNSIGNED_BYTE).unwrap();
    assert_eq!(all.iter().filter(|v| **v == 255).count(), 2 * 4 * 4);
    assert_eq!(pixel(&mut c, 0, 0), [255; 4]);
    assert_eq!(pixel(&mut c, 7, 7), [255; 4]);
    // Too many indices are an error; wild ones read zeros.
    c.draw_elements(gl::TRIANGLES, 9, gl::UNSIGNED_BYTE, 2, 1, &never);
    assert_eq!(c.error(), gl::INVALID_OPERATION);
    c.buffer_data(gl::ELEMENT_ARRAY_BUFFER, vec![255; 24]);
    c.draw_elements(gl::TRIANGLES, 6, gl::UNSIGNED_INT, 0, 1, &never);
    assert_eq!(c.error(), gl::NO_ERROR);
}

#[test]
fn reads_packed_attributes() {
    let mut c = Context::new(2, 2);
    let p = program(
        &mut c,
        "attribute vec2 p; attribute vec4 color; varying vec4 v; void main() { gl_Position = vec4(p, 0, 1); v = color; }",
        "precision highp float; varying vec4 v; void main() { gl_FragColor = v; }",
    );
    // Position as two shorts, color as four bytes, in one buffer.
    let mut data = vec![0u8; 4];
    for [x, y] in [
        [-32767i16, -32767],
        [32767, -32767],
        [-32767, 32767],
        [32767, 32767],
    ] {
        data.extend(x.to_le_bytes());
        data.extend(y.to_le_bytes());
        data.extend([255, 128, 0, 255]);
    }
    let b = c.create_buffer();
    c.bind_buffer(gl::ARRAY_BUFFER, b);
    c.buffer_size(gl::ARRAY_BUFFER, data.len());
    c.buffer_sub_data(gl::ARRAY_BUFFER, 4, &data[4..]);
    let (at, color) = (
        c.attrib_location(p, "p") as u32,
        c.attrib_location(p, "color") as u32,
    );
    c.vertex_attrib_pointer(at, 2, gl::SHORT, true, false, 8, 4);
    c.vertex_attrib_pointer(color, 4, gl::UNSIGNED_BYTE, true, false, 8, 8);
    c.enable_vertex_attrib(at, true);
    c.enable_vertex_attrib(color, true);
    c.draw_arrays(gl::TRIANGLE_STRIP, 0, 4, 1, &never);
    near(pixel(&mut c, 1, 0), [255, 128, 0, 255]);
    c.buffer_sub_data(gl::ARRAY_BUFFER, 30, &[0; 40]);
    assert_eq!(c.error(), gl::INVALID_VALUE);
}

// --------------------------------------------------------------- textures

#[test]
fn filters_textures() {
    let mut c = Context::new(4, 1);
    let p = program(
        &mut c,
        "attribute vec2 p; varying vec2 uv; void main() { gl_Position = vec4(p, 0, 1); uv = p * 0.5 + 0.5; }",
        "precision highp float; varying vec2 uv; uniform sampler2D map; void main() { gl_FragColor = texture2D(map, uv); }",
    );
    attribute(&mut c, p, "p", 2, &FULL);
    let t = c.create_texture();
    c.active_texture(3);
    c.bind_texture(gl::TEXTURE_2D, t);
    let map = c.uniform_location(p, "map").unwrap();
    c.uniform_i(map, 1, &[3]);
    let two = [0, 0, 0, 255, 200, 100, 0, 255];
    c.tex_image(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        2,
        1,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        4,
        Some(&two),
    );
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    // Without mipmaps the texture is not complete and reads as black.
    assert_eq!(pixel(&mut c, 3, 0), [0, 0, 0, 255]);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    // Texel centers are at 0.25 and 0.75.
    near(pixel(&mut c, 0, 0), [0, 0, 0, 255]);
    near(pixel(&mut c, 1, 0), [50, 25, 0, 255]);
    near(pixel(&mut c, 2, 0), [150, 75, 0, 255]);
    near(pixel(&mut c, 3, 0), [200, 100, 0, 255]);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 1, 0), [0, 0, 0, 255]);
    c.generate_mipmap(gl::TEXTURE_2D);
    c.tex_parameter(
        gl::TEXTURE_2D,
        gl::TEXTURE_MIN_FILTER,
        gl::LINEAR_MIPMAP_LINEAR,
    );
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 3, 0), [200, 100, 0, 255]);
    assert_eq!(c.error(), gl::NO_ERROR);
}

#[test]
fn needs_no_levels_after_the_last() {
    let mut c = paint(
        1,
        "precision highp float; uniform sampler2D map; void main() { gl_FragColor = texture2D(map, vec2(0.5)); }",
    );
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_2D, t);
    let color = [9; 16];
    c.tex_image(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        2,
        2,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        4,
        Some(&color),
    );
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(pixel(&mut c, 0, 0), [0, 0, 0, 255]);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MAX_LEVEL, 0);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(pixel(&mut c, 0, 0), [9; 4]);
}

#[test]
fn converts_texture_formats() {
    for (format, kind, data, want) in [
        (gl::RGB, gl::UNSIGNED_BYTE, vec![1, 2, 3], [1, 2, 3, 255]),
        (gl::LUMINANCE, gl::UNSIGNED_BYTE, vec![9], [9, 9, 9, 255]),
        (gl::ALPHA, gl::UNSIGNED_BYTE, vec![9], [0, 0, 0, 9]),
        (
            gl::LUMINANCE_ALPHA,
            gl::UNSIGNED_BYTE,
            vec![9, 7],
            [9, 9, 9, 7],
        ),
        (
            gl::RGB,
            gl::UNSIGNED_SHORT_5_6_5,
            vec![0, 0xF8],
            [255, 0, 0, 255],
        ),
        (
            gl::RGBA,
            gl::FLOAT,
            floats(&[0.2, 0.4, 0.6, 0.8]),
            [51, 102, 153, 204],
        ),
    ] {
        let mut c = Context::new(1, 1);
        let t = c.create_texture();
        c.bind_texture(gl::TEXTURE_2D, t);
        c.tex_image(
            gl::TEXTURE_2D,
            0,
            format,
            1,
            1,
            format,
            kind,
            1,
            Some(&data),
        );
        let fb = c.create_framebuffer();
        c.bind_framebuffer(gl::FRAMEBUFFER, fb);
        c.framebuffer_texture(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, t, 0);
        assert_eq!(pixel(&mut c, 0, 0), want);
    }
}

#[test]
fn prepares_pictures() {
    let mut c = Context::new(1, 1);
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_2D, t);
    let fb = c.create_framebuffer();
    c.bind_framebuffer(gl::FRAMEBUFFER, fb);
    c.framebuffer_texture(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, t, 0);
    let two = vec![200, 100, 50, 128, 1, 2, 3, 255];
    c.tex_picture(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        [1, 2],
        gl::RGBA,
        None,
        true,
        true,
        two.clone(),
    );
    assert_eq!(pixel(&mut c, 0, 0), [1, 2, 3, 255]);
    assert_eq!(pixel(&mut c, 0, 1), [100, 50, 25, 128]);
    let at = Some([0, 1]);
    let one = two[4..].to_vec();
    c.tex_picture(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        [1, 1],
        gl::LUMINANCE,
        at,
        false,
        false,
        one,
    );
    assert_eq!(pixel(&mut c, 0, 1), [1, 1, 1, 255]);
    c.tex_picture(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        [9, 9],
        gl::RGBA,
        None,
        true,
        false,
        two,
    );
    assert_eq!(c.error(), gl::INVALID_OPERATION);
}

#[test]
fn samples_cube_faces() {
    let mut c = Context::new(1, 1);
    let p = program(
        &mut c,
        FLAT,
        "precision highp float; uniform samplerCube sky; uniform vec3 way; void main() { gl_FragColor = textureCube(sky, way); }",
    );
    attribute(&mut c, p, "p", 2, &FULL);
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_CUBE_MAP, t);
    c.tex_parameter(gl::TEXTURE_CUBE_MAP, gl::TEXTURE_MIN_FILTER, gl::LINEAR);
    for face in 0..6 {
        let color = [face * 40, 0, 0, 255];
        let target = gl::TEXTURE_CUBE_MAP_POSITIVE_X + u32::from(face);
        c.tex_image(
            target,
            0,
            gl::RGBA,
            1,
            1,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            1,
            Some(&color),
        );
    }
    let way = c.uniform_location(p, "way").unwrap();
    for (axis, face) in [(0, 0u8), (1, 2), (2, 4)] {
        for (sign, other) in [(1.0, 0), (-1.0, 1)] {
            let mut v = [0.1; 3];
            v[axis] = sign;
            c.uniform_f(way, 3, &v);
            c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
            assert_eq!(pixel(&mut c, 0, 0)[0], (face + other) * 40);
        }
    }
}

#[test]
fn draws_into_a_texture() {
    let mut c = Context::new(4, 4);
    let copy = program(
        &mut c,
        FLAT,
        "precision highp float; uniform sampler2D map; void main() { gl_FragColor = texture2D(map, gl_FragCoord.xy / 4.0); }",
    );
    let fill = program(
        &mut c,
        FLAT,
        "precision highp float; void main() { gl_FragColor = vec4(gl_FragCoord.xy / 4.0, 1, 1); }",
    );
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_2D, t);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST);
    c.tex_image(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        4,
        4,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        4,
        None,
    );
    let fb = c.create_framebuffer();
    c.bind_framebuffer(gl::FRAMEBUFFER, fb);
    assert_ne!(
        c.framebuffer_status(gl::FRAMEBUFFER),
        gl::FRAMEBUFFER_COMPLETE
    );
    c.framebuffer_texture(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, t, 0);
    let depth = c.create_renderbuffer();
    c.bind_renderbuffer(depth);
    c.renderbuffer_storage(gl::DEPTH_COMPONENT16, 4, 4);
    c.framebuffer_renderbuffer(gl::FRAMEBUFFER, gl::DEPTH_ATTACHMENT, depth);
    assert_eq!(
        c.framebuffer_status(gl::FRAMEBUFFER),
        gl::FRAMEBUFFER_COMPLETE
    );
    c.set_enabled(gl::DEPTH_TEST, true);
    attribute(&mut c, fill, "p", 2, &FULL);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    c.bind_framebuffer(gl::FRAMEBUFFER, 0);
    assert_eq!(pixel(&mut c, 2, 1), [0; 4]);
    c.use_program(copy);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    near(pixel(&mut c, 2, 1), [159, 96, 255, 255]);
    assert_eq!(c.error(), gl::NO_ERROR);
    // Reading the texture that is drawn to is harmless.
    c.bind_framebuffer(gl::FRAMEBUFFER, fb);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    c.delete_texture(t);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert_eq!(c.error(), gl::INVALID_FRAMEBUFFER_OPERATION);
}

#[test]
fn picture_undoes_premultiplied_alpha() {
    let mut c = Context::new(1, 1);
    c.clear_color([0.25, 0.5, 0.0, 0.5]);
    c.clear(gl::COLOR_BUFFER_BIT);
    near(c.picture().try_into().unwrap(), [128, 255, 0, 128]);
    let options = Options {
        alpha: false,
        ..Options::default()
    };
    let mut c = Context::with_options(1, 1, options);
    c.clear(gl::COLOR_BUFFER_BIT);
    assert_eq!(c.picture(), [0, 0, 0, 255]);
}

// ------------------------------------------------------------------- GLSL

#[test]
fn computes_expressions() {
    holds(
        "",
        &[
            "1.0 + 2.0 * 3.0 == 7.0",
            "7 / 2 == 3 && 7 - 2 - 1 == 4",
            "vec3(uv.x, 2, 3).zyx == vec3(3, 2, uv.x)",
            "vec4(1, 2, 3, 4).wzyx.xy == vec2(4, 3)",
            "mat2(1, 2, 3, 4) * vec2(1, 1) == vec2(4, 6)",
            "vec2(1, 1) * mat2(1, 2, 3, 4) == vec2(3, 7)",
            "(mat2(2.0) * mat2(1, 2, 3, 4))[1] == vec2(6, 8)",
            "mat3(mat4(5.0))[2][2] == 5.0",
            "int(3.9) == 3 && int(-3.9) == -3 && float(true) == 1.0",
            "bvec2(1, 0) == bvec2(true, false)",
            "abs(sin(uv.x + 1.0) * sin(uv.x + 1.0) + cos(uv.x + 1.0) * cos(uv.x + 1.0) - 1.0) < 1e-5",
            "mod(-1.0, 3.0) == 2.0 && fract(-0.25) == 0.75 && floor(-0.5) == -1.0",
            "abs(atan(uv.x, -uv.x) - 2.35619449) < 1e-5",
            "clamp(uv.x + 4.0, 0.0, 1.0) == 1.0 && mix(1.0, 3.0, 0.5) == 2.0",
            "smoothstep(0.0, 1.0, 0.5) == 0.5 && step(0.5, uv.x) == 0.0",
            "length(vec2(3, 4)) == 5.0 && distance(vec2(1), vec2(1, 3)) == 2.0",
            "cross(vec3(1, 0, 0), vec3(0, 1, 0)) == vec3(0, 0, 1)",
            "abs(length(normalize(vec3(uv, 3))) - 1.0) < 1e-6",
            "reflect(vec2(1, -1), vec2(0, 1)) == vec2(1, 1)",
            "all(lessThan(vec2(1, 2), vec2(2, 3))) && any(not(bvec2(true, false)))",
            "true ^^ false && !(true ^^ true)",
            "pow(2.0, uv.x * 4.0) == 2.0 && exp2(3.0) == 8.0 && log2(8.0) == 3.0",
            "gl_FragCoord.xy == vec2(0.5) && gl_FragCoord.z == 0.5 && gl_FragCoord.w == 1.0",
            "gl_MaxTextureImageUnits >= 8 && __VERSION__ == 100",
        ],
    );
}

#[test]
fn runs_statements() {
    let functions = "
        struct S { vec2 a; float b[3]; };
        #define SQUARE(x) ((x) * (x))
        #define TWICE(x) SQUARE(x) + SQUARE(x)
        const int COUNT = 4;
        float total = 1.0;
        float early(float x) { if (x < 0.5) return 1.0; total += 1.0; return 2.0; }
        float early(int i) { for (int k = 0; k < 9; k++) { if (k == i) return float(k); } return -1.0; }
        void change(inout vec2 v, out float o, in float i) { v.yx = v; o = i * 2.0; i = 9.0; }
        float sum() { float s = 0.0; for (int i = 0; i < COUNT; i++) { if (i == 2) continue; s += float(i); } return s; }
        float fields() { S s; s.a = vec2(1, 2); for (int i = 0; i < 3; i++) s.b[i] = float(i) + s.a.y; S t = s; s.b[1] = 0.0; return t.b[1] + t.b[2]; }
        float nested() { float n = 0.0; for (int i = 0; i < 5; i++) { for (int j = 0; j < 5; j++) { if (j > i) break; n++; } if (i == 3) break; } return n; }
        float loops() { float n = 0.0; int i = 0; while (true) { if (i++ >= 6) break; n += 1.0; } do { n += 10.0; } while (n < 30.0); return n; }
        float changed() { vec2 v = vec2(1, 2); float o; float i = 4.0; change(v, o, i); return v.x * 100.0 + v.y * 10.0 + o + i; }
        float order() { float x = 1.0; float y = x + (x = 5.0) + x++; return y * 10.0 + x; }
        float array(int i) { float a[4]; a[0] = 1.0; a[1] = 2.0; a[2] = 4.0; a[3] = 8.0; return a[i]; }
        float self() { vec3 v = vec3(1, 2, 3); v = v.zxy; v.xy = v.yx; v.x += 0.5; vec3 w = v; v *= 2.0; return w.x * 100.0 + w.y * 10.0 + v.z; }";
    holds(
        functions,
        &[
            "early(0.2) == 1.0 && total == 1.0 && early(uv.x + 1.0) == 2.0 && total == 2.0",
            "early(int(uv.x) + 3) == 3.0 && early(20) == -1.0",
            "TWICE(uv.x + 1.0) == 3.125",
            "sum() == 4.0",
            "fields() == 7.0",
            "nested() == 10.0",
            "loops() == 36.0",
            "changed() == 222.0",
            "order() == 116.0",
            "array(int(uv.x * 4.0) + 1) == 4.0",
            "array(int(uv.x) + 77) == 0.0 && array(int(uv.x) - 1) == 0.0",
            "self() == 184.0",
            "false || early(1.0) == 2.0 && total == 2.0",
            "(uv.x > 9.0 && early(1.0) > 0.0) == false && total == 1.0",
            "(uv.x > 9.0 ? early(1.0) : 7.0) == 7.0 && total == 1.0",
        ],
    );
}

#[test]
fn branches_differ_between_pixels() {
    let mut c = paint(
        8,
        "precision highp float; varying vec2 uv;
         float f(float x) { if (x > 6.0) return 0.0; float n = 0.0;
           for (int i = 0; i < 8; i++) { if (float(i) >= x) break; if (mod(float(i), 2.0) == 1.0) continue; n += 1.0; } return n; }
         void main() { float x = floor(uv.x * 8.0); if (x == 3.0) discard;
           float c; if (x < 2.0) c = 100.0; else if (x < 4.0) c = 50.0; else c = f(x);
           gl_FragColor = vec4(c, x, 0, 255) / 255.0; }",
    );
    let got: Vec<u8> = (0..8).map(|x| pixel(&mut c, x, 5)[0]).collect();
    assert_eq!(got, [100, 100, 50, 0, 2, 3, 3, 0]);
    assert_eq!(pixel(&mut c, 3, 0), [0; 4]);
    assert_eq!(pixel(&mut c, 4, 0), [2, 4, 0, 255]);
}

#[test]
fn early_return_in_main_keeps_other_pixels() {
    let mut c = paint(
        4,
        "precision highp float; varying vec2 uv;
         void main() { gl_FragColor = vec4(1); if (uv.x < 0.5) return; gl_FragColor = vec4(0, 1, 0, 1); }",
    );
    assert_eq!(pixel(&mut c, 0, 0), [255; 4]);
    assert_eq!(pixel(&mut c, 3, 0), [0, 255, 0, 255]);
}

#[test]
fn takes_derivatives() {
    let mut c = paint(
        8,
        "#extension GL_OES_standard_derivatives : enable
         precision highp float; varying vec2 uv;
         void main() { float x = uv.x * 0.8 + uv.y * 1.6; gl_FragColor = vec4(dFdx(x), dFdy(x), fwidth(x), 1); }",
    );
    near(pixel(&mut c, 3, 5), [26, 51, 77, 255]);
}

#[test]
fn understands_the_newer_language() {
    let functions = "
        layout(std140) struct T { float x; };
        int pick(int i) { int r = 0; switch (i) { case 1: r = 10; break; case 2: r = 20; case 3: r += 1; break; default: r = 99; } return r; }
        const vec2 LIST[3] = vec2[3](vec2(1, 2), vec2(3, 4), vec2(5, 6));
        float item(int i) { float a[] = float[](1.0, 2.0, 3.0); return a[i] + LIST[i].y; }";
    let functions = functions.replace("layout(std140) struct T { float x; };", "");
    holds3(
        &functions,
        &[
            "pick(1 + int(uv.x)) == 10 && pick(2) == 21 && pick(3) == 1 && pick(4) == 99",
            "item(int(uv.x) + 2) == 9.0 && LIST.length() == 3",
            "(7u >> 1u) == 3u && (5 & 3) == 1 && (5 ^ 1) == 4 && ~0 == -1 && 7 % 4 == 3",
            "transpose(mat2(1, 2, 3, 4)) == mat2(1, 3, 2, 4)",
            "determinant(mat3(2.0)) == 8.0 && inverse(mat2(2, 0, 0, 4)) == mat2(0.5, 0, 0, 0.25)",
            "distance((inverse(mat4(1,2,0,1, 0,1,3,0, 2,0,1,1, 1,0,0,2)) * mat4(1,2,0,1, 0,1,3,0, 2,0,1,1, 1,0,0,2))[2], vec4(0,0,1,0)) < 1e-5",
            "floatBitsToInt(1.0) == 0x3F800000 && uint(-1) == 4294967295u",
            "round(2.6) == 3.0 && trunc(-2.6) == -2.0 && isnan(sqrt(-1.0 - uv.x))",
            "mix(vec2(1, 2), vec2(3, 4), bvec2(true, false)) == vec2(3, 2)",
        ],
    );
    let options = Options {
        webgl2: true,
        ..Options::default()
    };
    let mut c = Context::with_options(2, 2, options);
    let p = program(
        &mut c,
        "#version 300 es\nlayout(location = 4) in vec2 p; flat out int id; void main() { gl_Position = vec4(p, 0, 1); id = gl_VertexID + 40; }",
        "#version 300 es\nprecision highp float; flat in int id; layout(location = 0) out vec4 color; void main() { color = vec4(float(id) / 255.0); }",
    );
    assert_eq!(c.attrib_location(p, "p"), 4);
    attribute(&mut c, p, "p", 2, &FULL);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    // The last vertex of a triangle gives a flat value.
    near(pixel(&mut c, 0, 0), [42; 4]);
    near(pixel(&mut c, 1, 1), [45; 4]);
}

/// The kind of prologue that 3D libraries put in front of every shader.
#[test]
fn accepts_library_style_shaders() {
    let head = "#version 300 es
        #extension GL_OES_standard_derivatives : enable
        precision mediump sampler2DArray;
        #define varying in
        layout(location = 0) out highp vec4 pc_color;
        #define gl_FragColor pc_color
        #define texture2D texture
        precision highp float;
        precision highp int;
        #define USE_MAP
        #define NUM_LIGHTS 2
        #define saturate( a ) clamp( a, 0.0, 1.0 )
        #define whiteComplement( a ) ( 1.0 - saturate( a ) )";
    let body = "
        const mat3 LUMA = mat3( vec3( 0.2, 0.1, 0.0 ), vec3( 0.7 ), vec3( 0.1 ) );
        struct Hit { vec3 direction; vec3 color; bool visible; };
        struct Spot { vec3 position; vec3 color; float reach; };
        uniform Spot spots[ NUM_LIGHTS ];
        uniform vec3 diffuse;
        #ifdef USE_MAP
            varying vec2 uv;
            uniform sampler2D map;
        #endif
        highp float rand( const in vec2 at ) {
            const highp float a = 12.9898, b = 78.233, c = 43758.5453;
            highp float dt = dot( at.xy, vec2( a, b ) ), sn = mod( dt, 3.14159 );
            return fract( sin( sn ) * c );
        }
        vec4 toScreen( in vec4 value ) {
            return vec4( mix( pow( value.rgb, vec3( 0.41666 ) ) * 1.055 - vec3( 0.055 ), value.rgb * 12.92, vec3( lessThanEqual( value.rgb, vec3( 0.0031308 ) ) ) ), value.a );
        }
        void hitBy( const in Spot spot, const in vec3 at, out Hit hit ) {
            vec3 way = spot.position - at;
            hit.direction = normalize( way );
            hit.color = spot.color * whiteComplement( length( way ) / spot.reach );
            hit.visible = ( hit.color != vec3( 0.0 ) );
        }
        void main() {
            vec4 color = vec4( diffuse, 1.0 );
            #if defined( USE_MAP ) && NUM_LIGHTS > 0
                color *= texture2D( map, uv );
                Hit hit; Spot spot;
                spot = spots[ 0 ]; hitBy( spot, vec3( uv, 0.0 ), hit ); color.rgb += hit.color;
                spot = spots[ 1 ]; hitBy( spot, vec3( uv, 0.0 ), hit ); color.rgb += hit.visible ? hit.color : vec3( 0.0 );
            #endif
            color.rgb += rand( uv ) * 0.0 * ( LUMA * color.rgb );
            gl_FragColor = toScreen( color );
        }";
    let mut c = paint(4, &format!("{head}{body}"));
    // Black everywhere: no light is set.
    near(pixel(&mut c, 1, 1), [0, 0, 0, 255]);
}

#[test]
fn compile_errors_name_the_line() {
    let cases = [
        (
            "void main() {\n  float x = 1;\n}",
            "ERROR: 0:2: ",
            "cannot convert",
        ),
        (
            "void main() {\n\n  y = 1.0;\n}",
            "ERROR: 0:3: ",
            "'y' : undeclared",
        ),
        (
            "void main() { gl_FragColor = vec4(1)\n}",
            "ERROR: 0:2: ",
            "syntax error",
        ),
        (
            "float f() { return g(); }\nfloat g() { return f(); }\nvoid main() { f(); }",
            "ERROR: 0:",
            "recursive",
        ),
        (
            "void main() { float a = 1.0 + 1; }",
            "ERROR: 0:1: ",
            "wrong operand types",
        ),
        (
            "void main() { vec2 v = vec2(1); v.z = 1.0; }",
            "ERROR: 0:1: ",
            "out of range",
        ),
        (
            "uniform float u;\nvoid main() { u = 1.0; }",
            "ERROR: 0:2: ",
            "l-value",
        ),
        ("/* a\n b */ #if 1\nvoid main() {}", "ERROR: 0:", ""),
        ("float x;\n", "ERROR: 0:0: ", "main"),
        (
            "void unused() { nothing(1.0); }\nvoid main() {}",
            "ERROR: 0:1: ",
            "nothing",
        ),
        (
            "uniform sampler3D t; void main() {}",
            "ERROR: 0:1: ",
            "not supported",
        ),
    ];
    for (source, start, part) in cases {
        let log = fragment_log(source);
        assert!(log.starts_with(start) && log.contains(part), "{log}");
    }
}

#[test]
fn link_errors_are_reported() {
    let mut c = Context::new(1, 1);
    let v = shader(
        &mut c,
        gl::VERTEX_SHADER,
        "varying vec2 a; void main() { gl_Position = vec4(0); }",
    );
    let f = shader(
        &mut c,
        gl::FRAGMENT_SHADER,
        "precision highp float; varying vec3 a; void main() { gl_FragColor = vec4(a, 1); }",
    );
    let p = c.create_program();
    c.attach_shader(p, v);
    c.link_program(p);
    assert!(!c.program_ok(p));
    c.attach_shader(p, f);
    c.link_program(p);
    assert!(!c.program_ok(p) && c.program_log(p).contains("'a'"));
    c.use_program(p);
    assert_eq!(c.error(), gl::INVALID_OPERATION);
    c.draw_arrays(gl::TRIANGLES, 0, 3, 1, &never);
    assert_eq!(c.error(), gl::INVALID_OPERATION);
}

// ---------------------------------------------------------- hostile input

#[test]
fn deep_nesting_is_refused() {
    let n = 50_000;
    let wrap = |body: String| format!("void main() {{ {body} }}");
    for body in [
        format!("float x = {}1.0{};", "(".repeat(n), ")".repeat(n)),
        format!("float x = {}1.0;", "-".repeat(n)),
        format!("float x = 1.0{};", " + 1.0".repeat(n)),
        format!("{}{}", "{".repeat(n), "}".repeat(n)),
        format!("{} ;", "if (true) ".repeat(n)),
        format!("float x = {}1.0{};", "sin(".repeat(n), ")".repeat(n)),
        format!("float x = {} 1.0;", "true ? 1.0 : ".repeat(n)),
        format!("float x; x{} 1.0;", " = x".repeat(n)),
        "for (;;) ".repeat(n) + ";",
        format!("vec4 x; x{};", ".xyzw".repeat(n)),
    ] {
        assert!(fragment_log(&wrap(body)).starts_with("ERROR"));
    }
    // Deep, but within the limits, on a thread with a small stack.
    std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(|| {
            let deep = format!("float x = {}1.0{};", "(".repeat(100), ")".repeat(100));
            let calls: String = (1..200)
                .map(|i| format!("float f{i}(float x) {{ return f{}(x + 1.0) * 2.0; }}\n", i - 1))
                .collect();
            let source = format!(
                "float f0(float x) {{ return x; }}\n{calls} void main() {{ {deep} gl_FragColor = vec4(f199(x)); }}"
            );
            let mut c = Context::new(1, 1);
            let s = c.create_shader(gl::FRAGMENT_SHADER);
            c.shader_source(s, &source);
            c.compile_shader(s);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn explosive_shaders_are_refused_quickly() {
    let started = Instant::now();
    // Every function calls the one before twice.
    let mut source = String::from("float f0(float x) { return x * x; }\n");
    for i in 1..60 {
        source += &format!(
            "float f{i}(float x) {{ return f{0}(x) + f{0}(x + 1.0); }}\n",
            i - 1
        );
    }
    source += "void main() { gl_FragColor = vec4(f59(1.5 * gl_FragCoord.x)); }";
    assert!(fragment_log(&source).contains("too complex"));
    for source in [
        "void main() { float a[1000000]; }".to_owned(),
        "void main() { float a[-1]; }".to_owned(),
        "struct A { float x[9000]; }; struct B { A a; A b; }; void main() { B b; }".to_owned(),
        "uniform mat4 m[2000]; void main() { }".to_owned(),
        format!("float {}; void main() {{}}", "a".repeat(5000)),
        "/".repeat(1 << 21),
        "#if ".repeat(5000),
        "\u{0} \u{fffd} ' \"".to_owned(),
        "#define A(x) x\nvoid main() { A(".to_owned(),
    ] {
        assert!(fragment_log(&source).starts_with("ERROR"));
    }
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn endless_shaders_are_stopped() {
    for (vertex, fragment) in [
        (FLAT, "void main() { for (;;) {} }"),
        (
            FLAT,
            "void main() { float x = 0.0; while (x < 1.0) { x *= 0.5; } gl_FragColor = vec4(x); }",
        ),
        (
            "attribute vec4 p; void main() { do { gl_Position = p; } while (true); }",
            "void main() {}",
        ),
    ] {
        let mut c = Context::new(512, 512);
        let p = program(&mut c, vertex, fragment);
        attribute(&mut c, p, "p", 2, &FULL);
        let started = Instant::now();
        let asked = Cell::new(0);
        c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &|| {
            asked.set(asked.get() + 1);
            asked.get() > 3
        });
        // Asked often enough to stop soon, even on a busy computer.
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(asked.get() > 3 && c.is_lost());
        assert_eq!(c.error(), gl::CONTEXT_LOST_WEBGL);
        // The canvas is still there.
        assert_eq!(c.picture().len(), 512 * 512 * 4);
        c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    }
    // The same without anybody asking to stop.
    let mut c = Context::new(4, 4);
    c.set_work_limit(5_000_000);
    let p = program(&mut c, FLAT, "void main() { for (;;) {} }");
    attribute(&mut c, p, "p", 2, &FULL);
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    assert!(c.is_lost());
}

#[test]
fn huge_draw_calls_are_stopped() {
    let mut c = Context::new(4, 4);
    let p = program(&mut c, FLAT, "void main() { gl_FragColor = vec4(1); }");
    attribute(&mut c, p, "p", 2, &FULL);
    let started = Instant::now();
    c.draw_arrays(gl::TRIANGLES, 0, i32::MAX, i32::MAX, &|| {
        started.elapsed() > Duration::from_millis(50)
    });
    assert!(started.elapsed() < Duration::from_secs(2) && c.is_lost());
}

#[test]
fn sizes_and_memory_are_limited() {
    let mut c = Context::new(u32::MAX, 0);
    assert_eq!(c.size(), (MAX_SIZE, 1));
    c.resize(8, 8);
    let b = c.create_buffer();
    c.bind_buffer(gl::ARRAY_BUFFER, b);
    c.buffer_size(gl::ARRAY_BUFFER, usize::MAX);
    assert_eq!(c.error(), gl::OUT_OF_MEMORY);
    c.buffer_size(gl::ARRAY_BUFFER, MAX_MEMORY - 1000);
    assert_eq!(c.error(), gl::NO_ERROR);
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_2D, t);
    let image = |c: &mut Context, size: i32| {
        c.tex_image(
            gl::TEXTURE_2D,
            0,
            gl::RGBA,
            size,
            size,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            4,
            None,
        );
    };
    image(&mut c, 64);
    assert_eq!(c.error(), gl::OUT_OF_MEMORY);
    c.delete_buffer(b);
    image(&mut c, 64);
    assert_eq!(c.error(), gl::NO_ERROR);
    image(&mut c, 5000);
    assert_eq!(c.error(), gl::INVALID_VALUE);
    c.read_pixels(0, 0, i32::MAX, i32::MAX, gl::UNSIGNED_BYTE);
    assert_eq!(c.error(), gl::INVALID_VALUE);
    let far = c.read_pixels(i32::MAX, i32::MIN, 2, 2, gl::UNSIGNED_BYTE);
    assert_eq!(far.unwrap(), [0; 16]);
    let short = [0u8; 7];
    c.tex_image(
        gl::TEXTURE_2D,
        0,
        gl::RGBA,
        2,
        2,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        4,
        Some(&short),
    );
    assert_eq!(c.error(), gl::INVALID_OPERATION);
}

#[test]
fn odd_numbers_draw_without_trouble() {
    let mut c = Context::new(32, 32);
    let p = program(
        &mut c,
        "attribute vec4 p; varying vec4 v; void main() { gl_Position = p; gl_PointSize = p.x * 1e9; v = p; }",
        "precision highp float; varying vec4 v; void main() { gl_FragColor = v; }",
    );
    let odd = [
        0.0,
        1.0,
        -1.0,
        1e-30,
        1e30,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        -1e-7,
        0.5,
        3.0,
        f32::NEG_INFINITY,
    ];
    let mut seed = 7u32;
    let values: Vec<f32> = (0..4 * 3000)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            odd[(seed >> 16) as usize % odd.len()]
        })
        .collect();
    attribute(&mut c, p, "p", 4, &values);
    c.set_enabled(gl::DEPTH_TEST, true);
    c.set_enabled(gl::POLYGON_OFFSET_FILL, true);
    c.polygon_offset(1e30, -1e30);
    c.viewport(i32::MIN, i32::MAX, i32::MAX, i32::MAX);
    for _ in 0..2 {
        for mode in 0..=6 {
            c.draw_arrays(mode, 0, 3000, 1, &never);
        }
        c.viewport(0, 0, 32, 32);
    }
    c.scissor(i32::MAX, i32::MIN, i32::MAX, 5);
    c.set_enabled(gl::SCISSOR_TEST, true);
    c.clear(gl::COLOR_BUFFER_BIT);
    c.draw_arrays(gl::TRIANGLES, 0, 3000, 1, &never);
    assert_eq!(c.error(), gl::NO_ERROR);
}

#[test]
fn threads_do_not_change_the_picture() {
    let draw = |threads| {
        let mut c = Context::new(301, 283);
        c.set_threads(threads);
        let p = program(
            &mut c,
            "attribute vec4 p; varying vec3 v; void main() { gl_Position = p; v = p.yzx; }",
            "precision highp float; varying vec3 v; void main() { gl_FragColor = vec4(fract(sin(v * 9.0) * 7.0), 0.5); }",
        );
        let mut seed = 1u32;
        let values: Vec<f32> = (0..4 * 900)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let v = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
                if i % 4 == 3 { v.abs() + 0.3 } else { v }
            })
            .collect();
        attribute(&mut c, p, "p", 4, &values);
        c.set_enabled(gl::DEPTH_TEST, true);
        c.set_enabled(gl::BLEND, true);
        c.blend_func([gl::SRC_ALPHA; 2], [gl::ONE_MINUS_SRC_ALPHA; 2]);
        c.draw_arrays(gl::TRIANGLES, 0, 900, 1, &never);
        c.picture()
    };
    assert!(draw(1) == draw(8));
}

/// A globe of dots: for each pixel the point of the sphere is found, turned
/// into latitude and longitude, and looked up in a map of the land.
const GLOBE: &str = "precision highp float;
    uniform vec2 size; uniform float turn; uniform sampler2D land;
    const float PI = 3.14159265; const float ROWS = 60.0;
    float dots(vec3 p) {
        float best = 0.0;
        float lat = asin(clamp(p.y, -1.0, 1.0));
        for (float k = -1.0; k <= 1.0; k += 1.0) {
            float row = floor((lat / PI + 0.5) * ROWS) + k;
            float at = ((row + 0.5) / ROWS - 0.5) * PI;
            float around = max(floor(cos(at) * ROWS * 2.0), 1.0);
            float lon = atan(p.x, p.z) + turn;
            float col = floor(mod(lon / (2.0 * PI), 1.0) * around) + 0.5;
            float back = col / around * 2.0 * PI - turn;
            vec3 dot_at = vec3(sin(back) * cos(at), sin(at), cos(back) * cos(at));
            float on = texture2D(land, vec2(col / around, at / PI + 0.5)).r;
            float d = length(dot_at - p);
            best = max(best, on * (1.0 - smoothstep(0.012, 0.02, d)));
        }
        return best;
    }
    void main() {
        vec2 uv = (gl_FragCoord.xy * 2.0 - size) / min(size.x, size.y) * 1.2;
        float r2 = dot(uv, uv);
        if (r2 > 1.0) { gl_FragColor = vec4(0.0, 0.0, 0.0, 0.0); return; }
        vec3 p = vec3(uv, sqrt(1.0 - r2));
        float light = 0.3 + 0.7 * max(dot(p, normalize(vec3(-0.5, 0.6, 0.8))), 0.0);
        gl_FragColor = vec4(mix(vec3(0.1, 0.12, 0.2), vec3(0.9), dots(p)) * light, 1.0);
    }";

fn globe(size: u32) -> (Context, Duration) {
    let mut c = Context::new(size, size);
    let p = program(&mut c, FLAT, GLOBE);
    attribute(&mut c, p, "p", 2, &FULL);
    let t = c.create_texture();
    c.bind_texture(gl::TEXTURE_2D, t);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR);
    c.tex_parameter(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST);
    // Land in the northern half only.
    let land: Vec<u8> = (0..64 * 32)
        .map(|i| if i / 64 >= 16 { 255 } else { 0 })
        .collect();
    c.tex_image(
        gl::TEXTURE_2D,
        0,
        gl::LUMINANCE,
        64,
        32,
        gl::LUMINANCE,
        gl::UNSIGNED_BYTE,
        1,
        Some(&land),
    );
    let at = c.uniform_location(p, "size").unwrap();
    c.uniform_f(at, 2, &[size as f32; 2]);
    let at = c.uniform_location(p, "turn").unwrap();
    c.uniform_f(at, 1, &[0.7]);
    let started = Instant::now();
    c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
    let took = started.elapsed();
    assert_eq!(c.error(), gl::NO_ERROR);
    (c, took)
}

#[test]
fn draws_a_dotted_globe() {
    let (mut c, _) = globe(400);
    assert_eq!(pixel(&mut c, 2, 2), [0; 4]);
    let all = c.read_pixels(0, 0, 400, 400, gl::UNSIGNED_BYTE).unwrap();
    let bright = |rows: std::ops::Range<usize>| {
        let part = &all[rows.start * 1600..rows.end * 1600];
        part.chunks(4).filter(|p| p[0] > 70).count()
    };
    let (south, north) = (bright(40..190), bright(210..360));
    assert_eq!(south, 0);
    // Dots, neither nothing nor a solid area.
    assert!((4_000..30_000).contains(&north), "{north}");
}

/// Shaders with words left out, repeated or exchanged. Most don't compile;
/// none may break the compiler or the machine.
#[test]
fn scrambled_shaders_do_no_harm() {
    const MORE: &str = "#version 300 es
        precision highp float; struct S { mat3 m; vec2 v[4]; int n; }; uniform S s[2]; uniform sampler2D t; uniform samplerCube q;
        in vec2 uv; out vec4 o; const int K[3] = int[3](1, 2, 3);
        #define F(a, b) ((a) * (b) + a)
        #define G(x) F(x, F(x, 2.0))
        float g(inout vec3 a, out float b, int i) { b = a[i]; a[i] += 1.0; if (b > 2.0) { return b; } for (int k = 0; k < i; ++k) { a.zx *= 0.5; if (k == 7) continue; } return float(K[i % 3]); }
        void main() { S l = s[int(uv.x) & 1]; vec3 a = vec3(uv, 1.0) * l.m; float b; int i = int(uv.y * 4.0);
          l.v[i] = a.xy; l.v[1].y = G(b); mat4 m = mat4(1.0); m[i][1] = 3.0; m = m * inverse(m);
          do { b += g(a, b, i--); if (b < 0.0) discard; } while (i > 0 && b < 1e3);
          switch (i) { case 0: b = 1.0; case 1: b++; break; default: b = -b; }
          o = i < 0 ? texture(t, a.xy) : textureLod(q, a, 1.0) + vec4(l.v[i & 3], dFdx(a.y), b); o.xy = o.yx; }";
    let mut seed = 99u32;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    let mut worked = [0; 2];
    for round in 0..3000 {
        let source = if round % 2 == 0 { GLOBE } else { MORE };
        // Words and signs, with line breaks kept for the preprocessor.
        let mut words: Vec<String> = Vec::new();
        for c in source.chars() {
            match words.last_mut() {
                Some(w) if c.is_alphanumeric() && w.ends_with(|l: char| l.is_alphanumeric()) => {
                    w.push(c);
                }
                _ => words.push(c.to_string()),
            }
        }
        for _ in 0..=random(3) {
            let (a, b) = (60 + random(words.len() - 60), 60 + random(words.len() - 60));
            match random(4) {
                0 => {
                    words.remove(a);
                }
                1 => words.swap(a, b),
                2 => words[a] = words[b].clone(),
                _ => {
                    let word = words[b].clone();
                    words.insert(a, word);
                }
            }
        }
        let options = Options {
            webgl2: true,
            ..Options::default()
        };
        let mut c = Context::with_options(8, 8, options);
        c.set_work_limit(2_000_000);
        let f = c.create_shader(gl::FRAGMENT_SHADER);
        c.shader_source(f, &words.concat());
        c.compile_shader(f);
        assert!(
            !c.shader_log(f).contains("could not run"),
            "{}",
            words.concat()
        );
        if !c.shader_ok(f) {
            continue;
        }
        let vertex = if round % 2 == 0 {
            FLAT
        } else {
            "#version 300 es\nin vec4 p; out vec2 uv; void main() { gl_Position = p; uv = p.xy * 2.0; }"
        };
        let v = shader(&mut c, gl::VERTEX_SHADER, vertex);
        let p = c.create_program();
        c.attach_shader(p, v);
        c.attach_shader(p, f);
        c.link_program(p);
        if c.program_ok(p) {
            c.use_program(p);
            attribute(&mut c, p, "p", 2, &FULL);
            c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
            worked[round % 2] += 1;
        }
    }
    assert!(worked.iter().all(|n| *n > 100), "{worked:?}");
}

/// Prints how long typical work takes; run with `--ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn speed() {
    let times = |name: &str, run: &mut dyn FnMut() -> Duration| {
        let best = (0..5).map(|_| run()).min().unwrap();
        eprintln!("{name}: {best:?}");
    };
    let mut body = String::from(
        "precision highp float; varying vec2 uv; uniform float t; void main() { vec4 a = vec4(uv, t, 1.0); vec4 b = a.wzyx;\n",
    );
    for _ in 0..50 {
        body += "a = a * b + 0.25; b = b * 0.5 + a.yzwx;\n";
    }
    body += "gl_FragColor = fract(a + b); }";
    for threads in [1, 8] {
        times(
            &format!("1000x1000, 200 vec4 operations, {threads} threads"),
            &mut || {
                let mut c = Context::new(1000, 1000);
                c.set_threads(threads);
                let vertex = "attribute vec2 p; varying vec2 uv; void main() { gl_Position = vec4(p, 0, 1); uv = p; }";
                let p = program(&mut c, vertex, &body);
                attribute(&mut c, p, "p", 2, &FULL);
                let started = Instant::now();
                c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
                started.elapsed()
            },
        );
    }
    times("globe 1000x1000", &mut || globe(1000).1);
    times("compiling the globe", &mut || {
        let mut c = Context::new(1, 1);
        let started = Instant::now();
        shader(&mut c, gl::FRAGMENT_SHADER, GLOBE);
        started.elapsed()
    });
    times("1000 draw calls of 16x16 pixels", &mut || {
        let mut c = Context::new(16, 16);
        let p = program(&mut c, FLAT, "void main() { gl_FragColor = vec4(1); }");
        attribute(&mut c, p, "p", 2, &FULL);
        let started = Instant::now();
        for _ in 0..1000 {
            c.draw_arrays(gl::TRIANGLES, 0, 6, 1, &never);
        }
        started.elapsed()
    });
    times("100000 small triangles", &mut || {
        let mut c = Context::new(1000, 1000);
        let p = program(&mut c, FLAT, "void main() { gl_FragColor = vec4(1); }");
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 8_388_608.0 - 1.0
        };
        let values: Vec<f32> = (0..100_000)
            .flat_map(|_| {
                let (x, y) = (next(), next());
                [x, y, x + 0.01, y, x, y + 0.01]
            })
            .collect();
        attribute(&mut c, p, "p", 2, &values);
        c.set_enabled(gl::DEPTH_TEST, true);
        let started = Instant::now();
        c.draw_arrays(gl::TRIANGLES, 0, 300_000, 1, &never);
        started.elapsed()
    });
}
