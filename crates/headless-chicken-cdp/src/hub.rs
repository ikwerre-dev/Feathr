//! Who is connected, what is open, and who hears of what.
//!
//! One lock guards all of it, and messages are queued for clients while it
//! is held, so every client hears of things in the order they happened.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use headless_chicken::{Browser, CookieJar, TabControl};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc as channel, oneshot};

use crate::net::{Network, Verdict};
use crate::page::{self, Going, Order};
use crate::{CdpError, CdpOptions, cookies};

/// Most messages waiting for a client, in bytes. Pictures and files count.
const MOST_WAITING: usize = 256 * 1024 * 1024;
/// Most commands waiting for a page, in bytes.
const MOST_QUEUED: usize = 128 * 1024 * 1024;
/// Most sessions of one connection.
const MOST_SESSIONS: usize = 1000;
/// Most a context stores for all its pages, in bytes.
const MOST_STORED: usize = 100 * 1024 * 1024;

/// The version of Chrome whose protocol this follows. Clients look at it to
/// decide what to send.
const PRODUCT: &str = "HeadlessChrome/140.0.0.0";

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A number nobody can guess, as targets and sessions are named by.
pub(crate) fn new_id() -> String {
    let mut bits = [0; 16];
    if getrandom::fill(&mut bits).is_err() {
        // Without randomness ids can be guessed, but still differ.
        static LAST: AtomicU64 = AtomicU64::new(1);
        let last = LAST.fetch_add(1, Ordering::Relaxed);
        bits[8..].copy_from_slice(&last.to_be_bytes());
    }
    bits.iter().map(|b| format!("{b:02X}")).collect()
}

// ----------------------------------------------------------- connections

/// Messages on their way to a client. `None` ends the connection.
#[derive(Clone)]
pub(crate) struct Outbox {
    queue: channel::UnboundedSender<Option<String>>,
    waiting: Arc<AtomicUsize>,
    full: Arc<Notify>,
}

impl Outbox {
    pub(crate) fn new() -> (Self, channel::UnboundedReceiver<Option<String>>) {
        let (queue, messages) = channel::unbounded_channel();
        let outbox = Self {
            queue,
            waiting: Arc::default(),
            full: Arc::default(),
        };
        (outbox, messages)
    }

    fn send(&self, message: String) {
        let bytes = message.len();
        // One message may be larger than the limit if nothing else waits.
        if self.waiting.fetch_add(bytes, Ordering::Relaxed) > MOST_WAITING {
            self.full.notify_one();
            return;
        }
        // Fails once the client is gone, which is dealt with elsewhere.
        let _ = self.queue.send(Some(message));
    }

    fn finish(&self) {
        let _ = self.queue.send(None);
    }

    pub(crate) fn sent(&self, bytes: usize) {
        self.waiting.fetch_sub(bytes, Ordering::Relaxed);
    }

    pub(crate) async fn overflown(&self) {
        self.full.notified().await;
    }
}

struct Connection {
    out: Outbox,
    root: u64,
}

/// What a session talks to.
#[derive(Clone)]
enum On {
    Browser,
    /// The tab around a page, which Puppeteer attaches to first.
    Tab(Arc<Target>),
    Page(Arc<Target>),
}

impl On {
    fn target(&self) -> Option<&Arc<Target>> {
        match self {
            Self::Browser => None,
            Self::Tab(target) | Self::Page(target) => Some(target),
        }
    }

    fn is(&self, target: &Target, kind: Kind) -> bool {
        match self {
            Self::Browser => false,
            Self::Tab(t) => kind == Kind::Tab && t.id == target.id,
            Self::Page(t) => kind == Kind::Page && t.id == target.id,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Page,
    Tab,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Tab, Self::Page];

    fn name(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Tab => "tab",
        }
    }
}

/// Which types of targets a client wants to hear of.
#[derive(Clone, Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    exclude: bool,
}

#[derive(Clone)]
struct Filter(Vec<Rule>);

impl Filter {
    fn read(params: &Value) -> Self {
        let given = Vec::<Rule>::deserialize(&params["filter"]).ok();
        Self(given.unwrap_or_else(|| {
            let rule = |kind: Option<&str>| Rule {
                kind: kind.map(str::to_owned),
                exclude: kind.is_some(),
            };
            vec![rule(Some("browser")), rule(Some("tab")), rule(None)]
        }))
    }

    fn wants(&self, kind: Kind) -> bool {
        let matches = |rule: &&Rule| rule.kind.as_deref().is_none_or(|k| k == kind.name());
        self.0
            .iter()
            .find(matches)
            .is_some_and(|rule| !rule.exclude)
    }
}

struct Attach {
    filter: Filter,
    wait: bool,
}

/// Requests a session wants to decide about.
struct Interception {
    /// Address pattern and resource type.
    patterns: Vec<(String, Option<String>)>,
    auth: bool,
}

struct Session {
    connection: u64,
    /// The `sessionId`; empty for the connection itself.
    name: String,
    parent: Option<u64>,
    on: On,
    domains: HashSet<String>,
    lifecycle: bool,
    choosers: bool,
    attach: Option<Attach>,
    discover: Option<Filter>,
    /// The page must not go anywhere before this session says so.
    waiting: bool,
    fetch: Option<Interception>,
}

// --------------------------------------------------------------- targets

/// What pages stored, by origin.
#[derive(Default)]
pub(crate) struct Storage {
    areas: HashMap<String, Vec<(String, String)>>,
    bytes: usize,
}

impl Storage {
    /// Keys and values in the order they were first written.
    pub(crate) fn area(&self, origin: &str) -> &[(String, String)] {
        self.areas.get(origin).map_or(&[], Vec::as_slice)
    }

