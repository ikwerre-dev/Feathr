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
mod prelude_cache;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use feathr_dom::{Document, NodeId};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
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
    Skip,
}

fn script_kind(doc: &Document, id: NodeId) -> ScriptKind {
    let ty = doc
        .attribute(id, "type")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !CLASSIC_TYPES.contains(&ty.as_str()) {
        return ScriptKind::Skip;
    }
    match doc.attribute(id, "src") {
        Some(src) if !src.trim().is_empty() => ScriptKind::External(src.trim().to_owned()),
        Some(_) => ScriptKind::Skip,
        None if doc.text_content(id).trim().is_empty() => ScriptKind::Skip,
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
) -> (Document, JsReport) {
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

    if let Err(message) = execute(&state, config, started) {
        state.borrow_mut().error(message);
    }

    // All interpreter objects (and their clones of `state`) are gone now.
    let mut state = match Rc::try_unwrap(state) {
        Ok(cell) => cell.into_inner(),
        Err(_) => unreachable_state(),
    };
    state.report.elapsed_ms = (started.elapsed().as_secs_f64() * 1e6).round() / 1e3;
    (state.doc, state.report)
}

#[cold]
fn unreachable_state() -> ! {
    // `execute` drops the runtime and context before returning, which drops
    // every native function holding a clone of the state.
    panic!("JavaScript state still referenced after the runtime was dropped")
}

fn execute(state: &Rc<RefCell<State>>, config: &JsConfig, started: Instant) -> Result<(), String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(config.memory_limit);
    // QuickJS frees objects by reference counting; its collector only finds
    // cycles. The default trigger (every 256 KB allocated) runs several
    // collections on every page just while the prelude sets up. Collect when
    // a quarter of the memory limit is in use instead, which still leaves a
    // page plenty of room for cyclic garbage before it reaches the limit.
    runtime.set_gc_threshold((config.memory_limit / 4).clamp(256 * 1024, 32 * 1024 * 1024));
    runtime.set_max_stack_size(config.max_stack);
    let deadline = started + config.time_budget;
    let interrupted = Rc::new(Cell::new(false));
    {
        let interrupted = Rc::clone(&interrupted);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let stop = Instant::now() >= deadline;
            if stop {
                interrupted.set(true);
            }
            stop
        })));
    }
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;

    // Initial scripts, in document order.
    let initial: Vec<NodeId> = {
        let st = state.borrow();
        st.doc.elements_by_tag("script")
    };

    context.with(|ctx| -> Result<(), String> {
        bindings::install(&ctx, Rc::clone(state))
            .map_err(|e| format!("installing bindings: {e}"))?;
        prelude_cache::evaluate(&ctx)?;

        let budget_left = || Instant::now() < deadline;

        for script in initial {
            if !budget_left() {
                break;
            }
            run_script(&ctx, state, script);
            run_pending(&ctx, state, &deadline);
        }

        if budget_left() {
            call_hook(&ctx, state, "__feathr_lifecycle", ());
            drain(&ctx, state);
            run_pending(&ctx, state, &deadline);
        }

        let horizon = config.virtual_horizon.as_millis() as f64;
        while budget_left() && state.borrow().report.timers_run < config.max_timers {
            let status: i32 = match ctx
                .globals()
                .get::<_, Function<'_>>("__feathr_runNextTimer")
            {
                Ok(f) => match f.call((horizon,)).catch(&ctx) {
                    Ok(code) => code,
                    Err(err) => {
                        state.borrow_mut().error(err.to_string());
                        1
                    }
                },
                Err(_) => 0,
            };
            if status != 1 {
                break;
            }
            state.borrow_mut().report.timers_run += 1;
            drain(&ctx, state);
            run_pending(&ctx, state, &deadline);
        }
        Ok(())
    })?;

    if interrupted.get() || Instant::now() >= deadline {
        state.borrow_mut().report.timed_out = true;
    }
    drop(context);
    drop(runtime);
    Ok(())
}

/// Runs scripts the page inserted itself, in insertion order.
fn run_pending(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>, deadline: &Instant) {
    loop {
        if Instant::now() >= *deadline {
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
    let (source, handle) = {
        let mut st = state.borrow_mut();
        if !st.executed.insert(script) {
            return;
        }
        let kind = script_kind(&st.doc, script);
        let source = match kind {
            ScriptKind::Skip => None,
            ScriptKind::Inline => Some(st.doc.text_content(script)),
            ScriptKind::External(src) => {
                let resolved = st
                    .doc
                    .base_url()
                    .and_then(|b| b.join(&src).ok())
                    .or_else(|| Url::parse(&src).ok());
                match resolved.map(|url| (st.load(&url), url)) {
                    Some((Ok((status, body)), _)) if status < 400 => Some(body),
                    Some((Ok((status, _)), url)) => {
                        st.error(format!("script {url} failed with HTTP {status}"));
                        None
                    }
                    Some((Err(err), url)) => {
                        st.error(format!("script {url} failed to load: {err}"));
                        None
                    }
                    None => {
                        st.error(format!("script src `{src}` is not a valid URL"));
                        None
                    }
                }
            }
        };
        let handle = st.handle(script);
        match source {
            Some(source) => {
                st.report.scripts_run += 1;
                (source, handle)
            }
            None => {
                st.report.scripts_skipped += 1;
                return;
            }
        }
    };

    call_hook(ctx, state, "__feathr_currentScript", (handle,));
    // Classic scripts run in sloppy mode in browsers; rquickjs defaults to
    // strict, which breaks ordinary page code (e.g. assigning read-only props).
    let mut options = rquickjs::context::EvalOptions::default();
    options.strict = false;
    options.filename = Some(format!("script-{handle}.js"));
    if let Err(err) = ctx.eval_with_options::<(), _>(source, options).catch(ctx) {
        state.borrow_mut().error(err.to_string());
    }
    call_hook(ctx, state, "__feathr_currentScript", (0u32,));
    drain(ctx, state);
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
