//! Sandboxed JavaScript for Headless Chicken, powered by QuickJS.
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
//! Every run is bounded: memory limit, stack limit, time budget
//! (enforced inside the interpreter, so `while (true) {}` is stopped),
//! timer count, virtual-time horizon, number of network loads and size of the
//! document.

mod bindings;
mod budget;
mod crypto;
mod gl;
mod inspect;
mod modules;
mod prelude_cache;
mod script_cache;
mod wasm;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use headless_chicken_dom::{Change, Document, Geometry, Limits, MAX_DOM_BYTES, NodeId};
use rquickjs::{CatchResultExt, Context, Function, IntoJs, Persistent, Runtime, TypedArray, Value};
use serde::{Deserialize, Serialize};
use url::Url;

use budget::Budget;
pub use inspect::Inspector;
pub use script_cache::ScriptCache;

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
    /// Whether `load` would answer without waiting for a download that was
    /// started before.
    fn is_here(&self, _url: &Url) -> bool {
        true
    }

    /// Fetches `url` and returns its status and body as text.
    fn load(&mut self, url: &Url) -> Result<(u16, String), String>;

    /// Told about scripts the page will need soon, so their downloads can
    /// start before [`load`](Self::load) asks for each in turn.
    fn prefetch(&mut self, _urls: &[Url]) {}

    /// Starts loading a page `fetch` in the background. Return `false` (the
    /// default) to have it loaded with [`load`](Self::load) instead.
    fn start(&mut self, _id: u32, _request: &PageRequest) -> bool {
        false
    }

    /// Called when a page kept open gets a new action, whose downloads count
    /// against a fresh allowance.
    fn renew(&mut self) {}

    /// Waits up to `timeout` for a request accepted by
    /// [`start`](Self::start) to finish, in whatever order they do.
    fn next(&mut self, _timeout: Duration) -> Option<(u32, PageEvent)> {
        None
    }

    /// Starts opening a WebSocket (`ws`, `wss`) or an event stream (`http`,
    /// `https`). What happens to it is reported by [`next`](Self::next),
    /// from [`PageEvent::Open`] to [`PageEvent::Closed`]. Returns `false`
    /// (the default) when that is not possible.
    fn connect(&mut self, _id: u32, _url: &Url, _protocols: Vec<String>) -> bool {
        false
    }

    /// Sends a message over a connection, or closes it.
    fn say(&mut self, _id: u32, _said: PageEvent) {}

    /// The layout of the page, for scripts that ask where things are and how
    /// they look. Called once, the first time one does. `None` (the default)
    /// makes every element look as if it had no box.
    fn layout(&mut self, _viewport: Viewport) -> Option<Box<dyn PageLayout>> {
        None
    }

    /// What draws on the canvases of the page. Called once, the first time
    /// a script draws. `None` (the default) leaves every picture blank.
    fn painter(&mut self) -> Option<Box<dyn Painter>> {
        None
    }

    /// What `document.cookie` shows, or `None` (the default) when this
    /// loader keeps no cookies.
    fn cookies(&mut self) -> Option<String> {
        None
    }

    /// Stores what a script assigned to `document.cookie`. Returns `false`
    /// (the default) when this loader keeps no cookies.
    fn set_cookie(&mut self, _cookie: &str) -> bool {
        false
    }

    /// Aborts any in-flight requests started by [`start`](Self::start) after
    /// waiting for them timed out, so stale completions cannot arrive later.
    fn cancel_pending(&mut self) {}
}

/// A `fetch` or `XMLHttpRequest` made by the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    /// Absolute URL.
    pub url: Url,
    /// The method, in upper case.
    pub method: String,
    /// Headers the page set, without those pages may not set.
    pub headers: Vec<(String, String)>,
    /// What to send.
    pub body: Option<Vec<u8>>,
    /// Which cookies go along.
    pub credentials: Credentials,
    /// What the file is for.
    pub purpose: Purpose,
}

/// What a page wants a file for. Scripts can only read what they fetch; the
/// others may come from any site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A script asked for it.
    Fetch,
    /// An image to show.
    Image,
    /// A stylesheet of a link.
    Stylesheet,
    /// Another file of a link.
    Link,
}

/// Which cookies a [`PageRequest`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials {
    /// None.
    Omit,
    /// Those of the page's own origin.
    SameOrigin,
    /// Those of any origin that allows it.
    Include,
}

/// The answer to a [`PageRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageResponse {
    /// HTTP status.
    pub status: u16,
    /// The body.
    pub body: Vec<u8>,
    /// Response headers, with lower-case names.
    pub headers: Vec<(String, String)>,
    /// Where the answer came from, after redirects.
    pub url: Option<Url>,
}

/// News about a request or connection of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent {
    /// A [`PageRequest`] was answered, or why it was not.
    Answer(Result<PageResponse, String>),
    /// A connection is open. For WebSockets, with the chosen protocol.
    Open(String),
    /// A text message, or a piece of an event stream.
    Text(String),
    /// A binary message.
    Bytes(Vec<u8>),
    /// A connection ended.
    Closed {
        /// WebSocket close code; 1006 when it broke.
        code: u16,
        /// Why.
        reason: String,
    },
}

impl PageEvent {
    fn broken(reason: impl Into<String>) -> Self {
        Self::Closed {
            code: 1006,
            reason: reason.into(),
        }
    }
}

/// Response headers pages never see.
fn hidden_header(name: &str) -> bool {
    matches!(name, "set-cookie" | "set-cookie2")
}

/// The layout of a page that scripts are changing. An answer that would take
/// longer than `patience` is given up.
pub trait PageLayout {
    /// Follows changes of the document. Returns whether
    /// [`load`](Self::load) should run before anything is asked.
    fn apply(&mut self, changes: Vec<Change>, patience: Duration) -> bool;
    /// Loads the stylesheets the page needs now.
    fn load(&mut self, patience: Duration);
    /// Where an element is, if it has a box.
    fn geometry(&mut self, id: NodeId, patience: Duration) -> Option<Geometry>;
    /// The value of a CSS property as `getComputedStyle` gives it.
    fn style(&mut self, id: NodeId, property: String, patience: Duration) -> Option<String>;
    /// The topmost element at a point of the viewport.
    fn element_at(&mut self, x: f64, y: f64, patience: Duration) -> Option<NodeId>;
    /// Scrolls an element, or the page if it is the root element.
    fn scroll(&mut self, id: NodeId, x: f64, y: f64, patience: Duration);
    /// Whether a condition as in `@supports` holds.
    fn supports(&mut self, condition: String, patience: Duration) -> bool;
}

