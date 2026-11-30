//! Sandboxed JavaScript for Feathr, powered by QuickJS.
//!
//! [`run_page`] executes a page's scripts against its [`Document`]:
//!
//! * classic `<script>` elements run in document order, inline or external,
//!   plus scripts the page inserts itself;
//! * a DOM shim (`document`, elements, events, `classList`, `dataset`,
//!   `style`, `innerHTML`, …) reads and writes the real tree, so selectors
//!   and signatures see what the scripts rendered;
//! * timers run on a **virtual clock**: a `setTimeout(fn, 5000)` fires
//!   immediately in wall time, so JS-rendered pages settle in milliseconds;
//! * `fetch`/`XMLHttpRequest` go through a caller-supplied [`ResourceLoader`].
//!
//! Every run is bounded: memory limit, stack limit, wall-clock budget
//! (enforced inside the interpreter, so `while (true) {}` is stopped),
//! timer count, virtual-time horizon and number of network loads.
//!
//! ES modules are not executed yet and are reported as skipped.

mod bindings;
mod modules;
mod prelude_cache;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use feathr_dom::{Document, NodeId};
use rquickjs::{CatchResultExt, Context, Function, Module, Runtime};
use serde::{Deserialize, Serialize};
use url::Url;

const PRELUDE: &str = include_str!("prelude.js");

/// Script `type` values that are executed as classic scripts.
const CLASSIC_TYPES: &[&str] = &[
    "",
    "text/javascript",
    "application/javascript",
    "application/x-javascript",
    "text/ecmascript",
    "application/ecmascript",
    "text/jscript",
];

/// Loads resources (external scripts, `fetch`, XHR) for a page.
///
/// Called synchronously from the JavaScript thread.
pub trait ResourceLoader {
    /// Fetches `url` and returns its status and body as text.
    fn load(&mut self, url: &Url) -> Result<(u16, String), String>;
}

/// A loader that refuses every request. Useful for tests and offline runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNetwork;

impl ResourceLoader for NoNetwork {
    fn load(&mut self, _url: &Url) -> Result<(u16, String), String> {
        Err("network disabled".into())
    }
}

/// Limits for one page's JavaScript.
#[derive(Debug, Clone)]
pub struct JsConfig {
    /// QuickJS heap limit in bytes.
    pub memory_limit: usize,
    /// Interpreter stack limit in bytes.
    pub max_stack: usize,
    /// Wall-clock budget for all scripts, events and timers.
    pub time_budget: Duration,
    /// How far the virtual clock may advance while running timers.
    pub virtual_horizon: Duration,
    /// Maximum timer callbacks executed.
    pub max_timers: usize,
    /// Maximum network loads (external scripts + fetch/XHR).
    pub max_loads: usize,
    /// `navigator.userAgent`.
    pub user_agent: String,
}

impl Default for JsConfig {
    fn default() -> Self {
        Self {
            memory_limit: 64 * 1024 * 1024,
            max_stack: 512 * 1024,
            time_budget: Duration::from_secs(3),
            virtual_horizon: Duration::from_secs(10),
            max_timers: 10_000,
            max_loads: 64,
            user_agent: concat!(
                "Mozilla/5.0 (compatible; Feathr/",
                env!("CARGO_PKG_VERSION"),
                ")"
            )
            .to_owned(),
        }
    }
}

/// When a page counts as loaded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitUntil {
    /// Stop after the `load` event and its promise jobs, without running
    /// timers. The fastest choice for pages that render synchronously.
    Load,
    /// Also run timers until none are due within the virtual horizon.
    #[default]
    Idle,
}

/// How long a page keeps running after its scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Wait {
    /// When the page counts as loaded.
    #[serde(skip_serializing_if = "is_idle")]
    pub wait_until: WaitUntil,
    /// Keep running timers until this selector matches, and stop as soon
    /// as it does. `JsReport::wait_for_found` says whether it appeared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_for: Option<String>,
    /// How much virtual time timers may cover, in milliseconds (the
    /// configured horizon when absent, at most ten minutes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
}

fn is_idle(until: &WaitUntil) -> bool {
    *until == WaitUntil::Idle
}

/// Longest virtual wait a caller can ask for.
pub const MAX_WAIT: Duration = Duration::from_secs(600);

