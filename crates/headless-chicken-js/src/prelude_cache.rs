//! Loads the DOM prelude, and its lazily loaded parts, from bytecode
//! compiled once per process.
//!
//! Parsing the ~50 KB prelude costs about 2 ms, which would otherwise be paid
//! by every page that runs JavaScript. Each chunk is compiled to QuickJS
//! bytecode the first time it is needed and every later page loads the
//! bytecode instead. Loading still costs time in proportion to the
//! bytecode's size, so code most pages never run (automation, rarely used
//! Web APIs) lives in separate chunks that are loaded on first use.
//!
//! This is the one place in Headless Chicken that uses `unsafe`, so the rule is kept
//! narrow: only bytecode produced by this same process, from sources
//! embedded in this binary, is ever loaded. Bytecode from anywhere else
//! (files, network, pages) must never reach `Module::load`.

use std::sync::OnceLock;

use rquickjs::module::WriteOptions;
use rquickjs::{CatchResultExt, Context, Ctx, Module, Runtime};

use crate::PRELUDE;

/// A piece of the prelude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chunk {
    /// The DOM and browser globals, run before every page.
    Prelude,
    /// Clicking, typing and form submission (`automation.js`).
    Automation,
    /// AbortController, FormData, TextEncoder, TextDecoder (`webapis.js`).
    WebApis,
    /// `Intl` and the `toLocale…` methods (`intl.js`).
    Intl,
    /// `fetch`, `XMLHttpRequest`, WebSockets (`net.js`).
    Net,
    /// Computed styles, scrolling and observers (`view.js`).
    View,
    /// Shadow roots, dialogs, frames (`elements.js`).
    Elements,
    /// Copies, files, cryptography, measurements (`data.js`).
    Data,
    /// `indexedDB` (`database.js`).
    Database,
    /// Pictures: two-dimensional canvases and images (`canvas.js`).
    Canvas,
    /// WebGL contexts (`webgl.js`).
    Webgl,
    /// Web workers (`realm.js`).
    Realm,
    /// Commands of developer tools (`inspector.js`).
    Inspector,
    /// `document.evaluate` for developer tools (`xpath.js`).
    XPath,
}

impl Chunk {
    /// The chunk a page asks for by name, if there is one.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "automation" => Some(Self::Automation),
            "webapis" => Some(Self::WebApis),
            "intl" => Some(Self::Intl),
            "net" => Some(Self::Net),
            "view" => Some(Self::View),
            "elements" => Some(Self::Elements),
            "data" => Some(Self::Data),
            "database" => Some(Self::Database),
            "canvas" => Some(Self::Canvas),
            "webgl" => Some(Self::Webgl),
            "realm" => Some(Self::Realm),
            "inspector" => Some(Self::Inspector),
            "xpath" => Some(Self::XPath),
            _ => None,
        }
    }

    fn module_name(self) -> &'static str {
        match self {
            Self::Prelude => "headless-chicken:prelude",
            Self::Automation => "headless-chicken:automation",
            Self::WebApis => "headless-chicken:webapis",
            Self::Intl => "headless-chicken:intl",
            Self::Net => "headless-chicken:net",
            Self::View => "headless-chicken:view",
            Self::Elements => "headless-chicken:elements",
            Self::Data => "headless-chicken:data",
            Self::Database => "headless-chicken:database",
            Self::Canvas => "headless-chicken:canvas",
            Self::Webgl => "headless-chicken:webgl",
            Self::Realm => "headless-chicken:realm",
            Self::Inspector => "headless-chicken:inspector",
            Self::XPath => "headless-chicken:xpath",
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Prelude => PRELUDE,
            Self::Automation => include_str!("automation.js"),
            Self::WebApis => include_str!("webapis.js"),
            Self::Intl => include_str!("intl.js"),
            Self::Net => include_str!("net.js"),
            Self::View => include_str!("view.js"),
            Self::Elements => include_str!("elements.js"),
            Self::Data => include_str!("data.js"),
            Self::Database => include_str!("database.js"),
            Self::Canvas => include_str!("canvas.js"),
            Self::Webgl => include_str!("webgl.js"),
            Self::Realm => include_str!("realm.js"),
            Self::Inspector => include_str!("inspector.js"),
            Self::XPath => include_str!("xpath.js"),
        }
    }

    fn cache(self) -> &'static OnceLock<Option<Vec<u8>>> {
        static CACHES: [OnceLock<Option<Vec<u8>>>; 14] = [const { OnceLock::new() }; 14];
        &CACHES[self as usize]
    }
}

fn compile(chunk: Chunk) -> Option<Vec<u8>> {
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
        Module::declare(ctx, chunk.module_name(), chunk.source())
            .ok()?
            .write(options)
            .ok()
    })
}

/// Evaluates a chunk in `ctx`, from cached bytecode when available.
pub(crate) fn evaluate(ctx: &Ctx<'_>, chunk: Chunk) -> Result<(), String> {
    let module = match chunk.cache().get_or_init(|| compile(chunk)) {
        #[allow(unsafe_code)]
        // SAFETY: the bytes were produced by `Module::write` in this process
        // from a trusted, embedded source with the same QuickJS build, so
        // they are well-formed bytecode for this engine.
        Some(bytes) => unsafe { Module::load(ctx.clone(), bytes) },
        None => Module::declare(ctx.clone(), chunk.module_name(), chunk.source()),
    };
    let (_, promise) = module
        .and_then(Module::eval)
        .catch(ctx)
        .map_err(|e| format!("{} failed: {e}", chunk.module_name()))?;
    promise
        .finish::<()>()
        .catch(ctx)
        .map_err(|e| format!("{} failed: {e}", chunk.module_name()))
}

#[cfg(test)]
mod probe {
    #![allow(clippy::unwrap_used, clippy::print_stderr)]
    use super::*;

    #[test]
    #[ignore = "timing probe, run manually"]
    fn probe_load_vs_eval() {
        let bytes = Chunk::Prelude
            .cache()
            .get_or_init(|| compile(Chunk::Prelude))
            .clone()
            .unwrap();
        let (mut load, mut eval) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let rt = Runtime::new().unwrap();
            let ctx = Context::full(&rt).unwrap();
            ctx.with(|ctx| {
                // The prelude needs the natives; give it a stub object so
                // evaluation runs (and fails) the same way each time.
                ctx.globals()
                    .set(
                        "__headless_chicken",
                        rquickjs::Object::new(ctx.clone()).unwrap(),
                    )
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