/// The size of a text: its width, then how far its letters and its font reach
/// above and below the baseline.
pub type TextExtent = [f64; 5];

/// Draws the pictures of a page. A picture is known by a number.
pub trait Painter {
    /// A CSS color as red, green, blue and opacity.
    fn color(&mut self, css: &str) -> Option<[u8; 4]>;
    /// An empty picture, unless it would be too large.
    fn make(&mut self, width: u32, height: u32) -> Option<u32>;
    /// Takes an image file. Gives the picture, its width and its height.
    fn decode(&mut self, file: Vec<u8>) -> Option<(u32, u32, u32)>;
    /// Lets go of a picture.
    fn discard(&mut self, id: u32);
    /// Runs drawing commands until `deadline`. Returns whether it ran all.
    fn draw(&mut self, id: u32, commands: &[f64], texts: &[String], deadline: Instant) -> bool;
    /// How large a text is in a CSS `font`.
    fn measure(&mut self, font: &str, text: &str) -> TextExtent;
    /// Red, green, blue and opacity of the pixels of a part of a picture.
    fn read(&mut self, id: u32, x: i32, y: i32, width: u32, height: u32) -> Option<Vec<u8>>;
    /// Replaces pixels, given in rows of `width`.
    fn write(&mut self, id: u32, x: i32, y: i32, width: u32, pixels: Vec<u8>);
    /// The picture as a file of a MIME type, or another type if it must be.
    fn encode(&mut self, id: u32, kind: &str, quality: f64) -> Option<(&'static str, Vec<u8>)>;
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
    /// Processor time all scripts, events and timers may use together.
    ///
    /// Waiting for the network does not count; see `network_budget`. When
    /// the computer is busy with other work, a run may take up to three times
    /// as long on the clock.
    pub time_budget: Duration,
    /// Total time one load or action may spend waiting for the network.
    /// Later requests fail once it is used up.
    pub network_budget: Duration,
    /// How long to wait for the next answer when a page has nothing else to
    /// do. Requests still unanswered then fail, as if the connection was
    /// lost. Waiting for a selector uses the whole `network_budget` instead.
    pub request_patience: Duration,
    /// How far the virtual clock may advance while running timers.
    pub virtual_horizon: Duration,
    /// Maximum timer callbacks executed.
    pub max_timers: usize,
    /// Maximum network loads (external scripts + fetch/XHR).
    pub max_loads: usize,
    /// `navigator.userAgent`.
    pub user_agent: String,
    /// The screen scripts see.
    pub viewport: Viewport,
    /// Ends the run early once another thread sets it to `true`, for when
    /// nobody waits for the page any more.
    pub stop: Option<Arc<AtomicBool>>,
    /// Where pages share compiled scripts, if they should.
    pub scripts: Option<ScriptCache>,
}

impl JsConfig {
    fn stopped(&self) -> bool {
        is_set(self.stop.as_ref())
    }
}

fn is_set(stop: Option<&Arc<AtomicBool>>) -> bool {
    stop.is_some_and(|stop| stop.load(Ordering::Relaxed))
}

impl Default for JsConfig {
    fn default() -> Self {
        Self {
            memory_limit: 64 * 1024 * 1024,
            max_stack: 512 * 1024,
            time_budget: Duration::from_secs(3),
            network_budget: Duration::from_secs(30),
            request_patience: Duration::from_secs(10),
            virtual_horizon: Duration::from_secs(10),
            max_timers: 10_000,
            max_loads: 256,
            user_agent: concat!(
                "Mozilla/5.0 (compatible; HeadlessChicken/",
                env!("CARGO_PKG_VERSION"),
                ")"
            )
            .to_owned(),
            viewport: Viewport::default(),
            stop: None,
            scripts: None,
        }
    }
}

/// The screen scripts see (`innerWidth`, `matchMedia`, touch support, …).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
    /// `devicePixelRatio`.
    pub pixel_ratio: f32,
    /// A phone: touch input and no hovering.
    pub mobile: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            pixel_ratio: 1.0,
            mobile: false,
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

/// How much of a document is laid out for scripts: as deep as browsers nest
/// elements, and more nodes than any real page has.
const LAID_OUT: Limits = Limits {
    depth: 512,
    nodes: 100_000,
    text: usize::MAX,
};

/// Longest wait for stylesheets when a script first asks for the layout.
const LAYOUT_PATIENCE: Duration = Duration::from_secs(5);

/// Bytes of all WebAssembly modules of a page.
pub(crate) const MAX_WASM: usize = 64 << 20;

/// Elements whose ids scripts can use as variables.
const MAX_NAMES: usize = 1000;

/// Images scripts can load on one page.
const MAX_IMAGES: usize = 200;

/// Most WebSockets and event streams a page may have open.
const MAX_CONNECTIONS: usize = 32;

/// A page with nothing left to do but listen to an open connection counts as
/// loaded once that was silent for this long,
const QUIET: Duration = Duration::from_millis(250);

/// or after this long.
const LISTENING: Duration = Duration::from_secs(3);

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
    /// True when the time budget stopped execution.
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
/// Longest console line or error message kept, in bytes.
const MAX_MESSAGE_BYTES: usize = 2048;

/// A copy of `text` cut to [`MAX_MESSAGE_BYTES`]. Shortening the string
/// itself would keep all of its memory.
fn clip(text: &str) -> String {
    if text.len() <= MAX_MESSAGE_BYTES {
        return text.to_owned();
    }
    let mut cut = MAX_MESSAGE_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &text[..cut])
}

/// The external scripts a page will run or asks to preload, so a caller can
/// start downloading them, all at once, before the engine asks for each in
/// turn.
pub fn script_urls(doc: &Document) -> Vec<Url> {
    let preloads = doc.elements_by_tag("link").into_iter().filter_map(|id| {
        let rel = doc.attribute(id, "rel")?;
        let script = rel.eq_ignore_ascii_case("modulepreload")
            || (rel.eq_ignore_ascii_case("preload") && doc.attribute(id, "as") == Some("script"));
        let href = doc.attribute(id, "href").filter(|_| script)?;
        doc.base_url()?.join(href).ok()
    });
    doc.elements_by_tag("script")
        .into_iter()
        .filter_map(|id| script_url(doc, id))
        .chain(preloads)
        .collect()
}

