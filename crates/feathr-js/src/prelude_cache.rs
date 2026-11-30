//! Loads the DOM prelude from bytecode compiled once per process.
//!
//! Parsing the ~50 KB prelude costs about 2 ms, which would otherwise be paid
//! by every page that runs JavaScript. The prelude is compiled to QuickJS
//! bytecode the first time it is needed and every later page loads the
//! bytecode instead.
//!
//! This is the one place in Feathr that uses `unsafe`, so the rule is kept
//! narrow: only bytecode produced by this same process, from the prelude
//! embedded in this binary, is ever loaded. Bytecode from anywhere else
//! (files, network, pages) must never reach `Module::load`.

use std::sync::OnceLock;

use rquickjs::module::WriteOptions;
use rquickjs::{CatchResultExt, Context, Ctx, Module, Runtime};

use crate::PRELUDE;

const MODULE_NAME: &str = "feathr:prelude";

static BYTECODE: OnceLock<Option<Vec<u8>>> = OnceLock::new();

fn compile() -> Option<Vec<u8>> {
    let runtime = Runtime::new().ok()?;
    let context = Context::full(&runtime).ok()?;
    // Source text and line tables are not needed at runtime: stripping them
    // makes the bytecode much smaller and faster to load for every page.
    let options = WriteOptions {
        strip_source: true,
        strip_debug: true,
        ..WriteOptions::default()
    };
    context.with(|ctx| {
        Module::declare(ctx, MODULE_NAME, PRELUDE)
            .ok()?
            .write(options)
            .ok()
    })
}

/// Evaluates the prelude in `ctx`, from cached bytecode when available.
pub(crate) fn evaluate(ctx: &Ctx<'_>) -> Result<(), String> {
    let module = match BYTECODE.get_or_init(compile) {
        #[allow(unsafe_code)]
        // SAFETY: the bytes were produced by `Module::write` in this process
        // from the trusted, embedded prelude with the same QuickJS build, so
        // they are well-formed bytecode for this engine.
        Some(bytes) => unsafe { Module::load(ctx.clone(), bytes) },
        None => Module::declare(ctx.clone(), MODULE_NAME, PRELUDE),
    };
    let (_, promise) = module
        .and_then(Module::eval)
        .catch(ctx)
        .map_err(|e| format!("prelude failed: {e}"))?;
    promise
        .finish::<()>()
        .catch(ctx)
        .map_err(|e| format!("prelude failed: {e}"))
}

#[cfg(test)]
mod probe {
    #![allow(clippy::unwrap_used, clippy::print_stderr)]
    use super::*;

    #[test]
    #[ignore = "timing probe, run manually"]
    fn probe_load_vs_eval() {
        let bytes = BYTECODE.get_or_init(compile).clone().unwrap();
        let (mut load, mut eval) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let rt = Runtime::new().unwrap();
            let ctx = Context::full(&rt).unwrap();
            ctx.with(|ctx| {
                // The prelude needs the natives; give it a stub object so
                // evaluation runs (and fails) the same way each time.
                ctx.globals()
                    .set("__feathr", rquickjs::Object::new(ctx.clone()).unwrap())
                    .unwrap();
                let t = std::time::Instant::now();
                #[allow(unsafe_code)]
                // SAFETY: same-process bytecode from `compile`.
                let m = unsafe { Module::load(ctx.clone(), &bytes) }.unwrap();
                load.push(t.elapsed().as_micros());
                let t = std::time::Instant::now();
                let _ = m.eval().map(|(_, p)| p.finish::<()>());
                eval.push(t.elapsed().as_micros());
            });
        }
        load.sort_unstable();
        eval.sort_unstable();
        eprintln!(
            "bytecode {} KB | load {}us eval(to first native call) {}us",
            bytes.len() / 1024,
            load[25],
            eval[25]
        );
    }
}