/// One `console.*` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLine {
    /// `log`, `info`, `warn`, `error` or `debug`.
    pub level: String,
    /// Formatted message.
    pub text: String,
}

/// What happened while running a page's JavaScript.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JsReport {
    /// Scripts executed (including ones that threw).
    pub scripts_run: usize,
    /// Scripts skipped (modules, unsupported types, failed loads).
    pub scripts_skipped: usize,
    /// Timer callbacks executed.
    pub timers_run: usize,
    /// Uncaught errors, in order.
    pub errors: Vec<String>,
    /// Console output (capped).
    pub console: Vec<ConsoleLine>,
    /// True when the wall-clock budget stopped execution.
    pub timed_out: bool,
    /// Network loads made by scripts (external scripts, `fetch`, XHR).
    #[serde(default)]
    pub network_loads: usize,
    /// Whether the `wait_for` selector appeared; absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_for_found: Option<bool>,
    /// Wall-clock time spent, in milliseconds.
    pub elapsed_ms: f64,
}

const MAX_CONSOLE_LINES: usize = 200;
const MAX_ERRORS: usize = 50;

/// True when the document contains at least one script Feathr would run.
pub fn has_scripts(doc: &Document) -> bool {
    doc.elements_by_tag("script")
        .into_iter()
        .any(|id| script_kind(doc, id) != ScriptKind::Skip)
}

#[derive(Debug, PartialEq, Eq)]
enum ScriptKind {
    Inline,
    External(String),
    InlineModule,
    ExternalModule(String),
    Skip,
}

impl ScriptKind {
    /// Modules and `defer` scripts run after the document is parsed, in
    /// document order.
    fn deferred(&self, doc: &Document, id: NodeId) -> bool {
        match self {
            Self::InlineModule | Self::ExternalModule(_) => true,
            Self::External(_) => {
                doc.attribute(id, "defer").is_some() && doc.attribute(id, "async").is_none()
            }
            Self::Inline | Self::Skip => false,
        }
    }
}

fn script_kind(doc: &Document, id: NodeId) -> ScriptKind {
    let ty = doc
        .attribute(id, "type")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let module = ty == "module";
    // Feathr runs modules, so like any modern browser it skips the legacy
    // bundles marked `nomodule`.
    if !module && (!CLASSIC_TYPES.contains(&ty.as_str()) || doc.attribute(id, "nomodule").is_some())
    {
        return ScriptKind::Skip;
    }
    match doc.attribute(id, "src") {
        Some(src) if !src.trim().is_empty() => {
            let src = src.trim().to_owned();
            if module {
                ScriptKind::ExternalModule(src)
            } else {
                ScriptKind::External(src)
            }
        }
        Some(_) => ScriptKind::Skip,
        None if doc.text_content(id).trim().is_empty() => ScriptKind::Skip,
        None if module => ScriptKind::InlineModule,
        None => ScriptKind::Inline,
    }
}

/// Shared state between the interpreter and the native bindings.
pub(crate) struct State {
    pub(crate) doc: Document,
    handles: Vec<NodeId>,
    ids: HashMap<NodeId, u32>,
    pub(crate) report: JsReport,
    pub(crate) loader: Box<dyn ResourceLoader>,
    pub(crate) loads_left: usize,
    pub(crate) pending_scripts: Vec<NodeId>,
    pub(crate) executed: std::collections::HashSet<NodeId>,
    pub(crate) started: Instant,
    pub(crate) user_agent: String,
}

impl State {
    pub(crate) fn handle(&mut self, id: NodeId) -> u32 {
        if let Some(h) = self.ids.get(&id) {
            return *h;
        }
        self.handles.push(id);
        let h = self.handles.len() as u32;
        self.ids.insert(id, h);
        h
    }

    pub(crate) fn node(&self, h: u32) -> Option<NodeId> {
        self.handles.get((h as usize).checked_sub(1)?).copied()
    }

    pub(crate) fn console(&mut self, level: &str, text: &str) {
        if self.report.console.len() < MAX_CONSOLE_LINES {
            let mut text = text.to_owned();
            if text.len() > 2048 {
                let mut cut = 2048;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push('…');
            }
            self.report.console.push(ConsoleLine {
                level: level.to_owned(),
                text,
            });
        }
    }

    fn error(&mut self, message: String) {
        if self.report.errors.len() < MAX_ERRORS {
            self.report.errors.push(message);
        }
    }