fn script_url(doc: &Document, id: NodeId) -> Option<Url> {
    match script_kind(doc, id) {
        ScriptKind::External(src) | ScriptKind::ExternalModule(src) => match doc.base_url() {
            Some(base) => base.join(&src).ok(),
            None => Url::parse(&src).ok(),
        },
        _ => None,
    }
}

/// True when the document contains at least one script Headless Chicken would run.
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
    // Headless Chicken runs modules, so like any modern browser it skips the legacy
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
    ids: Vec<u32>,
    pub(crate) report: JsReport,
    pub(crate) loader: Box<dyn ResourceLoader>,
    pub(crate) loads_left: usize,
    pub(crate) pending_scripts: Vec<NodeId>,
    pub(crate) executed: std::collections::HashSet<NodeId>,
    /// Read when a module first needs it.
    imports: Option<modules::ImportMap>,
    pub(crate) started: Instant,
    /// How much of the time since `started` the page's clock shows already,
    /// in milliseconds. Zero unless the clock follows real time.
    pub(crate) clock_base: f64,
    /// Who watches and drives this page, for [`JsPage::inspected`].
    inspector: Option<Box<dyn Inspector>>,
    pub(crate) user_agent: String,
    pub(crate) viewport: Viewport,
    deadline: Rc<Budget>,
    stop: Option<Arc<AtomicBool>>,
    /// Compiled scripts, and the limits on memory and stack for making more.
    scripts: Option<(ScriptCache, usize, usize)>,
    network_left: Duration,
    /// Longest wait for the next answer.
    patience: Duration,
    /// Stop running timers once this many have run.
    timer_limit: usize,
    next_fetch: u32,
    /// Requests the loader is working on.
    in_flight: Vec<u32>,
    /// WebSockets and event streams, open or about to be.
    connections: Vec<u32>,
    /// News the page has not been told about.
    fetched: VecDeque<(u32, PageEvent)>,
    /// Set when a promise was rejected without a handler.
    rejections: Rc<Cell<bool>>,
    /// Made when a script first needs it; `Some(None)` if there is none.
    layout: Option<Option<Box<dyn PageLayout>>>,
    /// Like `layout`.
    painter: Option<Option<Box<dyn Painter>>>,
    /// WebAssembly modules.
    pub(crate) wasm: HashMap<u32, wasm::Module>,
    /// Global objects for workers that scripts wait for.
    pub(crate) realms_wanted: usize,
    /// Ids that are global variables already.
    named: std::collections::HashSet<String>,
    /// Requests for images.
    images: Vec<u32>,
    /// Requests for files of links.
    link_files: Vec<u32>,
    /// Images and files of links the page may still load.
    pub(crate) images_left: usize,
    /// Conditions scripts asked about; the answers never change.
    supported: HashMap<String, bool>,
}

/// The contents of a `data:` URL, which needs no loader.
fn embedded(url: &Url) -> Result<PageResponse, String> {
    let data = data_url::DataUrl::process(url.as_str()).map_err(|err| err.to_string())?;
    let (body, _) = data.decode_to_vec().map_err(|err| err.to_string())?;
    Ok(PageResponse {
        status: 200,
        headers: vec![
            ("content-type".into(), data.mime_type().to_string()),
            ("content-length".into(), body.len().to_string()),
        ],
        body,
        url: Some(url.clone()),
    })
}

/// Request headers a page may not set itself (a subset of the Fetch
/// standard's forbidden names plus credentials).
fn forbidden_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("sec-")
        || name.starts_with("proxy-")
        || matches!(
            name.as_str(),
            "accept-encoding"
                | "connection"
                | "content-length"
                | "cookie"
                | "expect"
                | "host"
                | "keep-alive"
                | "origin"
                | "referer"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "user-agent"
                | "via"
        )
}

impl State {
    fn new(
        doc: Document,
        loader: Box<dyn ResourceLoader>,
        config: &JsConfig,
        deadline: Rc<Budget>,
    ) -> Self {
        Self {
            doc,
            handles: Vec::new(),
            ids: Vec::new(),
            report: JsReport::default(),
            loader,
            loads_left: config.max_loads,
            pending_scripts: Vec::new(),
            executed: std::collections::HashSet::new(),
            imports: None,
            started: Instant::now(),
            clock_base: 0.0,
            inspector: None,
            user_agent: config.user_agent.clone(),
            viewport: config.viewport,
            deadline,
            stop: config.stop.clone(),
            scripts: config
                .scripts
                .clone()
                .map(|scripts| (scripts, config.memory_limit, config.max_stack)),
            network_left: config.network_budget,
            patience: config.request_patience,
            timer_limit: config.max_timers,
            next_fetch: 0,
            in_flight: Vec::new(),
            connections: Vec::new(),
            fetched: VecDeque::new(),
            rejections: Rc::new(Cell::new(false)),
            layout: None,
            painter: None,
            wasm: HashMap::new(),
            realms_wanted: 0,
            named: std::collections::HashSet::new(),
            images: Vec::new(),
            link_files: Vec::new(),
            images_left: MAX_IMAGES,
            supported: HashMap::new(),
        }
    }

    /// Starts downloading what a module is about to import.
    fn prefetch_imports(&mut self, source: &str, base: &Url) {
        let urls = modules::imported(source, base, self.loads_left);
        if !urls.is_empty() {
            self.loader.prefetch(&urls);
        }
    }

    fn import_map(&mut self) -> &modules::ImportMap {
        self.imports
            .get_or_insert_with(|| modules::ImportMap::of(&self.doc))
    }

    fn expired(&self) -> bool {
        is_set(self.stop.as_ref()) || self.deadline.is_used_up()
    }

    /// Runs `wait`, which blocks on the network, without charging the page's
    /// script budget for it.
    fn off_the_clock<T>(&mut self, wait: impl FnOnce(&mut Self) -> T) -> T {
        let started = Instant::now();
        let result = wait(self);
        let waited = started.elapsed();
        self.network_left = self.network_left.saturating_sub(waited);
        self.deadline.extend(waited);
        result
    }

