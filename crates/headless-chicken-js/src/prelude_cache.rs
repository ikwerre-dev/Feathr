//! Loads the DOM prelude, and its lazily loaded parts, from bytecode.
//!
//! Parsing the prelude takes milliseconds, which would otherwise be paid by
//! every page that runs JavaScript. The build script compiles each chunk to
//! QuickJS bytecode instead. Loading still costs time in proportion to the
//! bytecode's size, so code most pages never run (automation, rarely used
//! Web APIs) lives in separate chunks that are loaded on first use.
//!
//! This is the one place in Headless Chicken that uses `unsafe`, so the rule is kept
//! narrow. Only two kinds of bytecode are ever loaded:
//!
//! - what the build script made from sources in this crate, and that is part
//!   of the program;
//! - a [`Compiled`] page script, which this process made from its source a
//!   moment ago. The bytes stay in its private field: nothing else can make
//!   one, change one or write one to disk.
//!
//! Bytecode from anywhere else (files, network, pages) must never be loaded.

use std::ffi::CString;
use std::rc::Rc;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{CatchResultExt, Context, Ctx, Module, Runtime, qjs};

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

/// The two kinds of page scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Classic,
    Module,
}

impl Kind {
    /// How QuickJS is asked to compile it.
    fn flags(self) -> i32 {
        let kind = match self {
            Self::Classic => qjs::JS_EVAL_TYPE_GLOBAL,
            Self::Module => qjs::JS_EVAL_TYPE_MODULE | qjs::JS_EVAL_FLAG_STRICT,
        };
        (kind | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32
    }
}

/// Stands in for every import while a module is compiled. QuickJS asks for
/// them, but what is written has only their names.
struct NoImports;

impl Resolver for NoImports {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        _base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        Ok(name.to_owned())
    }
}

impl Loader for NoImports {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        Module::declare(ctx.clone(), name, "")
    }
}

/// Limits for compiling a page script, the same as those of the page.
pub(crate) struct Limits {
    pub(crate) memory: usize,
    pub(crate) stack: usize,
    /// Whether to give up.
    pub(crate) stop: Rc<dyn Fn() -> bool>,
}

/// A page script as bytecode.
#[derive(Debug)]
pub(crate) struct Compiled(Box<[u8]>, Kind);

impl Compiled {
    /// Compiles `source` without running it. `None` if that fails for any
    /// reason; running the source then reports the reason to the page.
    ///
    /// This happens in an engine of its own, which no page code has touched.
    /// QuickJS does not notice when it runs out of memory while it writes
    /// bytecode, so a page close to its limit would make a damaged copy.
    pub(crate) fn new(kind: Kind, source: &str, name: &str, limits: Limits) -> Option<Self> {
        let name = CString::new(name).ok()?;
        // QuickJS wants a zero after the source. Others may be inside it.
        let mut text = Vec::with_capacity(source.len() + 1);
        text.extend_from_slice(source.as_bytes());
        text.push(0);

        let runtime = Runtime::new().ok()?;
        runtime.set_memory_limit(limits.memory);
        runtime.set_max_stack_size(limits.stack);
        runtime.set_loader(NoImports, NoImports);
        let stop = limits.stop;
        runtime.set_interrupt_handler(Some(Box::new(move || stop())));
        let context = Context::full(&runtime).ok()?;
        context.with(|ctx| {
            let raw = ctx.as_raw().as_ptr();
            #[allow(unsafe_code)]
            // SAFETY: `raw` is alive inside `with`, `text` and `name` end
            // with a zero and outlive the call, and nothing runs, as only
            // compiling is asked for.
            let function = unsafe {
                qjs::JS_Eval(
                    raw,
                    text.as_ptr().cast(),
                    source.len() as _,
                    name.as_ptr(),
                    kind.flags(),
                )
            };
            #[allow(unsafe_code)]
            // SAFETY: only reads the tag of the value.
            if unsafe { qjs::JS_IsException(function) } {
                // The message stays behind in this engine.
                let _ = ctx.catch();
                return None;
            }
            let mut len = 0;
            #[allow(unsafe_code)]
            // SAFETY: `function` is a value of this context that is freed
            // once. `JS_WriteObject` returns null or `len` bytes that belong
            // to us, which are copied and then freed once.
            unsafe {
                // What is written is about as large as what was just compiled
                // within the limit. Without one, writing cannot fail halfway.
                qjs::JS_SetMemoryLimit(qjs::JS_GetRuntime(raw), 0);
                let bytes =
                    qjs::JS_WriteObject(raw, &mut len, function, qjs::JS_WRITE_OBJ_BYTECODE as i32);
                qjs::JS_FreeValue(raw, function);
                if bytes.is_null() {
                    let _ = ctx.catch();
                    return None;
                }
                let copy = std::slice::from_raw_parts(bytes, len as usize).into();
                qjs::js_free(raw, bytes.cast());
                Some(Self(copy, kind))
            }
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn kind(&self) -> Kind {
        self.1
    }

    /// Declares the module in `ctx`, as declaring its source would, except
    /// that its imports are loaded when it is evaluated or imported itself.
    pub(crate) fn declare<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Module<'js, Declared>> {
        if self.1 != Kind::Module {
            return Err(rquickjs::Error::Unknown);
        }
        #[allow(unsafe_code)]
        // SAFETY: only `new` makes the bytes, in this process and so with
        // this very engine, and nothing changes them. They are a module.
        unsafe {
            Module::load(ctx.clone(), &self.0)
        }
    }

    /// Runs the classic script in `ctx`, as evaluating its source would.
    pub(crate) fn run(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
        if self.1 != Kind::Classic {
            return Err(rquickjs::Error::Unknown);
        }
        let raw = ctx.as_raw().as_ptr();
        #[allow(unsafe_code)]
        // SAFETY: only `new` makes the bytes, with `JS_WriteObject`, in this
        // process and so with this very engine, and nothing changes them.
        // `JS_ReadObject` copies what it needs. `JS_EvalFunction` takes over
        // the function, and its result is freed once.
        unsafe {
            let function = qjs::JS_ReadObject(
                raw,
                self.0.as_ptr(),
                self.0.len() as _,
                qjs::JS_READ_OBJ_BYTECODE as i32,
            );
            if qjs::JS_IsException(function) {
                return Err(rquickjs::Error::Exception);
            }
            let result = qjs::JS_EvalFunction(raw, function);
            if qjs::JS_IsException(result) {
                return Err(rquickjs::Error::Exception);
            }
            qjs::JS_FreeValue(raw, result);
        }
        Ok(())
    }
}