    /// Writes a value, or deletes it if there is none. No key means all.
    pub(crate) fn write(&mut self, origin: &str, key: Option<String>, value: Option<String>) {
        let Some(key) = key else {
            let gone = self.areas.remove(origin).unwrap_or_default();
            self.bytes -= gone.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>();
            return;
        };
        let area = self.areas.entry(origin.to_owned()).or_default();
        let at = area.iter().position(|(name, _)| *name == key);
        let old = at.map_or(0, |at| key.len() + area[at].1.len());
        let new = value.as_ref().map_or(0, |value| key.len() + value.len());
        if new > old && self.bytes - old + new > MOST_STORED {
            return;
        }
        self.bytes = self.bytes - old + new;
        match (at, value) {
            (Some(at), Some(value)) => area[at].1 = value,
            (Some(at), None) => drop(area.remove(at)),
            (None, Some(value)) => area.push((key, value)),
            (None, None) => {}
        }
    }
}

/// What pages of a context share.
#[derive(Clone, Default)]
pub(crate) struct Shared {
    pub(crate) jar: CookieJar,
    pub(crate) storage: Arc<Mutex<Storage>>,
}

struct Context {
    shared: Shared,
    /// The connection that made it. Zero for the first one.
    maker: u64,
    dispose: bool,
}

/// An open page as others see it. The page itself lives on its own thread.
pub(crate) struct Target {
    pub(crate) id: String,
    tab_id: String,
    pub(crate) context: String,
    pub(crate) shared: Shared,
    opener: Option<String>,
    pub(crate) maker: u64,
    orders: mpsc::Sender<Order>,
    control: Mutex<Option<TabControl>>,
    closed: AtomicBool,
    started: AtomicBool,
    /// Commands waiting, in bytes.
    queued: AtomicUsize,
    /// Address and title.
    info: Mutex<(String, String)>,
    pub(crate) network: Mutex<Network>,
    dialog: Mutex<Option<mpsc::Sender<Value>>>,
}

impl Target {
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn order(&self, order: Order) {
        // Fails once the page is gone.
        let _ = self.orders.send(order);
        if let Some(control) = &*lock(&self.control) {
            control.wake();
        }
    }

    /// Gives others the means to wake and stop the page.
    pub(crate) fn controlled_by(&self, control: TabControl) {
        *lock(&self.control) = Some(control);
        if self.is_closed() {
            self.shut();
        }
    }

    pub(crate) fn done_with(&self, bytes: usize) {
        self.queued.fetch_sub(bytes, Ordering::Relaxed);
    }

    fn shut(&self) {
        self.closed.store(true, Ordering::Release);
        *lock(&self.control) = None;
        *lock(&self.dialog) = None;
        lock(&self.network).paused.clear();
    }

    fn start(&self) {
        if !self.started.swap(true, Ordering::AcqRel) {
            self.order(Order::Start);
        }
    }

    fn info(&self, kind: Kind, attached: bool) -> Value {
        let (url, title) = lock(&self.info).clone();
        let mut info = json!({
            "targetId": if kind == Kind::Tab { &self.tab_id } else { &self.id },
            "type": kind.name(),
            "title": title,
            "url": url,
            "attached": attached,
            "canAccessOpener": self.opener.is_some(),
            "browserContextId": self.context,
        });
        if let Some(opener) = &self.opener {
            info["openerId"] = opener.as_str().into();
        }
        info
    }
}

/// A page to open.
#[derive(Default)]
pub(crate) struct New {
    pub(crate) url: String,
    /// The body of a form that opens the page.
    pub(crate) form: Option<String>,
    pub(crate) referrer: Option<url::Url>,
    pub(crate) context: Option<String>,
    pub(crate) opener: Option<String>,
    pub(crate) maker: u64,
    pub(crate) size: Option<(u32, u32)>,
}

// ------------------------------------------------------------------- hub

#[derive(Default)]
struct State {
    connections: HashMap<u64, Connection>,
    contexts: HashMap<String, Context>,
    targets: Vec<Arc<Target>>,
    sessions: HashMap<u64, Session>,
    names: HashMap<String, u64>,
    last: u64,
}

pub(crate) struct Hub {
    pub(crate) browser: Browser,
    pub(crate) options: CdpOptions,
    pub(crate) id: String,
    runtime: Handle,
    first_context: String,
    seats: Arc<Semaphore>,
    started: Instant,
    state: Mutex<State>,
}

/// A command as it arrives.
#[derive(Deserialize)]
struct Incoming<'a> {
    id: i64,
    method: String,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(rename = "sessionId")]
    session: Option<String>,
}