    /// Asks the layout, once it knows every change of the document.
    pub(crate) fn layout<T>(
        &mut self,
        ask: impl FnOnce(&mut dyn PageLayout, Duration) -> T,
    ) -> Option<T> {
        if self.layout.is_none() {
            let made = self.loader.layout(self.viewport);
            if made.is_some() {
                self.doc.watch(LAID_OUT);
            }
            self.layout = Some(made);
        }
        let mut layout = self.layout.take().flatten()?;
        let changes = self.doc.take_changes();
        if !changes.is_empty() && layout.apply(changes, self.time_left()) {
            let patience = self.network_left.min(LAYOUT_PATIENCE);
            self.off_the_clock(|_| layout.load(patience));
        }
        let answer = ask(&mut *layout, self.time_left());
        self.layout = Some(Some(layout));
        Some(answer)
    }

    /// Asks the painter. The default without one.
    pub(crate) fn paint<T: Default>(
        &mut self,
        ask: impl FnOnce(&mut dyn Painter, Instant) -> T,
    ) -> T {
        let deadline = self.deadline.deadline();
        let painter = self.painter.get_or_insert_with(|| self.loader.painter());
        painter
            .as_deref_mut()
            .map_or_else(T::default, |painter| ask(painter, deadline))
    }

    pub(crate) fn paints(&self) -> bool {
        !matches!(self.painter, Some(None))
    }

    /// Ids of elements a script mentions, which are variables for it.
    fn names_in(&mut self, source: &str) -> Vec<String> {
        // Libraries and bundles don't count on them.
        if source.len() > 64 * 1024 {
            return Vec::new();
        }
        let root = self.doc.document_id();
        let with_id = self.doc.query(root, "[id]", false).unwrap_or_default();
        let mut names = Vec::new();
        for id in with_id.into_iter().take(MAX_NAMES) {
            let Some(name) = self.doc.attribute(id, "id") else {
                continue;
            };
            let letter = |c: char| c.is_ascii_alphabetic() || c == '_' || c == '$';
            let fits = name.len() <= 64
                && name.starts_with(letter)
                && name.chars().all(|c| letter(c) || c.is_ascii_digit());
            if fits && !self.named.contains(name) && source.contains(name) {
                self.named.insert(name.to_owned());
                names.push(name.to_owned());
            }
        }
        names
    }

    /// Starts loading an image. The page hears of it through
    /// `__headless_chicken_pictured`.
    pub(crate) fn start_image(&mut self, raw: &str) -> u32 {
        let id = self.start_file(raw, Purpose::Image);
        self.images.push(id);
        id
    }

    /// Starts loading the file of a link. The page only hears whether that
    /// worked, through `__headless_chicken_arrived`.
    pub(crate) fn start_link(&mut self, raw: &str, style: bool) -> u32 {
        let purpose = if style {
            Purpose::Stylesheet
        } else {
            Purpose::Link
        };
        let id = self.start_file(raw, purpose);
        self.link_files.push(id);
        id
    }

    fn start_file(&mut self, raw: &str, purpose: Purpose) -> u32 {
        let url = self.resolve(raw);
        // These must not use up what scripts need.
        let loads = std::mem::replace(&mut self.loads_left, self.images_left);
        let id = self.start_fetch(url, raw, |url| PageRequest {
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            credentials: Credentials::SameOrigin,
            purpose,
        });
        self.images_left = std::mem::replace(&mut self.loads_left, loads);
        id
    }

    fn time_left(&self) -> Duration {
        self.deadline
            .deadline()
            .saturating_duration_since(Instant::now())
    }

    pub(crate) fn supports(&mut self, condition: String) -> bool {
        if let Some(&known) = self.supported.get(&condition) {
            return known;
        }
        let asked = condition.clone();
        let answer = self
            .layout(|layout, patience| layout.supports(asked, patience))
            .unwrap_or(true);
        if self.supported.len() < 1024 {
            self.supported.insert(condition, answer);
        }
        answer
    }

    /// An address used by the page.
    pub(crate) fn resolve(&self, address: &str) -> Option<Url> {
        let base = self.doc.base_url();
        base.and_then(|b| b.join(address).ok())
            .or_else(|| Url::parse(address).ok())
    }

    /// Starts a page request; its result is delivered by [`deliver`].
    pub(crate) fn start_fetch(
        &mut self,
        url: Option<Url>,
        raw: &str,
        request: impl FnOnce(Url) -> PageRequest,
    ) -> u32 {
        self.next_fetch += 1;
        let id = self.next_fetch;
        let Some(url) = url else {
            self.finish_fetch(id, Err(format!("{raw}: invalid URL")));
            return id;
        };
        if url.scheme() == "data" {
            let result = embedded(&url).map_err(|err| format!("data: URL: {err}"));
            self.finish_fetch(id, result);
            return id;
        }
        if self.loads_left == 0 || self.network_left.is_zero() {
            self.finish_fetch(id, Err(format!("{url}: load limit reached")));
            return id;
        }
        let mut request = request(url);
        request.headers.retain(|(name, _)| !forbidden_header(name));
        self.loads_left -= 1;
        self.report.network_loads += 1;
        if self.loader.start(id, &request) {
            self.in_flight.push(id);
        } else if request.method == "GET" {
            let result = self
                .off_the_clock(|st| st.loader.load(&request.url))
                .map(|(status, body)| PageResponse {
                    status,
                    body: body.into_bytes(),
                    headers: Vec::new(),
                    url: None,
                })
                .map_err(|err| format!("{}: {err}", request.url));
            self.finish_fetch(id, result);
        } else {
            let problem = format!("{}: {} is not supported", request.url, request.method);
            self.finish_fetch(id, Err(problem));
        }
        id
    }

    fn finish_fetch(&mut self, id: u32, result: Result<PageResponse, String>) {
        if let Err(err) = &result {
            self.console("warn", &format!("fetch failed: {err}"));
        }
        self.fetched.push_back((id, PageEvent::Answer(result)));
    }