    pub(crate) fn load(&mut self, url: &Url) -> Result<(u16, String), String> {
        if self.loads_left == 0 {
            return Err("load limit reached".into());
        }
        self.loads_left -= 1;
        self.report.network_loads += 1;
        self.loader.load(url)
    }
}

/// Runs the page's scripts, events and timers. Returns the (mutated)
/// document and a report. Never panics on script errors; they are recorded.
pub fn run_page(
    doc: Document,
    loader: Box<dyn ResourceLoader>,
    config: &JsConfig,
    wait: &Wait,
) -> (Document, JsReport) {
    match JsPage::load(doc, loader, config, wait) {
        Ok(page) => page.finish(),
        Err(failed) => *failed,
    }
}

/// A page whose JavaScript keeps running between calls, so a caller can
/// click, type and wait on it like a user would.
///
/// Not `Send`: the interpreter lives on the thread that created it.
pub struct JsPage {
    // Field order is drop order: the context must go before the runtime.
    context: Context,
    runtime: Runtime,
    state: Rc<RefCell<State>>,
    deadline: Rc<Cell<Instant>>,
    interrupted: Rc<Cell<bool>>,
    config: JsConfig,
}

impl std::fmt::Debug for JsPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsPage").finish_non_exhaustive()
    }
}

/// A navigation the page asked for (a link, a form, `location.href = …`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Navigation {
    /// Where to go.
    pub url: Url,
    /// `application/x-www-form-urlencoded` body for a `POST` form; `None`
    /// means `GET`.
    pub form: Option<String>,
}

/// Why an interaction failed.
#[derive(Debug, thiserror::Error)]
pub enum ActError {
    /// No element matched the selector.
    #[error("no element matches `{0}`")]
    NotFound(String),
    /// The selector is not valid CSS.
    #[error(transparent)]
    Selector(#[from] feathr_dom::DomError),
    /// The page threw, or the action does not apply to the element.
    #[error("{0}")]
    Script(String),
    /// An input exceeded a limit.
    #[error("{0}")]
    TooLarge(String),
}

impl ActError {
    /// A stable, machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "element_not_found",
            Self::Selector(_) => "invalid_selector",
            Self::Script(_) => "script_error",
            Self::TooLarge(_) => "too_large",
        }
    }
}

/// Longest text accepted by one action, in characters.
pub const MAX_TYPED_CHARS: usize = 10_000;
/// Largest `eval` source and JSON result, in bytes.
pub const MAX_EVAL_BYTES: usize = 1024 * 1024;

impl JsPage {
    /// Runs the page's scripts and lifecycle events, then waits as `wait`
    /// asks. When the engine cannot even start, the document comes back
    /// with the error in its report.
    pub fn load(
        doc: Document,
        loader: Box<dyn ResourceLoader>,
        config: &JsConfig,
        wait: &Wait,
    ) -> Result<Self, Box<(Document, JsReport)>> {
        let started = Instant::now();
        let state = Rc::new(RefCell::new(State {
            doc,
            handles: Vec::new(),
            ids: HashMap::new(),
            report: JsReport::default(),
            loader,
            loads_left: config.max_loads,
            pending_scripts: Vec::new(),
            executed: std::collections::HashSet::new(),
            started,
            user_agent: config.user_agent.clone(),
        }));
        let page = match Self::start(&state, config, started) {
            Ok(page) => page,
            Err(message) => {
                state.borrow_mut().error(message);
                return Err(Box::new(into_parts(state)));
            }
        };
        page.run_initial(wait);
        Ok(page)
    }

