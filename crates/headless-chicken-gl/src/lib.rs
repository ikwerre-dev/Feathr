//! A small WebGL implementation that runs on the CPU.
//!
//! [`Context`] offers the calls of WebGL 1, and the parts of WebGL 2 that
//! need little more, as methods with numbers for objects and settings.
//! Shaders are compiled to a compact list of operations that work on
//! sixteen vertices or pixels at a time, and large draw calls use several
//! threads.
//!
//! Everything a page can pass in is treated as hostile: sizes, memory and
//! the complexity of shaders are limited, reads outside a buffer give 0, and
//! a draw call that takes too long can be stopped (see
//! [`Context::draw_arrays`]). Nothing here panics or prints.

#![forbid(unsafe_code)]

mod compile;
pub mod consts;
mod context;
mod draw;
mod math;
mod objects;
mod parse;
mod program;
mod raster;
mod texture;
mod token;
mod vm;

#[cfg(test)]
mod tests;

pub use context::{ActiveInfo, Context, MAX_MEMORY, MAX_SIZE, Options, UniformValue};