    /// Opens a WebSocket or an event stream for the page.
    pub(crate) fn connect(&mut self, url: Option<Url>, protocols: Vec<String>) -> u32 {
        self.next_fetch += 1;
        let id = self.next_fetch;
        let problem = match url {
            None => "invalid address",
            Some(_) if self.loads_left == 0 || self.connections.len() >= MAX_CONNECTIONS => {
                "too many connections"
            }
            Some(url) if self.loader.connect(id, &url, protocols) => {
                self.loads_left -= 1;
                self.report.network_loads += 1;
                self.in_flight.push(id);
                self.connections.push(id);
                return id;
            }
            Some(_) => "not available",
        };
        self.fetched.push_back((id, PageEvent::broken(problem)));
        id
    }

    pub(crate) fn say(&mut self, id: u32, said: PageEvent) {
        if self.connections.contains(&id) {
            self.loader.say(id, said);
        }
    }

    /// Waits up to `budget` for news from the loader.
    fn listen(&mut self, budget: Duration) -> bool {
        let Some((id, event)) = self.off_the_clock(|st| st.loader.next(budget)) else {
            return false;
        };
        self.in_flight.retain(|&waiting| waiting != id);
        match event {
            PageEvent::Answer(result) => self.finish_fetch(id, result),
            event => {
                if matches!(event, PageEvent::Closed { .. }) {
                    self.connections.retain(|&open| open != id);
                }
                self.fetched.push_back((id, event));
            }
        }
        true
    }

    /// The next piece of news, waiting for one if requests are in flight.
    fn next_fetched(&mut self) -> Option<(u32, PageEvent)> {
        if self.fetched.is_empty() && !self.in_flight.is_empty() {
            let budget = self.network_left.min(self.patience);
            if !self.listen(budget) {
                self.loader.cancel_pending();
                let given_up = std::mem::take(&mut self.in_flight);
                self.error(format!(
                    "gave up waiting for {} of the page's requests",
                    given_up.len()
                ));
                // The page hears that they failed, so it can show what
                // it has instead of waiting forever.
                for id in given_up {
                    let event = if self.connections.contains(&id) {
                        self.connections.retain(|&open| open != id);
                        PageEvent::broken("no answer")
                    } else {
                        PageEvent::Answer(Err("no answer".into()))
                    };
                    self.fetched.push_back((id, event));
                }
            }
        }
        self.fetched.pop_front()
    }

    pub(crate) fn handle(&mut self, id: NodeId) -> u32 {
        let at = id.index();
        if self.ids.len() <= at {
            self.ids.resize((at + 1).next_power_of_two(), 0);
        }
        if self.ids[at] == 0 {
            self.handles.push(id);
            self.ids[at] = self.handles.len() as u32;
        }
        self.ids[at]
    }

    pub(crate) fn node(&self, h: u32) -> Option<NodeId> {
        self.handles.get((h as usize).checked_sub(1)?).copied()
    }

    pub(crate) fn console(&mut self, level: &str, text: &str) {
        if let Some(inspector) = &mut self.inspector {
            return inspector.log(level, text);
        }
        if self.report.console.len() < MAX_CONSOLE_LINES {
            self.report.console.push(ConsoleLine {
                level: clip(level),
                text: clip(text),
            });
        }
    }

    pub(crate) fn error(&mut self, message: String) {
        if let Some(inspector) = &mut self.inspector {
            return inspector.log("error", &message);
        }
        if self.report.errors.len() < MAX_ERRORS {
            self.report.errors.push(clip(&message));
        }
    }

    /// Whether the document can grow by `bytes`. The engine's memory limit
    /// does not cover the document, which lives outside its heap.
    pub(crate) fn has_room(&self, bytes: usize) -> bool {
        self.doc.memory_used().saturating_add(bytes) <= MAX_DOM_BYTES
    }

    /// Queues a script the page inserted, and starts downloading it: pages
    /// often insert several at once.
    pub(crate) fn queue_script(&mut self, script: NodeId) {
        self.pending_scripts.push(script);
        if self.pending_scripts.len() <= self.loads_left
            && !self.executed.contains(&script)
            && let Some(url) = script_url(&self.doc, script)
        {
            self.loader.prefetch(&[url]);
        }
    }