    fn start(
        state: &Rc<RefCell<State>>,
        config: &JsConfig,
        started: Instant,
    ) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(config.memory_limit);
        // QuickJS frees objects by reference counting; its collector only
        // finds cycles. The default trigger (every 256 KB allocated) runs
        // several collections on every page just while the prelude sets up.
        // Collect when a quarter of the memory limit is in use instead,
        // which still leaves a page plenty of room for cyclic garbage before
        // it reaches the limit.
        runtime.set_gc_threshold((config.memory_limit / 4).clamp(256 * 1024, 32 * 1024 * 1024));
        runtime.set_max_stack_size(config.max_stack);
        runtime.set_loader(
            modules::Resolver(Rc::clone(state)),
            modules::Loader(Rc::clone(state)),
        );
        let deadline = Rc::new(Cell::new(started + config.time_budget));
        let interrupted = Rc::new(Cell::new(false));
        {
            let deadline = Rc::clone(&deadline);
            let interrupted = Rc::clone(&interrupted);
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let stop = Instant::now() >= deadline.get();
                if stop {
                    interrupted.set(true);
                }
                stop
            })));
        }
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        context.with(|ctx| -> Result<(), String> {
            bindings::install(&ctx, Rc::clone(state))
                .map_err(|e| format!("installing bindings: {e}"))?;
            prelude_cache::evaluate(&ctx, prelude_cache::Chunk::Prelude)
        })?;
        Ok(Self {
            context,
            runtime,
            state: Rc::clone(state),
            deadline,
            interrupted,
            config: config.clone(),
        })
    }

    fn run_initial(&self, wait: &Wait) {
        // Parser-inserted scripts first, then modules and `defer` scripts.
        let (now, later): (Vec<NodeId>, Vec<NodeId>) = {
            let st = self.state.borrow();
            st.doc
                .elements_by_tag("script")
                .into_iter()
                .partition(|&id| !script_kind(&st.doc, id).deferred(&st.doc, id))
        };
        let deadline = self.deadline.get();
        self.context.with(|ctx| {
            for script in now.into_iter().chain(later) {
                if Instant::now() >= deadline {
                    break;
                }
                run_script(&ctx, &self.state, script);
                run_pending(&ctx, &self.state, deadline);
            }
            if Instant::now() < deadline {
                call_hook(&ctx, &self.state, "__feathr_lifecycle", ());
                drain(&ctx, &self.state);
                run_pending(&ctx, &self.state, deadline);
            }
            let found = self.settle(&ctx, wait);
            self.state.borrow_mut().report.wait_for_found = found;
            call_hook(&ctx, &self.state, "__feathr_syncForms", ());
        });
        self.note_timeout();
    }

    /// Runs timers as `wait` asks. Returns whether `wait_for` matched, or
    /// `None` without one.
    fn settle(&self, ctx: &rquickjs::Ctx<'_>, wait: &Wait) -> Option<bool> {
        let selector = wait.wait_for.as_deref();
        let found = || {
            selector.map(|css| {
                let st = self.state.borrow();
                st.doc
                    .query(st.doc.document_id(), css, true)
                    .is_ok_and(|hits| !hits.is_empty())
            })
        };
        if found() == Some(true) {
            return Some(true);
        }
        if selector.is_none() && wait.wait_until == WaitUntil::Load {
            return None;
        }
        let now: f64 = ctx
            .globals()
            .get::<_, Function<'_>>("__feathr_vnow")
            .and_then(|f| f.call(()))
            .unwrap_or(0.0);
        let span = wait
            .wait_ms
            .map_or(self.config.virtual_horizon, Duration::from_millis)
            .min(MAX_WAIT);
        let horizon = now + span.as_millis() as f64;
        let deadline = self.deadline.get();
        while Instant::now() < deadline
            && self.state.borrow().report.timers_run < self.config.max_timers
        {
            let status: i32 = match ctx
                .globals()
                .get::<_, Function<'_>>("__feathr_runNextTimer")
            {
                Ok(f) => match f.call((horizon,)).catch(ctx) {
                    Ok(code) => code,
                    Err(err) => {
                        self.state.borrow_mut().error(err.to_string());
                        1
                    }
                },
                Err(_) => 0,
            };
            if status != 1 {
                break;
            }
            self.state.borrow_mut().report.timers_run += 1;
            drain(ctx, &self.state);
            run_pending(ctx, &self.state, deadline);
            if found() == Some(true) {
                return Some(true);
            }
        }
        found()
    }

    fn note_timeout(&self) {
        if self.interrupted.get() || Instant::now() >= self.deadline.get() {
            self.state.borrow_mut().report.timed_out = true;
        }
    }

    /// Gives the next call a fresh wall-clock budget.
    fn renew_budget(&self) {
        self.interrupted.set(false);
        self.deadline.set(Instant::now() + self.config.time_budget);
    }

    /// The page's current document.
    pub fn document(&self) -> std::cell::Ref<'_, Document> {
        std::cell::Ref::map(self.state.borrow(), |st| &st.doc)
    }

    /// What the page's JavaScript has done so far.
    pub fn report(&self) -> JsReport {
        let st = self.state.borrow();
        let mut report = st.report.clone();
        report.elapsed_ms = ms(st.started.elapsed());
        report
    }

    /// Finds the first element matching `selector`. `text=Sign in` finds
    /// a clickable element (link, button, label, …) by its visible text:
    /// an exact match first, then the shortest one that contains it.
    pub fn find(&self, selector: &str) -> Result<NodeId, ActError> {
        let st = self.state.borrow();
        let found = match selector.strip_prefix("text=") {
            Some(text) => find_by_text(&st.doc, text)?,
            None => st
                .doc
                .query(st.doc.document_id(), selector, true)?
                .first()
                .copied(),
        };
        found.ok_or_else(|| ActError::NotFound(selector.to_owned()))
    }

    /// Performs a user action, then lets the page settle (timers within the
    /// virtual horizon). `action` is one of `click`, `hover`, `focus`,
    /// `type`, `fill`, `select`, `check`, `uncheck`, `press`, `submit` or
    /// `scroll`; `selector` picks the element (the focused one when
    /// `None`); `arg` is the text, key or option.
    pub fn act(&mut self, action: &str, selector: Option<&str>, arg: &str) -> Result<(), ActError> {
        if arg.chars().count() > MAX_TYPED_CHARS {
            return Err(ActError::TooLarge(format!(
                "at most {MAX_TYPED_CHARS} characters per action"
            )));
        }
        let target = selector.map(|s| self.find(s)).transpose()?;
        self.renew_budget();
        let result = self.context.with(|ctx| {
            let handle = target.map_or(0, |id| self.state.borrow_mut().handle(id));
            let result = ctx
                .globals()
                .get::<_, Function<'_>>("__feathr_act")
                .and_then(|f| f.call::<_, ()>((action, handle, arg)))
                .catch(&ctx)
                .map_err(|e| ActError::Script(e.to_string()));
            drain(&ctx, &self.state);
            run_pending(&ctx, &self.state, self.deadline.get());
            self.settle(&ctx, &Wait::default());
            call_hook(&ctx, &self.state, "__feathr_syncForms", ());
            result
        });
        self.note_timeout();
        result
    }

    /// Keeps the page running as `wait` asks (`wait_for` a selector, or
    /// `wait_ms` of virtual time). Returns whether `wait_for` matched.
    pub fn wait(&mut self, wait: &Wait) -> Option<bool> {
        self.renew_budget();
        let found = self.context.with(|ctx| {
            let found = self.settle(&ctx, wait);
            call_hook(&ctx, &self.state, "__feathr_syncForms", ());
            found
        });
        self.note_timeout();
        found
    }

    /// Evaluates `source` as a classic script and returns its completion
    /// value as JSON (promises are awaited). `undefined` becomes `null`.
    pub fn eval(&mut self, source: &str) -> Result<serde_json::Value, ActError> {
        if source.len() > MAX_EVAL_BYTES {
            return Err(ActError::TooLarge(format!(
                "scripts are limited to {MAX_EVAL_BYTES} bytes"
            )));
        }
        self.renew_budget();
        let result = self.context.with(|ctx| {
            let mut options = rquickjs::context::EvalOptions::default();
            options.strict = false;
            options.filename = Some("eval.js".to_owned());
            let value = ctx
                .eval_with_options::<rquickjs::Value<'_>, _>(source, options)
                .catch(&ctx)
                .map_err(|e| ActError::Script(e.to_string()));
            drain(&ctx, &self.state);
            run_pending(&ctx, &self.state, self.deadline.get());
            call_hook(&ctx, &self.state, "__feathr_syncForms", ());
            let mut value = value?;
            if let Some(promise) = value.as_promise().cloned() {
                if promise.state() == rquickjs::promise::PromiseState::Pending {
                    self.settle(&ctx, &Wait::default());
                }
                value = match promise.result::<rquickjs::Value<'_>>() {
                    Some(result) => result
                        .catch(&ctx)
                        .map_err(|e| ActError::Script(e.to_string()))?,
                    None => return Err(ActError::Script("the promise never settled".into())),
                };
            }
            let json = ctx
                .json_stringify(value)
                .catch(&ctx)
                .map_err(|e| ActError::Script(e.to_string()))?;
            let Some(json) = json else {
                return Ok(serde_json::Value::Null);
            };
            let text = json
                .to_string()
                .map_err(|e| ActError::Script(e.to_string()))?;
            if text.len() > MAX_EVAL_BYTES {
                return Err(ActError::TooLarge(format!(
                    "results are limited to {MAX_EVAL_BYTES} bytes"
                )));
            }
            serde_json::from_str(&text).map_err(|e| ActError::Script(e.to_string()))
        });
        self.note_timeout();
        result
    }

    /// Takes the navigation the page asked for since the last call, if any.
    pub fn take_navigation(&mut self) -> Option<Navigation> {
        let raw = self.context.with(|ctx| {
            ctx.globals()
                .get::<_, Function<'_>>("__feathr_takeNavigation")
                .and_then(|f| f.call::<_, Option<Vec<String>>>(()))
                .ok()
                .flatten()
        });
        let mut raw = raw?.into_iter();
        let (url, method, body) = (raw.next()?, raw.next()?, raw.next()?);
        let form = (method == "POST").then_some(body);
        let url = Url::parse(&url).ok()?;
        matches!(url.scheme(), "http" | "https").then_some(Navigation { url, form })
    }

    /// Stops the page and returns its document and report.
    pub fn finish(self) -> (Document, JsReport) {
        let Self {
            context,
            runtime,
            state,
            ..
        } = self;
        drop(context);
        drop(runtime);
        into_parts(state)
    }
}

