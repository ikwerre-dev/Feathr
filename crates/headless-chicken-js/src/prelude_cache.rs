//! Loads the DOM prelude, and its lazily loaded parts, from bytecode.
//!
//! Parsing the prelude takes milliseconds, which would otherwise be paid by
//! every page that runs JavaScript. The build script compiles each chunk to
//! QuickJS bytecode instead. Loading still costs time in proportion to the
//! bytecode's size, so code most pages never run (automation, rarely used
//! Web APIs) lives in separate chunks that are loaded on first use.
//!
//! This is the one place in Headless Chicken that uses `unsafe`, so the rule is kept
//! narrow: only bytecode that the build script made from sources in this
//! crate, and that is part of the program, is ever loaded. Bytecode from
//! anywhere else (files, network, pages) must never reach `Module::load`.

use rquickjs::{CatchResultExt, Ctx, Module};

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
    /// WebAssembly (`wasm.js`).
    Wasm,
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
            "wasm" => Some(Self::Wasm),
            "inspector" => Some(Self::Inspector),
            "xpath" => Some(Self::XPath),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Prelude => "prelude",
            Self::Automation => "automation",
            Self::WebApis => "webapis",
            Self::Intl => "intl",
            Self::Net => "net",
            Self::View => "view",
            Self::Elements => "elements",
            Self::Data => "data",
            Self::Database => "database",
            Self::Canvas => "canvas",
            Self::Webgl => "webgl",
            Self::Realm => "realm",
            Self::Wasm => "wasm",
            Self::Inspector => "inspector",
            Self::XPath => "xpath",
        }
    }

    fn bytecode(self) -> &'static [u8] {
        macro_rules! made {
            ($name:literal) => {
                include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".bin"))
            };
        }
        match self {
            Self::Prelude => made!("prelude"),
            Self::Automation => made!("automation"),
            Self::WebApis => made!("webapis"),
            Self::Intl => made!("intl"),
            Self::Net => made!("net"),
            Self::View => made!("view"),
            Self::Elements => made!("elements"),
            Self::Data => made!("data"),
            Self::Database => made!("database"),
            Self::Canvas => made!("canvas"),
            Self::Webgl => made!("webgl"),
            Self::Realm => made!("realm"),
            Self::Wasm => made!("wasm"),
            Self::Inspector => made!("inspector"),
            Self::XPath => made!("xpath"),
        }
    }
}

/// Evaluates a chunk in `ctx`.
pub(crate) fn evaluate(ctx: &Ctx<'_>, chunk: Chunk) -> Result<(), String> {
    #[allow(unsafe_code)]
    // SAFETY: the build script made the bytes with `Module::write` from
    // sources in this crate and with the same version of QuickJS, so they
    // are well-formed bytecode for this engine.
    let module = unsafe { Module::load(ctx.clone(), chunk.bytecode()) };
    let (_, promise) = module
        .and_then(Module::eval)
        .catch(ctx)
        .map_err(|e| format!("{} failed: {e}", chunk.name()))?;
    promise
        .finish::<()>()
        .catch(ctx)
        .map_err(|e| format!("{} failed: {e}", chunk.name()))
}