fn message(method: &str, params: &str, session: &str) -> String {
    if session.is_empty() {
        format!(r#"{{"method":"{method}","params":{params}}}"#)
    } else {
        format!(r#"{{"method":"{method}","params":{params},"sessionId":"{session}"}}"#)
    }
}

impl State {
    fn say(&self, key: u64, method: &str, params: &Value) {
        self.say_raw(key, method, &params.to_string());
    }

    fn say_raw(&self, key: u64, method: &str, params: &str) {
        if let Some(session) = self.sessions.get(&key)
            && let Some(connection) = self.connections.get(&session.connection)
        {
            connection.out.send(message(method, params, &session.name));
        }
    }

    fn sessions_of<'a>(&'a self, target: &'a Target) -> impl Iterator<Item = (u64, &'a Session)> {
        let on = |on: &On| on.target().is_some_and(|t| t.id == target.id);
        let mut all: Vec<_> = self.sessions.iter().filter(|(_, s)| on(&s.on)).collect();
        all.sort_by_key(|(key, _)| **key);
        all.into_iter().map(|(key, session)| (*key, session))
    }

    fn info(&self, target: &Target, kind: Kind) -> Value {
        let attached = self.sessions.values().any(|s| s.on.is(target, kind));
        target.info(kind, attached)
    }

    /// Tells everyone who wants to know of targets.
    fn announce(&self, target: &Target, method: &str, params: impl Fn(Kind) -> Value) {
        for (key, session) in &self.sessions {
            let Some(filter) = &session.discover else {
                continue;
            };
            for kind in Kind::ALL.into_iter().filter(|kind| filter.wants(*kind)) {
                self.say(*key, method, &params(kind));
            }
        }
        // Every session of a target knows it already.
        let _ = target;
    }

    fn add_session(&mut self, connection: u64, parent: Option<u64>, on: On, waiting: bool) -> u64 {
        self.last += 1;
        let key = self.last;
        let name = if parent.is_some() {
            new_id()
        } else {
            String::new()
        };
        if parent.is_some() {
            self.names.insert(name.clone(), key);
        }
        self.sessions.insert(
            key,
            Session {
                connection,
                name,
                parent,
                on,
                domains: HashSet::new(),
                lifecycle: false,
                choosers: false,
                attach: None,
                discover: None,
                waiting,
                fetch: None,
            },
        );
        key
    }

    /// Attaches `parent` to a target and tells it. Returns the session id.
    fn attach(
        &mut self,
        parent: u64,
        target: &Arc<Target>,
        kind: Kind,
        waiting: bool,
    ) -> Result<String, CdpError> {
        let connection = self
            .sessions
            .get(&parent)
            .ok_or(CdpError::NoSession)?
            .connection;
        let count = self
            .sessions
            .values()
            .filter(|s| s.connection == connection)
            .count();
        if count >= MOST_SESSIONS {
            return Err(CdpError::Limit("sessions"));
        }
        let on = match kind {
            Kind::Page => On::Page(Arc::clone(target)),
            Kind::Tab => On::Tab(Arc::clone(target)),
        };
        let waiting = waiting && !target.started.load(Ordering::Acquire);
        let key = self.add_session(connection, Some(parent), on, waiting);
        let name = self
            .sessions
            .get(&key)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let params = json!({
            "sessionId": name,
            "targetInfo": self.info(target, kind),
            "waitingForDebugger": waiting,
        });
        self.say(parent, "Target.attachedToTarget", &params);
        Ok(name)
    }

    /// Attaches a session to what it asked to be attached to.
    fn attach_wanted(&mut self, parent: u64, target: &Arc<Target>) {
        let Some(session) = self.sessions.get(&parent) else {
            return;
        };
        let Some(attach) = &session.attach else {
            return;
        };
        let wait = attach.wait;
        let kinds: Vec<Kind> = match &session.on {
            On::Browser => Kind::ALL
                .into_iter()
                .filter(|k| attach.filter.wants(*k))
                .collect(),
            On::Tab(tab) if tab.id == target.id => vec![Kind::Page],
            _ => Vec::new(),
        };
        for kind in kinds {
            let known = |s: &Session| s.parent == Some(parent) && s.on.is(target, kind);
            if !self.sessions.values().any(known)
                && let Err(err) = self.attach(parent, target, kind, wait)
            {
                tracing::warn!("not attached to a page: {err}");
            }
        }
    }

    /// Ends a session and those below it.
    fn detach(&mut self, key: u64, tell: bool) {
        let below: Vec<u64> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.parent == Some(key))
            .map(|(k, _)| *k)
            .collect();
        for child in below {
            self.detach(child, tell);
        }
        let Some(session) = self.sessions.remove(&key) else {
            return;
        };
        self.names.remove(&session.name);
        if let Some(target) = session.on.target() {
            // Whatever it had not decided about goes on.
            lock(&target.network)
                .paused
                .retain(|_, (owner, _)| *owner != key);
            if tell && let Some(parent) = session.parent {
                let id = match session.on {
                    On::Tab(_) => &target.tab_id,
                    _ => &target.id,
                };
                let params = json!({ "sessionId": session.name, "targetId": id });
                self.say(parent, "Target.detachedFromTarget", &params);
            }
            self.release(target);
        }
    }

    /// Lets a page start once no session holds it back.
    fn release(&self, target: &Target) {
        if !self.sessions_of(target).any(|(_, session)| session.waiting) {
            target.start();
        }
    }

    fn close(&mut self, id: &str) -> bool {
        let Some(at) = self
            .targets
            .iter()
            .position(|t| t.id == id || t.tab_id == id)
        else {
            return false;
        };
        let target = self.targets.remove(at);
        target.shut();
        let sessions: Vec<_> = self
            .sessions_of(&target)
            .map(|(key, s)| (key, s.parent, s.connection))
            .collect();
        for (key, parent, connection) in sessions {
            if parent.is_none() {
                self.say(
                    key,
                    "Inspector.detached",
                    &json!({ "reason": "target_closed" }),
                );
                if let Some(connection) = self.connections.get(&connection) {
                    connection.out.finish();
                }
            }
            self.detach(key, true);
        }
        self.announce(&target, "Target.targetDestroyed", |kind| {
            json!({ "targetId": if kind == Kind::Tab { &target.tab_id } else { &target.id } })
        });
        true
    }

    fn dispose(&mut self, context: &str) -> bool {
        let pages: Vec<_> = self
            .targets
            .iter()
            .filter(|t| t.context == context)
            .map(|t| t.id.clone())
            .collect();
        for page in pages {
            self.close(&page);
        }
        self.contexts.remove(context).is_some()
    }
}

/// Whether an address fits a pattern with `*` and `?`, as `Fetch.enable`
/// takes them.
fn fits(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut p, mut t) = (0, 0);
    // Where to go on when what follows the last `*` does not fit.
    let mut retry = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                retry = Some((p + 1, t));
                p += 1;
            }
            Some(b'\\') if pattern.get(p + 1) == Some(&text[t]) => {
                p += 2;
                t += 1;
            }
            Some(&c) if c == b'?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, from)) = retry else {
                    return false;
                };
                retry = Some((after, from + 1));
                p = after;
                t = from + 1;
            }
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

impl Hub {
    pub(crate) fn new(browser: Browser, options: CdpOptions) -> Self {
        let first_context = new_id();
        let mut state = State::default();
        let context = Context {
            shared: Shared::default(),
            maker: 0,
            dispose: false,
        };
        state.contexts.insert(first_context.clone(), context);
        Self {
            browser,
            seats: Arc::new(Semaphore::new(options.max_connections)),
            options,
            id: new_id(),
            runtime: Handle::current(),
            first_context,
            started: Instant::now(),
            state: Mutex::new(state),
        }
    }