/// Unwraps the state once the runtime (and every native function and
/// module loader holding a clone of it) is gone.
fn into_parts(state: Rc<RefCell<State>>) -> (Document, JsReport) {
    let mut state = match Rc::try_unwrap(state) {
        Ok(cell) => cell.into_inner(),
        Err(_) => unreachable_state(),
    };
    state.report.elapsed_ms = ms(state.started.elapsed());
    (state.doc, state.report)
}

#[cold]
fn unreachable_state() -> ! {
    // Callers drop the runtime and context first, which drops every native
    // function and module loader holding a clone of the state.
    panic!("JavaScript state still referenced after the runtime was dropped")
}

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

/// Elements a user would click on, searched by `text=`.
const CLICKABLE: &str =
    "a,button,input,select,textarea,label,summary,option,[role],[onclick],[tabindex]";

fn find_by_text(doc: &Document, wanted: &str) -> Result<Option<NodeId>, ActError> {
    let normalize = |s: &str| {
        let mut out = String::new();
        feathr_dom::push_words(&mut out, s);
        out.to_lowercase()
    };
    let wanted = normalize(wanted);
    if wanted.is_empty() {
        return Ok(None);
    }
    let button_like = |id: NodeId| match doc.tag_name(id) {
        Some("button") => true,
        Some("input") => matches!(
            doc.attribute(id, "type")
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("submit" | "button" | "image" | "reset")
        ),
        _ => doc.attribute(id, "role") == Some("button"),
    };
    // Exact matches win; among them a button beats a link ("Log in" is
    // usually the form's button, not the header link).
    let mut exact: Option<NodeId> = None;
    let mut best: Option<(usize, NodeId)> = None;
    for id in doc.query(doc.document_id(), CLICKABLE, false)? {
        let own = normalize(&doc.text_content(id));
        let mut is_exact = own == wanted;
        let mut text = own;
        for attr in ["value", "aria-label", "placeholder", "title", "alt"] {
            if let Some(v) = doc.attribute(id, attr) {
                let v = normalize(v);
                is_exact |= v == wanted;
                text.push(' ');
                text.push_str(&v);
            }
        }
        if is_exact {
            if button_like(id) {
                return Ok(Some(id));
            }
            exact = exact.or(Some(id));
        } else if text.contains(&wanted) && best.is_none_or(|(len, _)| text.len() < len) {
            best = Some((text.len(), id));
        }
    }
    if exact.is_some() {
        return Ok(exact);
    }
    if let Some((_, id)) = best {
        return Ok(Some(id));
    }
    // Anything else with exactly that text; the last match is the deepest.
    Ok(doc
        .query(doc.document_id(), "body *", false)?
        .into_iter()
        .rev()
        .find(|&id| normalize(&doc.text_content(id)) == wanted))
}

