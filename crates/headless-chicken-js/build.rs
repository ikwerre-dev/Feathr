//! Compiles the JavaScript of the browser's globals to QuickJS bytecode.
//!
//! Parsing it takes longer than running it, so that happens here, once, and
//! not at the start of every program. See `src/prelude_cache.rs`.

use std::error::Error;
use std::path::Path;
use std::{env, fs};

use rquickjs::module::{WriteOptions, WriteOptionsEndianness};
use rquickjs::{CatchResultExt, Context, Module, Runtime};

const CHUNKS: [&str; 15] = [
    "prelude",
    "automation",
    "webapis",
    "intl",
    "net",
    "view",
    "elements",
    "data",
    "database",
    "canvas",
    "webgl",
    "realm",
    "wasm",
    "inspector",
    "xpath",
];

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR")?;
    let big = env::var("CARGO_CFG_TARGET_ENDIAN")? == "big";
    let runtime = Runtime::new()?;
    // Scripts nest deeper here than the default allows without optimizations.
    runtime.set_max_stack_size(0);
    let context = Context::full(&runtime)?;
    for name in CHUNKS {
        let file = format!("src/{name}.js");
        println!("cargo::rerun-if-changed={file}");
        let source = fs::read_to_string(&file)?;
        let bytes = context.with(|ctx| {
            Module::declare(ctx.clone(), format!("headless-chicken:{name}"), source)
                .and_then(|module| {
                    // Source text and line tables would only make pages
                    // slower to start.
                    module.write(WriteOptions {
                        endianness: if big {
                            WriteOptionsEndianness::Big
                        } else {
                            WriteOptionsEndianness::Little
                        },
                        strip_source: true,
                        strip_debug: true,
                        ..WriteOptions::default()
                    })
                })
                .catch(&ctx)
                .map_err(|problem| format!("{file}: {problem}"))
        })?;
        fs::write(Path::new(&out).join(format!("{name}.bin")), bytes)?;
    }
    Ok(())
}