    pub(crate) fn load(&mut self, url: &Url) -> Result<(u16, String), String> {
        if url.scheme() == "data" {
            return embedded(url).map(|file| {
                (
                    file.status,
                    String::from_utf8_lossy(&file.body).into_owned(),
                )
            });
        }
        if self.loads_left == 0 {
            return Err("load limit reached".into());
        }
        if self.network_left.is_zero() {
            return Err("network time budget used up".into());
        }
        self.loads_left -= 1;
        self.report.network_loads += 1;
        self.off_the_clock(|st| st.loader.load(url))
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

/// Like [`run_page`], but hands over the result before it takes the
/// interpreter apart, which can take as long as a small page's scripts.
pub fn run_page_then(
    doc: Document,
    loader: Box<dyn ResourceLoader>,
    config: &JsConfig,
    wait: &Wait,
    done: impl FnOnce(Document, JsReport),
) {
    match JsPage::load(doc, loader, config, wait) {
        Ok(page) => {
            let (doc, report) = {
                let mut state = page.state.borrow_mut();
                let mut report = std::mem::take(&mut state.report);
                report.elapsed_ms = ms(state.started.elapsed());
                (
                    std::mem::replace(&mut state.doc, Document::parse("", None)),
                    report,
                )
            };
            done(doc, report);
        }
        Err(failed) => done(failed.0, failed.1),
    }
}

/// What to do after a turn of the event loop.
enum Flow {
    Again,
    Stop,
    Found,
}

/// A page whose JavaScript keeps running between calls, so a caller can
/// click, type and wait on it like a user would.
///
/// Not `Send`: the interpreter lives on the thread that created it.
pub struct JsPage {
    // Field order is drop order: contexts must go before the runtime.
    /// Global objects of the page's workers.
    realms: RefCell<Vec<Context>>,
    /// Set for a page with an [`Inspector`].
    inspection: Option<inspect::Inspection>,
    context: Context,
    runtime: Runtime,
    state: Rc<RefCell<State>>,
    deadline: Rc<Budget>,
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
    /// The `target` of the link or form, such as `_blank`; empty without one.
    pub target: String,
}

/// Why an interaction failed.
#[derive(Debug, thiserror::Error)]
pub enum ActError {
    /// No element matched the selector.
    #[error("no element matches `{0}`")]
    NotFound(String),
    /// The selector is not valid CSS.
    #[error(transparent)]
    Selector(#[from] headless_chicken_dom::DomError),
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
        let deadline = Rc::new(Budget::new(config.time_budget));
        let state = State::new(doc, loader, config, Rc::clone(&deadline));
        let state = Rc::new(RefCell::new(state));
        let page = match Self::start(&state, config, deadline) {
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
        deadline: Rc<Budget>,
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
        let interrupted = Rc::new(Cell::new(false));
        let stop: Rc<dyn Fn() -> bool>;
        {
            let deadline = Rc::clone(&deadline);
            let interrupted = Rc::clone(&interrupted);
            let config = config.clone();
            stop = {
                let (deadline, config) = (Rc::clone(&deadline), config.clone());
                Rc::new(move || config.stopped() || deadline.is_used_up())
            };
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let stop = config.stopped() || deadline.is_used_up();
                if stop {
                    interrupted.set(true);
                }
                stop
            })));
        }
        {
            let rejections = Rc::clone(&state.borrow().rejections);
            runtime.set_host_promise_rejection_tracker(Some(Box::new(
                move |ctx, promise, reason, handled| {
                    if let Ok(hook) = ctx
                        .globals()
                        .get::<_, Function<'_>>("__headless_chicken_rejection")
                    {
                        rejections.set(true);
                        // Bookkeeping only; nothing to report if it fails.
                        let _ = hook.call::<_, ()>((promise, reason, handled));
                    }
                },
            )));
        }
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        context.with(|ctx| -> Result<(), String> {
            bindings::install(&ctx, Rc::clone(state), stop)
                .map_err(|e| format!("installing bindings: {e}"))?;
            prelude_cache::evaluate(&ctx, prelude_cache::Chunk::Prelude)
        })?;
        Ok(Self {
            realms: RefCell::default(),
            inspection: None,
            context,
            runtime,
            state: Rc::clone(state),
            deadline,
            interrupted,
            config: config.clone(),
        })
    }

    /// Parser-inserted scripts first, then modules and `defer` scripts.
    fn initial_scripts(&self) -> VecDeque<NodeId> {
        let st = self.state.borrow();
        let (now, later): (Vec<NodeId>, Vec<NodeId>) = st
            .doc
            .elements_by_tag("script")
            .into_iter()
            .partition(|&id| !script_kind(&st.doc, id).deferred(&st.doc, id));
        now.into_iter().chain(later).collect()
    }

    fn run_initial(&self, wait: &Wait) {
        let scripts = self.initial_scripts();
        self.context.with(|ctx| {
            for script in scripts {
                if self.state.borrow().expired() {
                    break;
                }
                run_script(&ctx, &self.state, script);
                run_pending(&ctx, &self.state);
            }
            if !self.state.borrow().expired() {
                call_hook(&ctx, &self.state, "__headless_chicken_lifecycle", ());
                drain(&ctx, &self.state);
                run_pending(&ctx, &self.state);
            }
        });
        let found = self.settle(wait);
        self.state.borrow_mut().report.wait_for_found = found;
        self.sync();
        self.note_timeout();
    }

    /// Runs timers as `wait` asks. Returns whether `wait_for` matched, or
    /// `None` without one.
    fn settle(&self, wait: &Wait) -> Option<bool> {
        let selector = wait.wait_for.as_deref();
        self.state.borrow_mut().patience = match selector {
            Some(_) => self.config.network_budget,
            None => self.config.request_patience,
        };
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
            while !self.state.borrow().expired() {
                self.make_realms();
                if !self.context.with(|ctx| deliver(&ctx, &self.state)) {
                    break;
                }
            }
            return None;
        }
        let now: f64 = self.context.with(|ctx| {
            ctx.globals()
                .get::<_, Function<'_>>("__headless_chicken_vnow")
                .and_then(|f| f.call(()))
                .unwrap_or(0.0)
        });
        let span = wait
            .wait_ms
            .map_or(self.config.virtual_horizon, Duration::from_millis)
            .min(MAX_WAIT);
        let horizon = now + span.as_millis() as f64;
        let mut listening = if selector.is_some() {
            self.config.network_budget
        } else {
            LISTENING
        };
        while !self.state.borrow().expired()
            && self.state.borrow().report.timers_run < self.state.borrow().timer_limit
        {
            self.make_realms();
            let flow = self.context.with(|ctx| {
                // The clock only moves once nothing is loading, so a page's own
                // request timeouts don't fire while the network is busy.
                let busy = {
                    let st = self.state.borrow();
                    !st.in_flight.is_empty() || !st.fetched.is_empty() || st.realms_wanted > 0
                };
                let until = if busy { -1.0 } else { horizon };
                let status: i32 = match ctx
                    .globals()
                    .get::<_, Function<'_>>("__headless_chicken_runNextTimer")
                {
                    Ok(f) => match f.call((until,)).catch(&ctx) {
                        Ok(code) => code,
                        Err(err) => {
                            self.state.borrow_mut().error(err.to_string());
                            1
                        }
                    },
                    Err(_) => 0,
                };
                if status != 1 {
                    if !busy && !self.overhear(&mut listening, selector.is_some()) {
                        return Flow::Stop;
                    }
                    deliver(&ctx, &self.state);
                    if found() == Some(true) {
                        return Flow::Found;
                    }
                    return Flow::Again;
                }
                self.state.borrow_mut().report.timers_run += 1;
                drain(&ctx, &self.state);
                run_pending(&ctx, &self.state);
                if found() == Some(true) {
                    return Flow::Found;
                }
                Flow::Again
            });
            match flow {
                Flow::Again => {}
                Flow::Stop => break,
                Flow::Found => return Some(true),
            }
        }
        found()
    }

    /// Makes the global objects scripts wait for. No other context may be in
    /// use meanwhile.
    fn make_realms(&self) {
        let wanted = std::mem::take(&mut self.state.borrow_mut().realms_wanted);
        for _ in 0..wanted {
            if let Err(err) = self.make_realm() {
                self.state
                    .borrow_mut()
                    .error(format!("starting a worker: {err}"));
            }
        }
    }

    fn make_realm(&self) -> Result<(), String> {
        let realm = Context::full(&self.runtime).map_err(|e| e.to_string())?;
        let global = realm.with(|ctx| -> Result<_, String> {
            bindings::install(&ctx, Rc::clone(&self.state), Rc::new(|| true))
                .map_err(|e| format!("installing bindings: {e}"))?;
            prelude_cache::evaluate(&ctx, prelude_cache::Chunk::Prelude)?;
            Ok(Persistent::save(&ctx, ctx.globals()))
        })?;
        self.context.with(|ctx| {
            if let Ok(global) = global.restore(&ctx) {
                call_hook(&ctx, &self.state, "__headless_chicken_realm", (global,));
                drain(&ctx, &self.state);
            }
        });
        self.realms.borrow_mut().push(realm);
        Ok(())
    }

    /// Waits a little for something to arrive over an open connection.
    /// Returns false when nothing did or `left` is used up.
    fn overhear(&self, left: &mut Duration, patient: bool) -> bool {
        let mut st = self.state.borrow_mut();
        if st.connections.is_empty() || left.is_zero() {
            return false;
        }
        let started = Instant::now();
        let heard = st.listen(if patient { *left } else { QUIET.min(*left) });
        *left = left.saturating_sub(started.elapsed());
        heard
    }

    /// Runs the timers a page gets to between two key presses: those due
    /// within a frame. Never waits for the network.
    fn run_short_timers(&self, ctx: &rquickjs::Ctx<'_>) {
        const FRAME_MS: f64 = 17.0;
        let globals = ctx.globals();
        let Ok(run_next) = globals.get::<_, Function<'_>>("__headless_chicken_runNextTimer") else {
            return;
        };
        let now: f64 = globals
            .get::<_, Function<'_>>("__headless_chicken_vnow")
            .and_then(|f| f.call(()))
            .unwrap_or(0.0);
        while !self.state.borrow().expired()
            && self.state.borrow().report.timers_run < self.state.borrow().timer_limit
        {
            let until = if self.state.borrow().in_flight.is_empty() {
                now + FRAME_MS
            } else {
                -1.0
            };
            match run_next.call::<_, i32>((until,)).catch(ctx) {
                Ok(1) => {}
                Ok(_) => return,
                Err(err) => self.state.borrow_mut().error(err.to_string()),
            }
            self.state.borrow_mut().report.timers_run += 1;
            drain(ctx, &self.state);
        }
    }

    /// Copies what only scripts see, such as typed text, into the document.
    fn sync(&self) {
        self.context.with(|ctx| {
            call_hook(&ctx, &self.state, "__headless_chicken_syncForms", ());
        });
    }

    fn note_timeout(&self) {
        if self.interrupted.get() || self.deadline.is_used_up() {
            self.state.borrow_mut().report.timed_out = true;
        }
    }

    /// Gives the next call a fresh time budget.
    fn renew_budget(&self) {
        self.interrupted.set(false);
        self.deadline.renew(self.config.time_budget);
        let mut st = self.state.borrow_mut();
        st.network_left = self.config.network_budget;
        st.loads_left = self.config.max_loads;
        st.loader.renew();
        st.timer_limit = st.report.timers_run + self.config.max_timers;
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
                .get::<_, Function<'_>>("__headless_chicken_act")
                .and_then(|f| f.call::<_, Function<'_>>((action, handle, arg)))
                .and_then(|advance| {
                    // Promise jobs run between events, as in a browser.
                    loop {
                        let pause: i32 = advance.call(())?;
                        if pause == 0 {
                            break;
                        }
                        drain(&ctx, &self.state);
                        if pause == 2 {
                            self.run_short_timers(&ctx);
                        }
                    }
                    Ok(())
                })
                .catch(&ctx)
                .map_err(|e| ActError::Script(e.to_string()));
            drain(&ctx, &self.state);
            run_pending(&ctx, &self.state);
            result
        });
        self.settle(&Wait::default());
        self.sync();
        self.note_timeout();
        result
    }

    /// Keeps the page running as `wait` asks (`wait_for` a selector, or
    /// `wait_ms` of virtual time). Returns whether `wait_for` matched.
    pub fn wait(&mut self, wait: &Wait) -> Option<bool> {
        self.renew_budget();
        let found = self.settle(wait);
        self.sync();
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
        let value = self.context.with(|ctx| {
            let mut options = rquickjs::context::EvalOptions::default();
            options.strict = false;
            options.filename = Some("eval.js".to_owned());
            let value = ctx
                .eval_with_options::<Value<'_>, _>(source, options)
                .catch(&ctx)
                .map_err(|e| ActError::Script(e.to_string()));
            drain(&ctx, &self.state);
            run_pending(&ctx, &self.state);
            value.map(|value| {
                let waits = value
                    .as_promise()
                    .is_some_and(|p| p.state() == rquickjs::promise::PromiseState::Pending);
                (Persistent::save(&ctx, value), waits)
            })
        });
        if matches!(value, Ok((_, true))) {
            self.settle(&Wait::default());
        }
        self.sync();
        let result = self.context.with(|ctx| {
            let mut value = value?
                .0
                .restore(&ctx)
                .map_err(|e| ActError::Script(e.to_string()))?;
            if let Some(promise) = value.as_promise().cloned() {
                value = match promise.result::<Value<'_>>() {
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
                .get::<_, Function<'_>>("__headless_chicken_takeNavigation")
                .and_then(|f| f.call::<_, Option<Vec<String>>>(()))
                .ok()
                .flatten()
        });
        let mut raw = raw?.into_iter();
        let (url, method, body) = (raw.next()?, raw.next()?, raw.next()?);
        let target = raw.next().unwrap_or_default();
        let form = (method == "POST").then_some(body);
        let url = Url::parse(&url).ok()?;
        matches!(url.scheme(), "http" | "https").then_some(Navigation { url, form, target })
    }

    /// Stops the page and returns its document and report.
    pub fn finish(self) -> (Document, JsReport) {
        let Self {
            realms,
            inspection,
            context,
            runtime,
            state,
            ..
        } = self;
        drop(realms);
        drop(inspection);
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
        headless_chicken_dom::push_words(&mut out, s);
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
fn run_pending(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>) {
    loop {
        if state.borrow().expired() {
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
                Some((url, source)) => {
                    st.prefetch_imports(&source, &url);
                    (Some(source), Some(url.to_string()))
                }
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

    let name_of = inspect::script_name(state, script);
    // `document.currentScript` is null while a module runs.
    let classic = module.is_none();
    if classic {
        call_hook(ctx, state, "__headless_chicken_currentScript", (handle,));
        let names = state.borrow_mut().names_in(&source);
        if !names.is_empty() {
            call_hook(ctx, state, "__headless_chicken_names", (names,));
        }
    }
    let result = match module {
        // Declaring a module loads its imports through `modules::Loader`,
        // so no borrow of the state may be held here.
        Some(name) => modules::declare(ctx, state, &name, source)
            .and_then(|module| {
                module.meta()?.set("url", name)?;
                module.eval()
            })
            .catch(ctx)
            .map(|(_, promise)| Some(promise)),
        None => {
            // Classic scripts run in sloppy mode in browsers; rquickjs
            // defaults to strict, which breaks ordinary page code (e.g.
            // assigning read-only props).
            let name = name_of.unwrap_or_else(|| format!("script-{handle}.js"));
            let compiled = compiled(state, prelude_cache::Kind::Classic, &source, &name);
            let mut options = rquickjs::context::EvalOptions::default();
            options.strict = false;
            options.filename = Some(name);
            match compiled {
                Some(code) => code.run(ctx),
                None => ctx.eval_with_options::<(), _>(source, options),
            }
            .catch(ctx)
            .map(|()| None)
        }
    };
    // Like browsers, a script's promise jobs still see it as the current
    // one; bundlers rely on that to find their own URL.
    drain(ctx, state);
    if classic {
        call_hook(ctx, state, "__headless_chicken_currentScript", (0u32,));
    }
    match result {
        Ok(Some(promise)) => {
            if let Some(Err(err)) = promise.result::<()>().map(|r| r.catch(ctx)) {
                inspect::uncaught(ctx, state, err);
            }
        }
        Ok(None) => {}
        Err(err) => inspect::uncaught(ctx, state, err),
    }
}

/// A script from the cache of compiled ones.
fn compiled(
    state: &Rc<RefCell<State>>,
    kind: prelude_cache::Kind,
    source: &str,
    name: &str,
) -> Option<Arc<prelude_cache::Compiled>> {
    let st = state.borrow();
    let (scripts, memory, stack) = st.scripts.as_ref()?;
    scripts.compiled(kind, source, name, || {
        let (deadline, stop) = (Rc::clone(&st.deadline), st.stop.clone());
        prelude_cache::Limits {
            memory: *memory,
            stack: *stack,
            stop: Rc::new(move || is_set(stop.as_ref()) || deadline.is_used_up()),
        }
    })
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

/// Text when it is, and bytes otherwise.
fn body_value<'js>(ctx: &rquickjs::Ctx<'js>, body: Vec<u8>) -> rquickjs::Result<Value<'js>> {
    match String::from_utf8(body) {
        Ok(text) => text.into_js(ctx),
        Err(bytes) => {
            TypedArray::<u8>::new(ctx.clone(), bytes.into_bytes()).map(TypedArray::into_value)
        }
    }
}

/// Calls the page's callbacks for one [`PageEvent`].
fn hand_over(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>, id: u32, event: PageEvent) {
    const HEARD: &str = "__headless_chicken_heard";
    match event {
        PageEvent::Answer(result) if state.borrow().images.contains(&id) => {
            let mut st = state.borrow_mut();
            st.images.retain(|&image| image != id);
            let file = result.ok().filter(|answer| answer.status < 400);
            let picture = file.and_then(|file| st.paint(|painter, _| painter.decode(file.body)));
            drop(st);
            let picture = picture.map(|(id, width, height)| vec![id, width, height]);
            call_hook(ctx, state, "__headless_chicken_pictured", (id, picture));
        }
        PageEvent::Answer(result) if state.borrow().link_files.contains(&id) => {
            state.borrow_mut().link_files.retain(|&file| file != id);
            let arrived = result.is_ok_and(|answer| answer.status < 400);
            call_hook(ctx, state, "__headless_chicken_arrived", (id, arrived));
        }
        PageEvent::Answer(result) => {
            let answer = result.unwrap_or_default();
            let headers: Vec<String> = answer
                .headers
                .into_iter()
                .filter(|(name, _)| !hidden_header(name))
                .flat_map(|(name, value)| [name, value])
                .collect();
            let url = answer.url.map(String::from);
            // Fails only without memory, which the page then hears of.
            let body =
                body_value(ctx, answer.body).unwrap_or_else(|_| Value::new_null(ctx.clone()));
            let args = (id, answer.status, body, headers, url);
            call_hook(ctx, state, "__headless_chicken_fetched", args);
        }
        PageEvent::Open(protocol) => call_hook(ctx, state, HEARD, (id, 0, protocol, 0)),
        PageEvent::Text(text) => call_hook(ctx, state, HEARD, (id, 1, text, 0)),
        PageEvent::Bytes(bytes) => {
            if let Ok(bytes) = TypedArray::<u8>::new(ctx.clone(), bytes) {
                call_hook(ctx, state, HEARD, (id, 2, bytes, 0));
            }
        }
        PageEvent::Closed { code, reason } => {
            call_hook(ctx, state, HEARD, (id, 3, reason, code));
        }
    }
}

/// Hands the page one finished request, waiting for it if necessary.
/// Returns false when there is nothing to wait for.
fn deliver(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>) -> bool {
    let next = state.borrow_mut().next_fetched();
    let Some((id, event)) = next else {
        return false;
    };
    hand_over(ctx, state, id, event);
    drain(ctx, state);
    run_pending(ctx, state);
    true
}

/// Runs queued promise jobs (microtasks) until the queue is empty, then
/// reports promises that were rejected and never handled.
fn drain(ctx: &rquickjs::Ctx<'_>, state: &Rc<RefCell<State>>) {
    let run = || {
        for _ in 0..100_000 {
            match ctx.drain_jobs() {
                Ok(()) => return,
                Err(err) => {
                    let reason = err
                        .into_value(ctx)
                        .map(|thrown| rquickjs::CaughtError::from_error(ctx, ctx.throw(thrown)))
                        .map_or_else(|err| err.to_string(), |err| err.to_string());
                    state.borrow_mut().error(reason);
                }
            }
        }
    };
    run();
    let rejected = state.borrow().rejections.replace(false);
    if rejected {
        call_hook(ctx, state, "__headless_chicken_flushRejections", ());
        run();
    }
}

#[cfg(test)]
mod tests;