/// Runs scripts the page inserted itself, in insertion order.
fn run_pending(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>, deadline: Instant) {
    loop {
        if Instant::now() >= deadline {
            return;
        }
        let next = {
            let mut st = state.borrow_mut();
            if st.pending_scripts.is_empty() {
                return;
            }
            st.pending_scripts.remove(0)
        };
        run_script(ctx, state, next);
    }
}

fn run_script(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>, script: NodeId) {
    let (source, handle, module) = {
        let mut st = state.borrow_mut();
        if !st.executed.insert(script) {
            return;
        }
        let handle = st.handle(script);
        let base = st.doc.base_url().cloned();
        let (source, module) = match script_kind(&st.doc, script) {
            ScriptKind::Skip => (None, None),
            ScriptKind::Inline => (Some(st.doc.text_content(script)), None),
            ScriptKind::InlineModule => {
                let name = base.as_ref().map_or_else(
                    || format!("about:blank#module-{handle}"),
                    |b| {
                        format!(
                            "{}#module-{handle}",
                            b.as_str().split('#').next().unwrap_or("")
                        )
                    },
                );
                (Some(st.doc.text_content(script)), Some(name))
            }
            ScriptKind::External(src) => (
                load_script(&mut st, base.as_ref(), &src).map(|(_, s)| s),
                None,
            ),
            ScriptKind::ExternalModule(src) => match load_script(&mut st, base.as_ref(), &src) {
                Some((url, source)) => (Some(source), Some(url.to_string())),
                None => (None, None),
            },
        };
        match source {
            Some(source) => {
                st.report.scripts_run += 1;
                (source, handle, module)
            }
            None => {
                st.report.scripts_skipped += 1;
                return;
            }
        }
    };

    // `document.currentScript` is null while a module runs.
    let classic = module.is_none();
    if classic {
        call_hook(ctx, state, "__feathr_currentScript", (handle,));
    }
    let result = match module {
        // Declaring a module loads its imports through `modules::Loader`,
        // so no borrow of the state may be held here.
        Some(name) => Module::declare(ctx.clone(), name, source)
            .and_then(Module::eval)
            .catch(ctx)
            .map(|(_, promise)| Some(promise)),
        None => {
            // Classic scripts run in sloppy mode in browsers; rquickjs
            // defaults to strict, which breaks ordinary page code (e.g.
            // assigning read-only props).
            let mut options = rquickjs::context::EvalOptions::default();
            options.strict = false;
            options.filename = Some(format!("script-{handle}.js"));
            ctx.eval_with_options::<(), _>(source, options)
                .catch(ctx)
                .map(|()| None)
        }
    };
    if classic {
        call_hook(ctx, state, "__feathr_currentScript", (0u32,));
    }
    drain(ctx, state);
    match result {
        Ok(Some(promise)) => {
            if let Some(Err(err)) = promise.result::<()>().map(|r| r.catch(ctx)) {
                state.borrow_mut().error(err.to_string());
            }
        }
        Ok(None) => {}
        Err(err) => state.borrow_mut().error(err.to_string()),
    }
}