    pub(crate) fn runtime(&self) -> &Handle {
        &self.runtime
    }

    /// Seconds since some moment, as in the `timestamp` of events.
    pub(crate) fn now(&self) -> f64 {
        1000.0 + self.started.elapsed().as_secs_f64()
    }

    /// Seconds since 1970.
    pub(crate) fn wall_time() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |t| t.as_secs_f64())
    }

    pub(crate) fn version(&self) -> Value {
        json!({
            "Browser": PRODUCT,
            "Protocol-Version": "1.3",
            "User-Agent": self.browser.user_agent(),
            "V8-Version": "",
            "WebKit-Version": "",
        })
    }

    pub(crate) fn seat(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.seats).try_acquire_owned().ok()
    }

    // ------------------------------------------------------- connections

    /// Lets a client in: to the browser, or to one page.
    pub(crate) fn connect(self: &Arc<Self>, out: Outbox, page: Option<&str>) -> Option<u64> {
        let mut state = lock(&self.state);
        let on = match page {
            Some(id) => On::Page(Arc::clone(state.targets.iter().find(|t| t.id == id)?)),
            None => On::Browser,
        };
        state.last += 1;
        let connection = state.last;
        let root = state.add_session(connection, None, on, false);
        state
            .connections
            .insert(connection, Connection { out, root });
        let empty = !state
            .targets
            .iter()
            .any(|t| t.context == self.first_context);
        drop(state);
        // Chrome starts with a page, and scripts use it.
        if page.is_none() && empty {
            let made = self.create(New {
                maker: connection,
                ..New::default()
            });
            if let Err(err) = made {
                tracing::warn!("no first page: {err}");
            }
        }
        Some(connection)
    }

    pub(crate) fn disconnect(self: &Arc<Self>, connection: u64) {
        let mut state = lock(&self.state);
        if let Some(gone) = state.connections.remove(&connection) {
            state.detach(gone.root, false);
        }
        let own: Vec<_> = state
            .contexts
            .iter()
            .filter(|(_, c)| c.dispose && c.maker == connection)
            .map(|(id, _)| id.clone())
            .collect();
        for context in own {
            state.dispose(&context);
        }
        drop(state);
        self.sweep_later(connection);
    }

    /// Cleans up after a client that left, unless someone else took over.
    fn sweep_later(self: &Arc<Self>, maker: u64) {
        let (hub, keep) = (Arc::downgrade(self), self.options.keep);
        self.runtime.spawn(async move {
            tokio::time::sleep(keep).await;
            if let Some(hub) = hub.upgrade() {
                hub.sweep(maker);
            }
        });
    }

    fn sweep(&self, maker: u64) {
        let mut state = lock(&self.state);
        if state.connections.contains_key(&maker) {
            return;
        }
        let unused: Vec<_> = state
            .targets
            .iter()
            .filter(|t| t.maker == maker && state.sessions_of(t).next().is_none())
            .map(|t| t.id.clone())
            .collect();
        for page in unused {
            state.close(&page);
        }
        let empty: Vec<_> = state
            .contexts
            .iter()
            .filter(|(id, c)| {
                maker != 0 && c.maker == maker && !state.targets.iter().any(|t| t.context == **id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for context in empty {
            state.dispose(&context);
        }
    }

    // ----------------------------------------------------------- targets

    pub(crate) fn pages(&self) -> Vec<Value> {
        let state = lock(&self.state);
        state
            .targets
            .iter()
            .map(|t| state.info(t, Kind::Page))
            .collect()
    }

    pub(crate) fn page_info(&self, id: &str) -> Option<Value> {
        let state = lock(&self.state);
        let target = state.targets.iter().find(|t| t.id == id)?;
        Some(state.info(target, Kind::Page))
    }

    pub(crate) fn close(&self, id: &str) -> bool {
        lock(&self.state).close(id)
    }

    pub(crate) fn close_all(&self) {
        let mut state = lock(&self.state);
        while let Some(page) = state.targets.first().map(|t| t.id.clone()) {
            state.close(&page);
        }
    }

    /// Opens a page. Clients that attach to new pages are attached when this
    /// returns.
    pub(crate) fn create(self: &Arc<Self>, new: New) -> Result<String, CdpError> {
        let context = new.context.unwrap_or_else(|| self.first_context.clone());
        let (orders, inbox) = mpsc::channel();
        let mut state = lock(&self.state);
        if state.targets.len() >= self.options.max_pages {
            return Err(CdpError::Limit("pages"));
        }
        let shared = match state.contexts.get(&context) {
            Some(context) => context.shared.clone(),
            None => {
                return Err(CdpError::failed(format!(
                    "Failed to find browser context with id {context}"
                )));
            }
        };
        let target = Arc::new(Target {
            id: new_id(),
            tab_id: new_id(),
            context,
            shared,
            opener: new.opener,
            maker: new.maker,
            orders,
            control: Mutex::default(),
            closed: AtomicBool::new(false),
            started: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
            info: Mutex::new(("about:blank".to_owned(), String::new())),
            network: Mutex::default(),
            dialog: Mutex::default(),
        });
        let first = (!matches!(new.url.as_str(), "" | "about:blank")).then_some(Going {
            url: new.url,
            form: new.form,
            referrer: new.referrer,
        });
        let (hub, page) = (Arc::clone(self), Arc::clone(&target));
        std::thread::Builder::new()
            .name("headless-chicken-page".into())
            .spawn(move || page::run(hub, page, inbox, first, new.size))
            .map_err(CdpError::failed)?;
        state.targets.push(Arc::clone(&target));
        state.announce(
            &target,
            "Target.targetCreated",
            |kind| json!({ "targetInfo": target.info(kind, false) }),
        );
        let mut sessions: Vec<u64> = state.sessions.keys().copied().collect();
        sessions.sort_unstable();
        for key in sessions {
            state.attach_wanted(key, &target);
        }
        state.release(&target);
        drop(state);
        if new.maker == 0 {
            self.sweep_later(0);
        }
        Ok(target.id.clone())
    }

    /// Tells what a page shows now.
    pub(crate) fn describe(&self, target: &Target, url: &str, title: &str) {
        let state = lock(&self.state);
        {
            let mut info = lock(&target.info);
            if info.0 == url && info.1 == title {
                return;
            }
            *info = (url.to_owned(), title.to_owned());
        }
        if !target.is_closed() {
            state.announce(
                target,
                "Target.targetInfoChanged",
                |kind| json!({ "targetInfo": state.info(target, kind) }),
            );
        }
    }

    /// Lets a page go somewhere, as far as this session is concerned.
    pub(crate) fn unhold(&self, key: u64) {
        let mut state = lock(&self.state);
        let Some(session) = state.sessions.get_mut(&key) else {
            return;
        };
        session.waiting = false;
        if let Some(target) = session.on.target().cloned() {
            state.release(&target);
        }
    }

    // ------------------------------------------------------------ events

    /// Sends an event to every session on a page that enabled its domain.
    pub(crate) fn emit(&self, target: &Target, method: &str, params: &str) {
        let domain = method.split('.').next().unwrap_or_default();
        let state = lock(&self.state);
        for (key, session) in state.sessions_of(target) {
            let wanted = match method {
                "Page.lifecycleEvent" => session.lifecycle,
                "Page.fileChooserOpened" => session.choosers,
                _ => session.domains.contains(domain),
            };
            if wanted && matches!(session.on, On::Page(_)) {
                state.say_raw(key, method, params);
            }
        }
    }

    pub(crate) fn emit_to(&self, key: u64, method: &str, params: &Value) {
        lock(&self.state).say(key, method, params);
    }

    pub(crate) fn reply(&self, key: u64, id: i64, answer: Result<&str, &str>) {
        let state = lock(&self.state);
        let Some(session) = state.sessions.get(&key) else {
            return;
        };
        let (field, json) = match answer {
            Ok(json) => ("result", json),
            Err(json) => ("error", json),
        };
        let name = &session.name;
        let text = if name.is_empty() {
            format!(r#"{{"id":{id},"{field}":{json}}}"#)
        } else {
            format!(r#"{{"id":{id},"{field}":{json},"sessionId":"{name}"}}"#)
        };
        if let Some(connection) = state.connections.get(&session.connection) {
            connection.out.send(text);
        }
    }

    pub(crate) fn answer(&self, key: u64, id: i64, answer: Result<Value, CdpError>) {
        match answer {
            Ok(result) => self.reply(key, id, Ok(&result.to_string())),
            Err(err) => {
                let error = json!({ "code": err.number(), "message": err.to_string() });
                self.reply(key, id, Err(&error.to_string()));
            }
        }
    }

    /// Whether any session on a page hears events of a domain.
    pub(crate) fn hears(&self, target: &Target, domain: &str) -> bool {
        let state = lock(&self.state);
        state
            .sessions_of(target)
            .any(|(_, session)| session.domains.contains(domain))
    }

    /// Turns a domain on or off. Returns whether that changed anything.
    pub(crate) fn enable(&self, key: u64, domain: &str, on: bool) -> bool {
        let mut state = lock(&self.state);
        let Some(session) = state.sessions.get_mut(&key) else {
            return false;
        };
        if on {
            session.domains.insert(domain.to_owned())
        } else {
            session.domains.remove(domain)
        }
    }

    pub(crate) fn hear_lifecycle(&self, key: u64, on: bool) {
        if let Some(session) = lock(&self.state).sessions.get_mut(&key) {
            session.lifecycle = on;
        }
    }

    pub(crate) fn hear_choosers(&self, key: u64, on: bool) {
        if let Some(session) = lock(&self.state).sessions.get_mut(&key) {
            session.choosers = on;
        }
    }

    // ------------------------------------------------------- interception

    /// Hands a request to the first session that wants to decide about it.
    /// `auth` asks for a password instead.
    pub(crate) fn pause(
        &self,
        target: &Target,
        url: &str,
        kind: &str,
        auth: bool,
        params: impl FnOnce(&str) -> Value,
    ) -> Option<oneshot::Receiver<Verdict>> {
        let state = lock(&self.state);
        let (key, _) = state.sessions_of(target).find(|(_, session)| {
            session.fetch.as_ref().is_some_and(|fetch| {
                if auth {
                    return fetch.auth;
                }
                fetch.patterns.iter().any(|(pattern, only)| {
                    only.as_deref().is_none_or(|only| only == kind) && fits(pattern, url)
                })
            })
        })?;
        let id = format!("interception-job-{}", &new_id()[..16]);
        let (decide, verdict) = oneshot::channel();
        {
            let mut network = lock(&target.network);
            // `closed` is set before what is paused is let go.
            if target.is_closed() {
                return None;
            }
            // Of navigations given up meanwhile.
            network.paused.retain(|_, (_, decide)| !decide.is_closed());
            network.paused.insert(id.clone(), (key, decide));
        }
        let method = if auth {
            "Fetch.authRequired"
        } else {
            "Fetch.requestPaused"
        };
        state.say(key, method, &params(&id));
        Some(verdict)
    }

    fn intercept(&self, key: u64, target: &Target, params: &Value) -> Result<Value, CdpError> {
        let mut patterns = Vec::new();
        let given = params["patterns"].as_array();
        for pattern in given.into_iter().flatten().take(1000) {
            if pattern["requestStage"] == "Response" {
                return Err(CdpError::Unsupported(
                    "Pausing requests at the response stage",
                ));
            }
            let url = pattern["urlPattern"].as_str().unwrap_or("*");
            let kind = pattern["resourceType"].as_str();
            patterns.push((url.to_owned(), kind.map(str::to_owned)));
        }
        if given.is_none() {
            patterns.push(("*".to_owned(), None));
        }
        let _ = target;
        if let Some(session) = lock(&self.state).sessions.get_mut(&key) {
            session.fetch = Some(Interception {
                patterns,
                auth: params["handleAuthRequests"] == true,
            });
        }
        Ok(json!({}))
    }

    fn decide(
        &self,
        key: u64,
        target: &Target,
        method: &str,
        params: &Value,
    ) -> Result<Value, CdpError> {
        let id = params["requestId"].as_str().unwrap_or_default();
        let verdict = Verdict::read(method, params)?;
        let mut network = lock(&target.network);
        let own = network
            .paused
            .get(id)
            .is_some_and(|(owner, _)| *owner == key);
        let Some((_, decide)) = own.then(|| network.paused.remove(id)).flatten() else {
            return Err(CdpError::failed("Invalid InterceptionId."));
        };
        // Fails if the page went on without it.
        let _ = decide.send(verdict);
        Ok(json!({}))
    }

    // ----------------------------------------------------------- dialogs

    /// Shows a dialog of a page to the client and waits for its answer.
    pub(crate) fn ask(&self, target: &Target, question: &str) -> Option<Value> {
        if !self.hears(target, "Page") {
            return None;
        }
        let (answer, answers) = mpsc::channel();
        *lock(&target.dialog) = Some(answer);
        self.emit(target, "Page.javascriptDialogOpening", question);
        let given = loop {
            match answers.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => break Some(answer),
                Err(mpsc::RecvTimeoutError::Timeout)
                    if !target.is_closed() && self.hears(target, "Page") => {}
                Err(_) => break None,
            }
        };
        *lock(&target.dialog) = None;
        let accept = given.as_ref().is_some_and(|given| given["accept"] == true);
        let text = given
            .as_ref()
            .and_then(|given| given["promptText"].as_str());
        let closed = json!({ "result": accept, "userInput": text.unwrap_or_default() });
        self.emit(target, "Page.javascriptDialogClosed", &closed.to_string());
        // Without a text, a prompt answers what it suggested.
        let question: Value = serde_json::from_str(question).unwrap_or_default();
        let text = text.map_or_else(|| question["defaultPrompt"].clone(), Value::from);
        Some(json!({ "accept": accept, "text": text }))
    }

    // ---------------------------------------------------------- commands

    /// Takes a message of a client.
    pub(crate) fn message(self: &Arc<Self>, connection: u64, text: &str) {
        let incoming: Incoming<'_> = match serde_json::from_str(text) {
            Ok(incoming) => incoming,
            Err(_) => {
                let state = lock(&self.state);
                if let Some(connection) = state.connections.get(&connection) {
                    let error = json!({ "error": { "code": CdpError::Parse.number(), "message": CdpError::Parse.to_string() } });
                    connection.out.send(error.to_string());
                }
                return;
            }
        };
        let (id, method) = (incoming.id, incoming.method.as_str());
        let params = incoming.params.map_or("{}", RawValue::get);
        let found = {
            let state = lock(&self.state);
            let Some(own) = state.connections.get(&connection) else {
                return;
            };
            let key = match incoming.session.as_deref() {
                None | Some("") => Some(own.root),
                Some(name) => state.names.get(name).copied(),
            };
            let session = key.and_then(|key| state.sessions.get(&key).map(|s| (key, s)));
            match session.filter(|(_, session)| session.connection == connection) {
                Some((key, session)) => (key, session.on.clone()),
                None => {
                    let name = incoming.session.unwrap_or_default();
                    let err = CdpError::NoSession;
                    let error = json!({
                        "id": id,
                        "error": { "code": err.number(), "message": err.to_string() },
                        "sessionId": name,
                    });
                    own.out.send(error.to_string());
                    return;
                }
            }
        };
        let (key, on) = found;
        if let On::Page(target) = &on
            && !goes_first(method)
        {
            let bytes = text.len();
            if target.queued.fetch_add(bytes, Ordering::Relaxed) > MOST_QUEUED {
                target.done_with(bytes);
                self.answer(key, id, Err(CdpError::Limit("commands are waiting")));
                return;
            }
            target.order(Order::Command {
                session: key,
                id,
                method: method.to_owned(),
                params: params.to_owned(),
                bytes,
            });
            return;
        }
        let answer = serde_json::from_str(params)
            .map_err(|err| CdpError::InvalidParams(err.to_string()))
            .and_then(|params: Value| self.command(connection, key, &on, method, params));
        // These end what the answer goes to, so it goes first.
        let after = match (&answer, method) {
            (Ok(_), "Page.close") => on.target().map(|t| t.id.clone()),
            _ => None,
        };
        self.answer(key, id, answer);
        if let Some(page) = after {
            self.close(&page);
        }
        if method == "Browser.close" {
            self.leave(connection);
        }
    }

    /// Closes what a connection made, and the connection. The server and
    /// what others do with it go on.
    fn leave(&self, connection: u64) {
        let mut state = lock(&self.state);
        let own: Vec<_> = state
            .targets
            .iter()
            .filter(|t| t.maker == connection)
            .map(|t| t.id.clone())
            .collect();
        for page in own {
            state.close(&page);
        }
        let own: Vec<_> = state
            .contexts
            .iter()
            .filter(|(_, c)| c.maker == connection)
            .map(|(id, _)| id.clone())
            .collect();
        for context in own {
            state.dispose(&context);
        }
        if let Some(connection) = state.connections.get(&connection) {
            connection.out.finish();
        }
    }

    /// The jar and storage a command means.
    fn context(&self, on: &On, params: &Value) -> Result<Shared, CdpError> {
        let id = match (params["browserContextId"].as_str(), on.target()) {
            (Some(id), _) => id,
            (None, Some(target)) => &target.context,
            (None, None) => &self.first_context,
        };
        let state = lock(&self.state);
        let context = state.contexts.get(id);
        context
            .map(|context| context.shared.clone())
            .ok_or_else(|| CdpError::failed(format!("Failed to find browser context with id {id}")))
    }

    fn command(
        self: &Arc<Self>,
        connection: u64,
        key: u64,
        on: &On,
        method: &str,
        mut params: Value,
    ) -> Result<Value, CdpError> {
        let text = |name: &str| {
            params[name]
                .as_str()
                .ok_or_else(|| CdpError::InvalidParams(format!("{name}: string value expected")))
        };
        let page = match on {
            On::Page(target) => Some(target),
            _ => None,
        };
        match (method, page) {
            ("Browser.getVersion", _) => Ok(json!({
                "protocolVersion": "1.3",
                "product": PRODUCT,
                "revision": "",
                "userAgent": self.browser.user_agent(),
                "jsVersion": "",
            })),
            ("Browser.getWindowForTarget", _) => Ok(
                json!({ "windowId": 1, "bounds": { "left": 0, "top": 0, "width": 1280, "height": 800, "windowState": "normal" } }),
            ),
            ("Browser.getWindowBounds", _) => Ok(
                json!({ "bounds": { "left": 0, "top": 0, "width": 1280, "height": 800, "windowState": "normal" } }),
            ),
            (
                "Browser.close"
                | "Browser.setDownloadBehavior"
                | "Browser.setWindowBounds"
                | "Browser.setContentsSize"
                | "Browser.grantPermissions"
                | "Browser.setPermission"
                | "Browser.resetPermissions"
                | "Page.close"
                | "Target.activateTarget"
                | "Target.setRemoteLocations"
                | "Security.setIgnoreCertificateErrors",
                _,
            ) => {
                if params["ignore"] == true {
                    return Err(CdpError::Unsupported("Ignoring certificate errors"));
                }
                Ok(json!({}))
            }
            ("Target.createBrowserContext", _) => {
                if params["proxyServer"]
                    .as_str()
                    .is_some_and(|proxy| !proxy.is_empty())
                {
                    return Err(CdpError::Unsupported("A proxy for each context"));
                }
                let mut state = lock(&self.state);
                if state.contexts.len() >= self.options.max_contexts {
                    return Err(CdpError::Limit("contexts"));
                }
                let id = new_id();
                let context = Context {
                    shared: Shared::default(),
                    maker: connection,
                    dispose: params["disposeOnDetach"] == true,
                };
                state.contexts.insert(id.clone(), context);
                Ok(json!({ "browserContextId": id }))
            }
            ("Target.getBrowserContexts", _) => {
                let state = lock(&self.state);
                let ids: Vec<_> = state
                    .contexts
                    .keys()
                    .filter(|id| **id != self.first_context)
                    .collect();
                Ok(
                    json!({ "browserContextIds": ids, "defaultBrowserContextId": self.first_context }),
                )
            }
            ("Target.disposeBrowserContext", _) => {
                let id = text("browserContextId")?;
                if id == self.first_context || !lock(&self.state).dispose(id) {
                    return Err(CdpError::failed(format!(
                        "Failed to find context with id {id}"
                    )));
                }
                Ok(json!({}))
            }
            ("Target.createTarget", _) => {
                let side = |name: &str| params[name].as_u64().filter(|n| (1..=10_000).contains(n));
                let id = self.create(New {
                    url: text("url")?.to_owned(),
                    context: params["browserContextId"].as_str().map(str::to_owned),
                    maker: connection,
                    size: side("width")
                        .zip(side("height"))
                        .map(|(w, h)| (w as u32, h as u32)),
                    ..New::default()
                })?;
                Ok(json!({ "targetId": id }))
            }
            ("Target.closeTarget", _) => {
                if self.close(text("targetId")?) {
                    Ok(json!({ "success": true }))
                } else {
                    Err(CdpError::failed("No target with given id found"))
                }
            }
            ("Target.getTargets", _) => {
                let filter = Filter::read(&params);
                let state = lock(&self.state);
                let mut infos = Vec::new();
                for target in &state.targets {
                    let kinds = Kind::ALL.into_iter().filter(|kind| filter.wants(*kind));
                    infos.extend(kinds.map(|kind| state.info(target, kind)));
                }
                Ok(json!({ "targetInfos": infos }))
            }
            ("Target.getTargetInfo", _) => {
                let state = lock(&self.state);
                let info = match (params["targetId"].as_str(), on) {
                    (Some(id), _) => {
                        let found = state.targets.iter().find(|t| t.id == id || t.tab_id == id);
                        let target = found
                            .ok_or_else(|| CdpError::failed("No target with given id found"))?;
                        state.info(
                            target,
                            if target.id == id {
                                Kind::Page
                            } else {
                                Kind::Tab
                            },
                        )
                    }
                    (None, On::Page(target)) => state.info(target, Kind::Page),
                    (None, On::Tab(target)) => state.info(target, Kind::Tab),
                    (None, On::Browser) => {
                        json!({ "targetId": self.id, "type": "browser", "title": "", "url": "", "attached": true, "canAccessOpener": false })
                    }
                };
                Ok(json!({ "targetInfo": info }))
            }
            ("Target.setDiscoverTargets", _) => {
                let discover = params["discover"] == true;
                let filter = Filter::read(&params);
                let mut state = lock(&self.state);
                if let Some(session) = state.sessions.get_mut(&key) {
                    session.discover = discover.then(|| filter.clone());
                }
                if discover {
                    for target in &state.targets {
                        for kind in Kind::ALL.into_iter().filter(|kind| filter.wants(*kind)) {
                            let info = json!({ "targetInfo": state.info(target, kind) });
                            state.say(key, "Target.targetCreated", &info);
                        }
                    }
                }
                Ok(json!({}))
            }
            ("Target.setAutoAttach", _) => {
                let on = params["autoAttach"] == true;
                if on && params["flatten"] != true {
                    return Err(CdpError::failed("Only flatten protocol is supported"));
                }
                let mut state = lock(&self.state);
                if let Some(session) = state.sessions.get_mut(&key) {
                    session.attach = on.then(|| Attach {
                        filter: Filter::read(&params),
                        wait: params["waitForDebuggerOnStart"] == true,
                    });
                }
                for target in state.targets.clone() {
                    state.attach_wanted(key, &target);
                }
                Ok(json!({}))
            }
            ("Target.attachToTarget", _) => {
                if params["flatten"] != true {
                    return Err(CdpError::failed("Only flatten protocol is supported"));
                }
                let id = text("targetId")?;
                let mut state = lock(&self.state);
                let found = state
                    .targets
                    .iter()
                    .find(|t| t.id == id || t.tab_id == id)
                    .cloned();
                let target =
                    found.ok_or_else(|| CdpError::failed("No target with given id found"))?;
                let kind = if target.id == id {
                    Kind::Page
                } else {
                    Kind::Tab
                };
                let session = state.attach(key, &target, kind, false)?;
                Ok(json!({ "sessionId": session }))
            }
            ("Target.attachToBrowserTarget", _) => {
                let mut state = lock(&self.state);
                let count = state
                    .sessions
                    .values()
                    .filter(|s| s.connection == connection)
                    .count();
                if count >= MOST_SESSIONS {
                    return Err(CdpError::Limit("sessions"));
                }
                let new = state.add_session(connection, Some(key), On::Browser, false);
                let name = state
                    .sessions
                    .get(&new)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let info = json!({ "targetId": self.id, "type": "browser", "title": "", "url": "", "attached": true, "canAccessOpener": false });
                state.say(
                    key,
                    "Target.attachedToTarget",
                    &json!({ "sessionId": name, "targetInfo": info, "waitingForDebugger": false }),
                );
                Ok(json!({ "sessionId": name }))
            }
            ("Target.detachFromTarget", _) => {
                let mut state = lock(&self.state);
                let wanted = match params["sessionId"].as_str() {
                    Some(name) => state.names.get(name).copied(),
                    None => Some(key),
                };
                let own = wanted.filter(|key| {
                    state
                        .sessions
                        .get(key)
                        .is_some_and(|s| s.connection == connection && s.parent.is_some())
                });
                state.detach(own.ok_or(CdpError::NoSession)?, true);
                Ok(json!({}))
            }
            ("Storage.getCookies", _) => {
                let shared = self.context(on, &params)?;
                let list: Vec<_> = shared.jar.list().iter().map(cookies::show).collect();
                Ok(json!({ "cookies": list }))
            }
            ("Storage.setCookies", _) => {
                let shared = self.context(on, &params)?;
                cookies::set_all(&shared.jar, &mut params)?;
                Ok(json!({}))
            }
            ("Storage.clearCookies", _) => {
                self.context(on, &params)?.jar.remove(|_| true);
                Ok(json!({}))
            }
            ("Runtime.runIfWaitingForDebugger", _) => {
                self.unhold(key);
                Ok(json!({}))
            }
            ("Fetch.enable", Some(target)) => self.intercept(key, target, &params),
            ("Fetch.disable", Some(target)) => {
                if let Some(session) = lock(&self.state).sessions.get_mut(&key) {
                    session.fetch = None;
                }
                lock(&target.network)
                    .paused
                    .retain(|_, (owner, _)| *owner != key);
                Ok(json!({}))
            }
            (
                "Fetch.continueRequest"
                | "Fetch.fulfillRequest"
                | "Fetch.failRequest"
                | "Fetch.continueWithAuth"
                | "Fetch.continueResponse",
                Some(target),
            ) => self.decide(key, target, method, &params),
            ("Network.getResponseBody", Some(target)) => {
                lock(&target.network).body(text("requestId")?)
            }
            ("Network.getRequestPostData", Some(target)) => {
                lock(&target.network).sent(text("requestId")?)
            }
            ("Page.handleJavaScriptDialog", Some(target)) => {
                let waiting = lock(&target.dialog).take();
                let told = waiting.is_some_and(|dialog| dialog.send(params).is_ok());
                told.then(|| json!({}))
                    .ok_or_else(|| CdpError::failed("No dialog is showing"))
            }
            _ => Err(CdpError::UnknownMethod(method.to_owned())),
        }
    }
}

/// Whether a command to a page does not wait for its turn: those the page
/// itself may be waiting for, and those that are not about the page.
fn goes_first(method: &str) -> bool {
    method.starts_with("Target.")
        || method.starts_with("Browser.")
        || method.starts_with("Fetch.")
        || matches!(
            method,
            "Page.handleJavaScriptDialog"
                | "Page.close"
                | "Network.getResponseBody"
                | "Network.getRequestPostData"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_patterns_have_wildcards() {
        for (pattern, text, fit) in [
            ("*", "http://a/", true),
            ("", "", true),
            ("http://a/*.js", "http://a/b/c.js", true),
            ("http://a/*.js", "http://a/b/c.css", false),
            ("*a?c*", "xxabxabcx", true),
            ("http://a/\\?q", "http://a/?q", true),
            ("http://a", "http://ab", false),
        ] {
            assert_eq!(fits(pattern, text), fit, "{pattern} {text}");
        }
    }

    #[test]
    fn storage_counts_what_it_holds() {
        let mut storage = Storage::default();
        let some = |text: &str| Some(text.to_owned());
        storage.write("a", some("k"), some("value"));
        storage.write("a", some("k"), some("v"));
        storage.write("b", some("k"), some("v"));
        assert_eq!(storage.bytes, 4);
        storage.write("b", some("large"), Some("x".repeat(MOST_STORED)));
        assert_eq!(storage.area("b").len(), 1);
        storage.write("a", some("k"), None);
        storage.write("b", None, None);
        assert_eq!(storage.bytes, 0);
        assert!(storage.area("a").is_empty() && storage.area("b").is_empty());
    }

    #[test]
    fn the_first_rule_that_fits_decides() {
        let read = |json: Value| Filter::read(&json!({ "filter": json }));
        let usual = Filter::read(&json!({}));
        assert!(usual.wants(Kind::Page) && !usual.wants(Kind::Tab));
        let tabs = read(json!([{ "type": "page", "exclude": true }, {}]));
        assert!(!tabs.wants(Kind::Page) && tabs.wants(Kind::Tab));
        assert!(!read(json!([])).wants(Kind::Page));
    }
}