/// Loads an external script, recording why it failed when it does.
fn load_script(st: &mut State, base: Option<&Url>, src: &str) -> Option<(Url, String)> {
    let Some(url) = base
        .and_then(|b| b.join(src).ok())
        .or_else(|| Url::parse(src).ok())
    else {
        st.error(format!("script src `{src}` is not a valid URL"));
        return None;
    };
    match st.load(&url) {
        Ok((status, body)) if status < 400 => Some((url, body)),
        Ok((status, _)) => {
            st.error(format!("script {url} failed with HTTP {status}"));
            None
        }
        Err(err) => {
            st.error(format!("script {url} failed to load: {err}"));
            None
        }
    }
}

fn call_hook<'js, A: rquickjs::function::IntoArgs<'js>>(
    ctx: &rquickjs::Ctx<'js>,
    state: &Rc<RefCell<State>>,
    name: &str,
    args: A,
) {
    if let Ok(f) = ctx.globals().get::<_, Function<'js>>(name)
        && let Err(err) = f.call::<_, ()>(args).catch(ctx)
    {
        state.borrow_mut().error(err.to_string());
    }
}

/// Runs queued promise jobs (microtasks) until the queue is empty.
fn drain(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>) {
    for _ in 0..100_000 {
        match ctx.drain_jobs() {
            Ok(()) => return,
            Err(err) => state.borrow_mut().error(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
