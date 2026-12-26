//! The thread of a page: carries out commands, goes places, and lets the
//! page run in between.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use headless_chicken::{
    Area, FileKind, FileRequest, Inspector, PdfOptions, RawResponse, Tab, TabOptions, Viewport,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use url::Url;

use crate::hub::{Hub, New, Storage, Target, lock, new_id};
use crate::net::{Watch, plain, shown};
use crate::{CdpError, cookies};

/// Commands carried out before the page gets a turn.
const COMMANDS_PER_TURN: usize = 64;
/// Most commands without an answer, such as promises that never settle.
const MOST_UNANSWERED: usize = 10_000;
/// How long a page must be quiet to count as idle.
const QUIET: Duration = Duration::from_millis(500);
/// Longest sleep. Whatever happens wakes the page earlier.
const LONG: Duration = Duration::from_secs(60);
/// How often the title is looked up while a page is busy.
const TITLE_EVERY: Duration = Duration::from_millis(50);
/// Most scripts for new documents, in number and characters.
const MOST_SCRIPTS: usize = 1000;
const MOST_SCRIPT_BYTES: usize = 64 * 1024 * 1024;
/// Most history entries, as in browsers.
const MOST_ENTRIES: usize = 50;
/// Files chosen for an upload.
const MOST_FILES: usize = 100;
const MOST_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// What a page may ask for while its scripts run without a break: more is
/// ignored.
const MOST_NOTES: usize = 1000;
const MOST_NOTE_BYTES: usize = 1024 * 1024;
/// Context ids of one document. The next one starts after them.
const CONTEXTS: u64 = 100_000;

/// What a page's thread is told.
pub(crate) enum Order {
    /// Nobody holds the page back any more.
    Start,
    Command {
        session: u64,
        id: i64,
        method: String,
        params: String,
        bytes: usize,
    },
    /// A document arrived, or did not.
    Arrived {
        loader: String,
        result: Box<Result<(Url, RawResponse), String>>,
    },
}

/// Where a page goes.
pub(crate) struct Going {
    pub(crate) url: String,
    pub(crate) form: Option<String>,
    pub(crate) referrer: Option<Url>,
}

impl Going {
    fn to(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            form: None,
            referrer: None,
        }
    }
}

/// What a navigation does to the history.
#[derive(Clone, Copy)]
enum Step {
    Push,
    Replace,
    To(usize),
}

/// Who gets the answer of a command: session and id.
type Client = (u64, i64);

/// Most bytes of a printed document in one answer.
const MOST_STREAMED: u64 = 1024 * 1024;

struct Pending {
    loader: String,
    step: Step,
    reply: Option<Client>,
    task: Option<JoinHandle<()>>,
    watch: Watch,
}

struct Entry {
    id: u64,
    url: String,
    title: String,
    /// Which document it belongs to, and which of its states.
    document: u64,
    step: f64,
}

/// Hears what the page says, while its scripts run.
struct Ears {
    hub: Arc<Hub>,
    target: Arc<Target>,
    /// Who waits for the answer of a command. `None` is this thread.
    waiting: RefCell<HashMap<u64, Option<Client>>>,
    own_answer: RefCell<Option<Result<String, String>>>,
    notes: RefCell<VecDeque<(String, Value)>>,
    /// The origin of the document, and what it stored for this tab only.
    origin: RefCell<String>,
    session_storage: RefCell<Storage>,
    /// Lifecycle events so far, for sessions that ask late.
    lifecycle: RefCell<Vec<Value>>,
    /// When the page loaded, until it was idle.
    loaded: Cell<Option<Instant>>,
}

struct Ear(Rc<Ears>);

impl Ears {
    fn emit(&self, method: &str, params: &Value) {
        self.hub.emit(&self.target, method, &params.to_string());
    }

    fn lifecycle(&self, mut details: Value) {
        let now = self.hub.now();
        details["timestamp"] = now.into();
        let main = details["frameId"] == self.target.id.as_str();
        let name = details["name"].as_str().unwrap_or_default().to_owned();
        if main && name == "init" {
            self.lifecycle.borrow_mut().clear();
            self.loaded.set(None);
        }
        let stamp = json!({ "timestamp": now });
        if main && name == "DOMContentLoaded" {
            self.emit("Page.domContentEventFired", &stamp);
        }
        if main && name == "load" {
            self.emit("Page.loadEventFired", &stamp);
            self.loaded.set(Some(Instant::now()));
        }
        self.emit("Page.lifecycleEvent", &details);
        if main && name == "load" {
            let frame = json!({ "frameId": self.target.id });
            self.emit("Page.frameStoppedLoading", &frame);
        }
        let mut past = self.lifecycle.borrow_mut();
        if past.len() < 1000 {
            past.push(details);
        }
    }
}

impl Inspector for Ear {
    fn reply(&mut self, id: u64, answer: Result<String, String>) {
        match self.0.waiting.borrow_mut().remove(&id) {
            Some(Some((session, id))) => {
                let answer = answer.as_deref().map_err(String::as_str);
                self.0.hub.reply(session, id, answer);
            }
            Some(None) => *self.0.own_answer.borrow_mut() = Some(answer),
            // Answered already.
            None => {}
        }
    }

    fn event(&mut self, method: &str, params: String) {
        self.0.hub.emit(&self.0.target, method, &params);
    }

    fn note(&mut self, kind: &str, details: String) {
        let size = details.len();
        let details: Value = serde_json::from_str(&details).unwrap_or_default();
        match kind {
            "lifecycle" => self.0.lifecycle(details),
            "storage" => {
                let owned = |name: &str| details[name].as_str().map(str::to_owned);
                let (key, value) = (owned("key"), owned("value"));
                let origin = self.0.origin.borrow();
                if details["area"] == "local" {
                    lock(&self.0.target.shared.storage).write(&origin, key, value);
                } else {
                    let mut storage = self.0.session_storage.borrow_mut();
                    storage.write(&origin, key, value);
                }
            }
            _ => {
                let mut notes = self.0.notes.borrow_mut();
                if notes.len() < MOST_NOTES && size < MOST_NOTE_BYTES {
                    notes.push_back((kind.to_owned(), details));
                }
            }
        }
    }

    fn ask(&mut self, _kind: &str, details: String) -> Option<String> {
        let answer = self.0.hub.ask(&self.0.target, &details);
        answer.map(|answer| answer.to_string())
    }

    fn log(&mut self, level: &str, text: &str) {
        let level = match level {
            "error" | "info" => level,
            "warn" | "warning" => "warning",
            _ => "verbose",
        };
        let entry = json!({
            "source": "other",
            "level": level,
            "text": text,
            "timestamp": Hub::wall_time() * 1000.0,
        });
        self.0.emit("Log.entryAdded", &json!({ "entry": entry }));
    }
}

/// A printed document a client is reading.
struct Stream {
    id: u64,
    file: Vec<u8>,
    at: usize,
}

struct Script {
    id: String,
    source: String,
    world: Option<String>,
}

/// A page and all that outlives its documents.
struct Page {
    hub: Arc<Hub>,
    target: Arc<Target>,
    ears: Rc<Ears>,
    tab: Tab,
    options: TabOptions,
    /// Where to go once nobody holds the page back.
    first: Option<Going>,
    pending: Option<Pending>,
    /// The one shown now.
    url: Url,
    loader: String,
    documents: u64,
    entries: Vec<Entry>,
    current: usize,
    last_entry: u64,
    scripts: Vec<Script>,
    stream: Option<Stream>,
    last_script: u64,
    bindings: Vec<(String, Option<String>)>,
    /// What `Emulation.apply` in `inspector.js` takes.
    emulation: serde_json::Map<String, Value>,
    last_command: u64,
    /// Since when the page has been quiet.
    quiet: Option<Instant>,
    titled: Instant,
}

/// Runs a page until it is closed.
pub(crate) fn run(
    hub: Arc<Hub>,
    target: Arc<Target>,
    orders: mpsc::Receiver<Order>,
    first: Option<Going>,
    size: Option<(u32, u32)>,
) {
    let runtime = hub.runtime().clone();
    let _inside = runtime.enter();
    let tab = match hub.browser.tab() {
        Ok((tab, control)) => {
            target.controlled_by(control);
            tab
        }
        Err(err) => {
            tracing::error!("a page did not start: {err}");
            hub.close(&target.id);
            return;
        }
    };
    let ears = Rc::new(Ears {
        hub: Arc::clone(&hub),
        target: Arc::clone(&target),
        waiting: RefCell::default(),
        own_answer: RefCell::default(),
        notes: RefCell::default(),
        origin: RefCell::default(),
        session_storage: RefCell::default(),
        lifecycle: RefCell::default(),
        loaded: Cell::new(None),
    });
    let Ok(blank) = Url::parse("about:blank") else {
        return;
    };
    let mut viewport = Viewport::default();
    if let Some((width, height)) = size {
        (viewport.width, viewport.height) = (width, height);
    }
    let mut page = Page {
        options: TabOptions {
            viewport,
            jar: target.shared.jar.clone(),
            ..TabOptions::default()
        },
        hub,
        target,
        ears,
        tab,
        first,
        pending: None,
        url: blank.clone(),
        loader: new_id(),
        documents: 0,
        entries: Vec::new(),
        current: 0,
        last_entry: 0,
        scripts: Vec::new(),
        stream: None,
        last_script: 0,
        bindings: Vec::new(),
        emulation: serde_json::Map::new(),
        last_command: 0,
        quiet: None,
        titled: Instant::now(),
    };
    page.show(blank, "", Step::Push, None);
    page.live(&orders);
    if let Some(pending) = page.pending.take()
        && let Some(task) = pending.task
    {
        task.abort();
    }
}

/// Reads parameters into a type.
fn read<T: for<'de> Deserialize<'de>>(params: &Value) -> Result<T, CdpError> {
    T::deserialize(params).map_err(|err| CdpError::InvalidParams(err.to_string()))
}

fn text<'a>(params: &'a Value, name: &str) -> Result<&'a str, CdpError> {
    let missing = || CdpError::InvalidParams(format!("{name}: string value expected"));
    params[name].as_str().ok_or_else(missing)
}

fn without_hash(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_fragment(None);
    url
}

impl Page {
    fn live(&mut self, orders: &mpsc::Receiver<Order>) {
        while !self.target.is_closed() && !self.tab.stopped() {
            for _ in 0..COMMANDS_PER_TURN {
                let Ok(order) = orders.try_recv() else { break };
                self.obey(order);
                self.follow_up();
                if self.target.is_closed() {
                    return;
                }
            }
            self.tab.turn();
            self.follow_up();
            let rest = self.look();
            self.tab.rest(rest);
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Start => {
                if let Some(first) = self.first.take() {
                    self.go(first, Step::Replace, None);
                }
            }
            Order::Command {
                session,
                id,
                method,
                params,
                bytes,
            } => {
                let answer = self.command((session, id), &method, params);
                self.target.done_with(bytes);
                match answer {
                    Ok(None) => {}
                    Ok(Some(result)) => self.hub.answer(session, id, Ok(result)),
                    Err(err) => self.hub.answer(session, id, Err(err)),
                }
            }
            Order::Arrived { loader, result } => {
                // Another navigation may have taken its place.
                if let Some(pending) = self.pending.take_if(|p| p.loader == loader) {
                    self.arrived(pending, *result);
                }
            }
        }
    }

    // --------------------------------------------------- the page itself

    /// Has the page carry out a command for a client.
    fn pass(&mut self, client: Client, method: &str, params: &str) -> Result<(), CdpError> {
        if self.ears.waiting.borrow().len() >= MOST_UNANSWERED {
            return Err(CdpError::Limit("commands without an answer"));
        }
        self.last_command += 1;
        let number = self.last_command;
        self.ears.waiting.borrow_mut().insert(number, Some(client));
        self.tab.command(number, method, params);
        Ok(())
    }

    /// Has the page carry out a command that answers at once.
    fn have(&mut self, method: &str, params: &Value) -> Result<Value, CdpError> {
        self.last_command += 1;
        let number = self.last_command;
        self.ears.waiting.borrow_mut().insert(number, None);
        self.tab.command(number, method, &params.to_string());
        self.ears.waiting.borrow_mut().remove(&number);
        match self.ears.own_answer.borrow_mut().take() {
            Some(Ok(json)) => serde_json::from_str(&json).map_err(CdpError::failed),
            Some(Err(json)) => {
                let error: Value = serde_json::from_str(&json).unwrap_or_default();
                Err(CdpError::failed(
                    error["message"].as_str().unwrap_or("failed"),
                ))
            }
            None => Err(CdpError::failed("The page did not answer")),
        }
    }

    /// Does what the page asked for while it ran.
    fn follow_up(&mut self) {
        loop {
            let note = self.ears.notes.borrow_mut().pop_front();
            let Some((kind, details)) = note else { break };
            match kind.as_str() {
                "history" => self.moved(&details),
                "go" => self.go_by(details["delta"].as_i64().unwrap_or(0)),
                "popup" => {
                    let url = details["url"].as_str().unwrap_or("about:blank");
                    self.popup(Going::to(url));
                }
                "chooser" => self.ears.emit("Page.fileChooserOpened", &details),
                "close" => {
                    self.hub.close(&self.target.id);
                }
                _ => {}
            }
        }
        while let Some(to) = self.tab.take_navigation() {
            let going = Going {
                url: to.url.to_string(),
                form: to.form,
                referrer: Some(self.url.clone()),
            };
            if !matches!(to.target.as_str(), "" | "_self" | "_top" | "_parent") {
                self.popup(going);
                continue;
            }
            let reason = if going.form.is_some() {
                "formSubmissionPost"
            } else {
                "anchorClick"
            };
            self.ears.emit(
                "Page.frameRequestedNavigation",
                &json!({
                    "frameId": self.target.id,
                    "reason": reason,
                    "url": going.url,
                    "disposition": "currentTab",
                }),
            );
            self.go(going, Step::Push, None);
        }
    }

    fn popup(&mut self, going: Going) {
        let made = self.hub.create(New {
            url: going.url,
            form: going.form,
            referrer: going.referrer.or_else(|| Some(self.url.clone())),
            context: Some(self.target.context.clone()),
            opener: Some(self.target.id.clone()),
            maker: self.target.maker,
            size: Some((self.options.viewport.width, self.options.viewport.height)),
        });
        if let Err(err) = made {
            tracing::warn!("a page could not open another: {err}");
        }
    }

    /// Notices a new title and a quiet network. Returns how long the page
    /// may sleep.
    fn look(&mut self) -> Duration {
        let mut rest = LONG;
        let since = self.titled.elapsed();
        if since >= TITLE_EVERY {
            self.titled = Instant::now();
            let title = self.tab.title();
            self.hub.describe(&self.target, self.url.as_str(), &title);
            if let Some(entry) = self.entries.get_mut(self.current) {
                entry.title = title;
            }
        } else {
            rest = rest.min(TITLE_EVERY - since);
        }
        if self.ears.loaded.get().is_none() {
            self.quiet = None;
            return rest;
        }
        if self.tab.requests_in_flight() > 0 {
            self.quiet = None;
            return rest;
        }
        let quiet = self.quiet.get_or_insert_with(Instant::now).elapsed();
        if quiet < QUIET {
            return rest.min(QUIET - quiet);
        }
        self.ears.loaded.set(None);
        for name in ["networkAlmostIdle", "networkIdle"] {
            let details =
                json!({ "frameId": self.target.id, "loaderId": self.loader, "name": name });
            self.ears.lifecycle(details);
        }
        rest
    }

    // -------------------------------------------------------- navigation

    /// Gives up the navigation under way.
    fn stop(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if let Some(task) = pending.task {
            task.abort();
            pending
                .watch
                .gave_up(&pending.loader, "Document", "net::ERR_ABORTED", true);
        }
        self.landed(pending.reply, &pending.loader, Some("net::ERR_ABORTED"));
    }

    fn landed(&self, reply: Option<Client>, loader: &str, error: Option<&str>) {
        let Some((session, id)) = reply else { return };
        let mut result = json!({ "frameId": self.target.id, "loaderId": loader });
        if let Some(error) = error {
            result["errorText"] = error.into();
        }
        self.hub.answer(session, id, Ok(result));
    }

    /// Starts going somewhere. The page stays until the document arrives.
    fn go(&mut self, going: Going, step: Step, reply: Option<Client>) {
        self.stop();
        let loader = new_id();
        let Ok(url) = Url::parse(&going.url) else {
            if let Some((session, id)) = reply {
                let err = CdpError::failed("Cannot navigate to invalid URL");
                self.hub.answer(session, id, Err(err));
            }
            return;
        };
        self.options
            .headers
            .clone_from(&lock(&self.target.network).headers);
        let local = match url.scheme() {
            "about" => Some(String::new()),
            "data" => match data_url::DataUrl::process(url.as_str())
                .ok()
                .and_then(|data| Some((data.mime_type().to_string(), data.decode_to_vec().ok()?.0)))
            {
                Some((kind, body)) => {
                    let body = String::from_utf8_lossy(&body).into_owned();
                    let html = kind.starts_with("text/html");
                    Some(if html { body } else { plain(&body) })
                }
                None => {
                    self.landed(reply, &loader, Some("net::ERR_INVALID_URL"));
                    return;
                }
            },
            "http" | "https" => None,
            _ => {
                self.landed(reply, &loader, Some("net::ERR_UNKNOWN_URL_SCHEME"));
                return;
            }
        };
        if let Some(html) = local {
            self.loader = loader;
            self.show(url, &html, step, reply);
            return;
        }
        let watch = Watch::new(
            Arc::clone(&self.hub),
            Arc::clone(&self.target),
            loader.clone(),
            url.to_string(),
            &self.options,
        );
        let mut headers = Vec::new();
        let referrer = going
            .referrer
            .filter(|url| matches!(url.scheme(), "http" | "https"));
        if going.form.is_some() {
            headers.push((
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            ));
        }
        let request = FileRequest {
            url,
            method: if going.form.is_some() { "POST" } else { "GET" }.to_owned(),
            headers,
            body: going.form.map(String::into_bytes),
            kind: FileKind::Other,
        };
        let task = {
            let (watch, options) = (watch.clone(), self.options.clone());
            let (target, loader) = (Arc::clone(&self.target), loader.clone());
            self.hub.runtime().spawn(async move {
                let result = Box::new(watch.document(request, referrer, &options).await);
                target.order(Order::Arrived { loader, result });
            })
        };
        self.pending = Some(Pending {
            loader,
            step,
            reply,
            task: Some(task),
            watch,
        });
    }

    fn arrived(&mut self, pending: Pending, result: Result<(Url, RawResponse), String>) {
        let error = match result {
            Ok((url, answer)) => {
                if let Some(html) = shown(&url, answer) {
                    self.loader = pending.loader;
                    self.show(url, &html, pending.step, pending.reply);
                    return;
                }
                "net::ERR_ABORTED".to_owned()
            }
            Err(error) => error,
        };
        self.landed(pending.reply, &pending.loader, Some(&error));
    }

    /// Replaces the document.
    fn show(&mut self, url: Url, html: &str, step: Step, reply: Option<Client>) {
        self.documents += 1;
        self.url = url;
        self.enter(step, 0.0);
        let waiting = std::mem::take(&mut *self.ears.waiting.borrow_mut());
        for (session, id) in waiting.into_values().flatten() {
            let err = CdpError::failed("Execution context was destroyed.");
            self.hub.answer(session, id, Err(err));
        }
        self.ears.notes.borrow_mut().clear();
        self.quiet = None;

        let frame = self.target.id.clone();
        self.ears
            .emit("Page.frameStartedLoading", &json!({ "frameId": frame }));
        self.ears
            .emit("Runtime.executionContextsCleared", &json!({}));
        self.ears
            .lifecycle(json!({ "frameId": frame, "loaderId": self.loader, "name": "init" }));
        let origin = self.url.origin();
        let bare = without_hash(&self.url);
        let mut info = json!({
            "id": frame,
            "loaderId": self.loader,
            "url": bare.as_str(),
            "domainAndRegistry": "",
            "securityOrigin": if origin.is_tuple() { origin.ascii_serialization() } else { "://".to_owned() },
            "mimeType": "text/html",
            "secureContextType": "InsecureScheme",
            "crossOriginIsolatedContextType": "NotIsolated",
            "gatedAPIFeatures": [],
        });
        if let Some(hash) = self.url.fragment() {
            info["urlFragment"] = format!("#{hash}").into();
        }
        self.ears.emit(
            "Page.frameNavigated",
            &json!({ "frame": info, "type": "Navigation" }),
        );
        self.hub.describe(&self.target, self.url.as_str(), "");
        self.landed(reply, &self.loader, None);

        self.options.traffic = Some(Arc::new(Watch::new(
            Arc::clone(&self.hub),
            Arc::clone(&self.target),
            self.loader.clone(),
            self.url.to_string(),
            &self.options,
        )));
        let setup = self.setup().to_string();
        let ear = Box::new(Ear(Rc::clone(&self.ears)));
        if let Err(err) = self.tab.show(&self.url, html, &self.options, ear, &setup) {
            if self.tab.stopped() {
                return;
            }
            tracing::error!("a page did not open: {err}");
            return;
        }
        // Announces its contexts and runs what clients want run first.
        self.tab.turn();
    }

    fn setup(&self) -> Value {
        let mut worlds: Vec<&str> = Vec::new();
        for world in self.scripts.iter().filter_map(|s| s.world.as_deref()) {
            if !worlds.contains(&world) {
                worlds.push(world);
            }
        }
        let scripts: Vec<_> = self
            .scripts
            .iter()
            .map(|s| json!({ "source": s.source, "worldName": s.world }))
            .collect();
        let bindings: Vec<_> = self
            .bindings
            .iter()
            .map(|(name, world)| json!({ "name": name, "world": world }))
            .collect();
        let origin = self.url.origin().ascii_serialization();
        let local = lock(&self.target.shared.storage).area(&origin).to_vec();
        let session = self.ears.session_storage.borrow().area(&origin).to_vec();
        *self.ears.origin.borrow_mut() = origin;
        json!({
            "frameId": self.target.id,
            "loaderId": self.loader,
            "firstContext": self.documents * CONTEXTS,
            "worlds": worlds,
            "scripts": scripts,
            "bindings": bindings,
            "storage": {
                "local": local,
                "session": session,
            },
            "historyLength": self.entries.len(),
            "emulation": self.emulation,
        })
    }

    // ----------------------------------------------------------- history

    fn enter(&mut self, step: Step, state: f64) {
        let id = match step {
            Step::Push => {
                self.last_entry += 1;
                self.last_entry
            }
            Step::Replace => self.entries.get(self.current).map_or(0, |e| e.id),
            Step::To(at) => {
                self.current = at.min(self.entries.len().saturating_sub(1));
                self.entries.get(self.current).map_or(0, |e| e.id)
            }
        };
        let entry = Entry {
            id,
            url: self.url.to_string(),
            title: String::new(),
            document: self.documents,
            step: state,
        };
        if matches!(step, Step::Push) || self.entries.is_empty() {
            self.entries.truncate(self.current + 1);
            self.entries.push(entry);
            if self.entries.len() > MOST_ENTRIES {
                self.entries.remove(0);
            }
            self.current = self.entries.len() - 1;
        } else {
            self.entries[self.current] = entry;
        }
    }

    /// The document changed its address without leaving.
    fn moved(&mut self, details: &Value) {
        if let Some(url) = details["url"].as_str().and_then(|url| Url::parse(url).ok()) {
            self.url = url;
            let title = self.tab.title();
            self.hub.describe(&self.target, self.url.as_str(), &title);
        }
        let step = if details["push"] == true {
            Step::Push
        } else {
            Step::Replace
        };
        self.enter(step, details["step"].as_f64().unwrap_or(0.0));
    }

    fn go_by(&mut self, delta: i64) {
        if delta == 0 {
            self.reload(None);
            return;
        }
        let to = i64::try_from(self.current)
            .unwrap_or(0)
            .saturating_add(delta);
        if let Ok(to) = usize::try_from(to)
            && to < self.entries.len()
        {
            self.go_to(to, None);
        }
    }

    /// Goes to an entry. Returns whether it is in the same document.
    fn go_to(&mut self, at: usize, reply: Option<Client>) -> bool {
        let entry = &self.entries[at];
        if entry.document != self.documents {
            let going = Going::to(&entry.url);
            self.go(going, Step::To(at), reply);
            return false;
        }
        let delta = at as i64 - self.current as i64;
        let params = json!({ "url": entry.url, "step": entry.step, "delta": delta });
        if let Ok(url) = Url::parse(&entry.url) {
            self.url = url;
        }
        self.current = at;
        if let Err(err) = self.have("History.restore", &params) {
            tracing::debug!("history: {err}");
        }
        true
    }

    fn reload(&mut self, reply: Option<Client>) {
        let going = Going::to(self.url.as_str());
        self.go(going, Step::Replace, reply);
    }

    // ---------------------------------------------------------- commands

    /// Carries out a command. `None` means the answer comes separately.
    fn command(
        &mut self,
        client: Client,
        method: &str,
        raw: String,
    ) -> Result<Option<Value>, CdpError> {
        let (session, _) = client;
        // These are for the page itself and may be large, so they are not
        // looked at here.
        if matches!(
            method,
            "Runtime.evaluate"
                | "Runtime.callFunctionOn"
                | "Runtime.awaitPromise"
                | "Runtime.getProperties"
                | "Runtime.releaseObject"
                | "Runtime.releaseObjectGroup"
                | "Runtime.getHeapUsage"
                | "Page.createIsolatedWorld"
                | "Page.setDocumentContent"
                | "Page.getLayoutMetrics"
                | "DOM.getDocument"
                | "DOM.describeNode"
                | "DOM.requestNode"
                | "DOM.resolveNode"
                | "DOM.querySelector"
                | "DOM.querySelectorAll"
                | "DOM.getOuterHTML"
                | "DOM.setOuterHTML"
                | "DOM.getAttributes"
                | "DOM.setAttributeValue"
                | "DOM.removeAttribute"
                | "DOM.removeNode"
                | "DOM.getFrameOwner"
                | "DOM.getContentQuads"
                | "DOM.getBoxModel"
                | "DOM.getNodeForLocation"
                | "DOM.scrollIntoViewIfNeeded"
                | "DOM.focus"
                | "Accessibility.queryAXTree"
                | "Input.insertText"
                | "Input.dispatchMouseEvent"
                | "Input.dispatchKeyEvent"
                | "Input.dispatchTouchEvent"
                | "Performance.getMetrics"
        ) {
            self.pass(client, method, &raw)?;
            return Ok(None);
        }
        let params: Value =
            serde_json::from_str(&raw).map_err(|err| CdpError::InvalidParams(err.to_string()))?;
        drop(raw);
        let done = Ok(Some(json!({})));
        match method {
            "Runtime.enable" => {
                if self.hub.enable(session, "Runtime", true) {
                    let list = self.have("Runtime.contexts", &params)?;
                    for context in list["contexts"].as_array().into_iter().flatten() {
                        let params = json!({ "context": context });
                        let method = "Runtime.executionContextCreated";
                        self.hub.emit_to(session, method, &params);
                    }
                }
                done
            }
            "Page.enable"
            | "Network.enable"
            | "DOM.enable"
            | "Log.enable"
            | "Security.enable"
            | "Performance.enable"
            | "Inspector.enable"
            | "CSS.enable"
            | "Audits.enable"
            | "Accessibility.enable"
            | "Page.disable"
            | "Network.disable"
            | "DOM.disable"
            | "Log.disable"
            | "Security.disable"
            | "Performance.disable"
            | "Inspector.disable"
            | "CSS.disable"
            | "Audits.disable"
            | "Accessibility.disable"
            | "Runtime.disable" => {
                let (domain, verb) = method.split_once('.').unwrap_or((method, ""));
                self.hub.enable(session, domain, verb == "enable");
                done
            }
            // About things a headless browser does not have or need.
            "Page.bringToFront"
            | "Page.setFontFamilies"
            | "Page.setFontSizes"
            | "Page.setInputVisualization"
            | "Page.setDownloadBehavior"
            | "Page.setWebLifecycleState"
            | "Page.setAdBlockingEnabled"
            | "Page.setBypassCSP"
            | "Page.resetNavigationHistory"
            | "Network.setCacheDisabled"
            | "Network.setBypassServiceWorker"
            | "Network.setAttachDebugStack"
            | "Network.clearBrowserCache"
            | "Log.clear"
            | "Log.startViolationsReport"
            | "Log.stopViolationsReport"
            | "Runtime.discardConsoleEntries"
            | "Runtime.setAsyncCallStackDepth"
            | "Emulation.setFocusEmulationEnabled"
            | "Emulation.setDefaultBackgroundColorOverride"
            | "Emulation.setScrollbarsHidden"
            | "Emulation.setCPUThrottlingRate"
            | "Emulation.setEmitTouchEventsForMouse"
            | "Emulation.setAutoDarkModeOverride"
            | "Emulation.clearIdleOverride"
            | "Emulation.clearGeolocationOverride"
            | "Performance.setTimeDomain"
            | "HeapProfiler.collectGarbage" => done,
            "Security.setIgnoreCertificateErrors" if params["ignore"] != true => done,
            "Security.setIgnoreCertificateErrors" => {
                Err(CdpError::Unsupported("Ignoring certificate errors"))
            }
            "Runtime.runIfWaitingForDebugger" => {
                self.hub.unhold(session);
                done
            }
            "Runtime.addBinding" => {
                let name = text(&params, "name")?.to_owned();
                if params["executionContextId"].is_null() {
                    let world = params["executionContextName"].as_str().map(str::to_owned);
                    let binding = (name, world);
                    if !self.bindings.contains(&binding) {
                        if self.bindings.len() >= MOST_SCRIPTS {
                            return Err(CdpError::Limit("bindings"));
                        }
                        self.bindings.push(binding);
                    }
                }
                self.pass(client, method, &params.to_string())?;
                Ok(None)
            }
            "Runtime.removeBinding" => {
                let name = text(&params, "name")?;
                self.bindings.retain(|(known, _)| known != name);
                done
            }
            "Page.navigate" => {
                self.navigate(client, &params)?;
                Ok(None)
            }
            "Page.reload" => {
                // Clients wait for the new page, not for this answer.
                self.hub.answer(session, client.1, Ok(json!({})));
                self.reload(None);
                Ok(None)
            }
            // Clients expect nothing of a page that has yet to go somewhere,
            // and know it by this address.
            "Page.getFrameTree" => {
                let mut tree = self.have(method, &params)?;
                if self.first.is_some() {
                    tree["frameTree"]["frame"]["url"] = ":".into();
                }
                Ok(Some(tree))
            }
            "Page.stopLoading" => {
                self.stop();
                done
            }
            "Page.getNavigationHistory" => {
                let entries: Vec<_> = self
                    .entries
                    .iter()
                    .map(|e| {
                        json!({
                            "id": e.id,
                            "url": e.url,
                            "userTypedURL": e.url,
                            "title": e.title,
                            "transitionType": "typed",
                        })
                    })
                    .collect();
                Ok(Some(
                    json!({ "currentIndex": self.current, "entries": entries }),
                ))
            }
            "Page.navigateToHistoryEntry" => {
                let id = params["entryId"].as_u64();
                let at = self.entries.iter().position(|e| Some(e.id) == id);
                let at = at.ok_or_else(|| CdpError::failed("No entry with passed id"))?;
                self.hub.answer(session, client.1, Ok(json!({})));
                self.go_to(at, None);
                Ok(None)
            }
            "Page.addScriptToEvaluateOnNewDocument" => self.add_script(&params).map(Some),
            "Page.removeScriptToEvaluateOnNewDocument" => {
                let id = text(&params, "identifier")?;
                self.scripts.retain(|script| script.id != id);
                done
            }
            "Page.setLifecycleEventsEnabled" => {
                let on = params["enabled"] == true;
                self.hub.hear_lifecycle(session, on);
                if on {
                    for past in &*self.ears.lifecycle.borrow() {
                        self.hub.emit_to(session, "Page.lifecycleEvent", past);
                    }
                }
                done
            }
            "Page.setInterceptFileChooserDialog" => {
                self.hub.hear_choosers(session, params["enabled"] == true);
                done
            }
            "Page.captureScreenshot" => self.capture(&params).map(Some),
            "Page.printToPDF" => self.print(&params).map(Some),
            "IO.read" => self.read_stream(&params).map(Some),
            "IO.close" => {
                self.stream = None;
                done
            }
            "Page.startScreencast" => Err(CdpError::Unsupported("Recording the screen")),
            "DOM.setFileInputFiles" => {
                let files = self.files(&params)?;
                let mut params = params;
                params["files"] = files;
                self.pass(client, "DOM.setFiles", &params.to_string())?;
                Ok(None)
            }
            _ if method.starts_with("Network.") || method.starts_with("Storage.") => {
                self.network(method, params).map(Some)
            }
            _ if method.starts_with("Emulation.") => self.emulate(method, &params).map(Some),
            _ => Err(CdpError::UnknownMethod(method.to_owned())),
        }
    }

    fn navigate(&mut self, client: Client, params: &Value) -> Result<(), CdpError> {
        let given = text(params, "url")?;
        let url =
            Url::parse(given).map_err(|_| CdpError::failed("Cannot navigate to invalid URL"))?;
        if params["frameId"]
            .as_str()
            .is_some_and(|frame| frame != self.target.id)
        {
            return Err(CdpError::Unsupported("Navigating a child frame"));
        }
        // To another place in the same document.
        if url.fragment().is_some()
            && url != self.url
            && without_hash(&url) == without_hash(&self.url)
        {
            self.stop();
            let source = format!("location.href = {}", Value::from(url.as_str()));
            self.have(
                "Runtime.evaluate",
                &json!({ "expression": source, "returnByValue": true }),
            )?;
            self.hub
                .answer(client.0, client.1, Ok(json!({ "frameId": self.target.id })));
            return Ok(());
        }
        let referrer = params["referrer"]
            .as_str()
            .and_then(|url| Url::parse(url).ok());
        let going = Going {
            url: url.into(),
            form: None,
            referrer,
        };
        self.go(going, Step::Push, Some(client));
        Ok(())
    }

    fn add_script(&mut self, params: &Value) -> Result<Value, CdpError> {
        let source = text(params, "source")?.to_owned();
        let size: usize = self.scripts.iter().map(|s| s.source.len()).sum();
        if self.scripts.len() >= MOST_SCRIPTS || size + source.len() > MOST_SCRIPT_BYTES {
            return Err(CdpError::Limit("scripts for new documents"));
        }
        let world = params["worldName"].as_str().filter(|name| !name.is_empty());
        let world = world.map(str::to_owned);
        if let Some(name) = &world {
            self.have("Page.addWorld", &json!({ "name": name }))?;
        }
        if params["runImmediately"] == true {
            if let Some(name) = &world {
                self.have("Page.createIsolatedWorld", &json!({ "worldName": name }))?;
            }
            let script = json!({ "source": source, "worldName": world });
            self.have("Page.runScripts", &json!({ "scripts": [script] }))?;
        }
        self.last_script += 1;
        let id = self.last_script.to_string();
        self.scripts.push(Script {
            id: id.clone(),
            source,
            world,
        });
        Ok(json!({ "identifier": id }))
    }

    fn capture(&mut self, params: &Value) -> Result<Value, CdpError> {
        let kind = match params["format"].as_str().unwrap_or("png") {
            "png" => "image/png",
            "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => {
                return Err(CdpError::InvalidParams(
                    "format: png, jpeg or webp expected".into(),
                ));
            }
        };
        #[derive(Deserialize)]
        struct Clip {
            x: f64,
            y: f64,
            width: f64,
            height: f64,
            #[serde(default = "one")]
            scale: f64,
        }
        fn one() -> f64 {
            1.0
        }
        let clip = match &params["clip"] {
            Value::Null if params["captureBeyondViewport"] == true => {
                let metrics = self.have("Page.getLayoutMetrics", &json!({}))?;
                read(&metrics["cssContentSize"])?
            }
            Value::Null => {
                let metrics = self.have("Page.getLayoutMetrics", &json!({}))?;
                let view = &metrics["cssVisualViewport"];
                let number = |name: &str| view[name].as_f64().unwrap_or(0.0);
                Clip {
                    x: number("pageX"),
                    y: number("pageY"),
                    width: number("clientWidth"),
                    height: number("clientHeight"),
                    scale: 1.0,
                }
            }
            clip => read(clip)?,
        };
        let area = Area {
            x: clip.x,
            y: clip.y,
            width: clip.width,
            height: clip.height,
            scale: clip.scale,
        };
        let quality = params["quality"].as_f64().unwrap_or(80.0).clamp(0.0, 100.0) / 100.0;
        let file = self
            .tab
            .picture(&self.options, area, kind, quality)
            .map_err(|err| CdpError::failed(format!("Unable to capture screenshot: {err}")))?;
        Ok(json!({ "data": BASE64_STANDARD.encode(file) }))
    }

    fn print(&mut self, params: &Value) -> Result<Value, CdpError> {
        if params["transferMode"] == "ReturnAsStream" {
            let file = self.printed(params)?;
            // Only the last one is kept, for clients that never close it.
            let id = self.stream.as_ref().map_or(1, |stream| stream.id + 1);
            self.stream = Some(Stream { id, file, at: 0 });
            return Ok(json!({ "data": "", "stream": id.to_string() }));
        }
        Ok(json!({ "data": BASE64_STANDARD.encode(self.printed(params)?) }))
    }

    /// The page as a PDF document. Chrome's sizes are inches.
    fn printed(&mut self, params: &Value) -> Result<Vec<u8>, CdpError> {
        let number = |name: &str, or: f64| {
            let value = params[name].as_f64().unwrap_or(or);
            if value.is_finite() && value >= 0.0 {
                Ok(value)
            } else {
                Err(CdpError::InvalidParams(format!("{name} is not valid")))
            }
        };
        let (width, height) = (number("paperWidth", 8.5)?, number("paperHeight", 11.0)?);
        let landscape = params["landscape"] == true;
        let scale = number("scale", 1.0)?;
        if !(0.1..=2.0).contains(&scale) || width == 0.0 || height == 0.0 {
            return Err(CdpError::InvalidParams("the size is not valid".into()));
        }
        // There is one margin for all sides: the widest asked for.
        let mut margin = 0.0_f64;
        for side in ["marginTop", "marginBottom", "marginLeft", "marginRight"] {
            margin = margin.max(number(side, 0.4)?);
        }
        let across = if landscape { height } else { width };
        let view = ((across - 2.0 * margin) * 96.0 / scale).round();
        let paper = PdfOptions {
            size: Some([width * 25.4, height * 25.4]),
            landscape,
            margin: margin * 25.4,
            width: Some(view.max(0.0) as u32),
            ..PdfOptions::default()
        };
        self.tab
            .pdf(&self.options, &paper)
            .map_err(|err| CdpError::failed(format!("Printing failed: {err}")))
    }

    /// Hands out the next part of a printed document.
    fn read_stream(&mut self, params: &Value) -> Result<Value, CdpError> {
        let id = text(params, "handle")?;
        let stream = self.stream.as_mut().filter(|s| s.id.to_string() == id);
        let stream = stream.ok_or_else(|| CdpError::failed("Invalid stream handle"))?;
        let most = params["size"].as_u64().unwrap_or(MOST_STREAMED);
        let most = most.clamp(1, MOST_STREAMED) as usize;
        let end = stream.file.len().min(stream.at + most);
        let part = &stream.file[stream.at..end];
        let answer = json!({
            "base64Encoded": true,
            "data": BASE64_STANDARD.encode(part),
            "eof": part.is_empty(),
        });
        stream.at = end;
        Ok(answer)
    }

    /// Reads files for an upload.
    fn files(&self, params: &Value) -> Result<Value, CdpError> {
        let paths: Vec<String> = read(&params["files"])?;
        if paths.is_empty() {
            return Ok(json!([]));
        }
        if !self.hub.options.allow_files {
            return Err(CdpError::failed(
                "Reading files of the server's machine is off. Send their contents instead",
            ));
        }
        if paths.len() > MOST_FILES {
            return Err(CdpError::Limit("files"));
        }
        let mut left = MOST_FILE_BYTES;
        let mut files = Vec::new();
        for path in &paths {
            let failed = |err: std::io::Error| CdpError::failed(format!("{path}: {err}"));
            let path = Path::new(path);
            let about = std::fs::metadata(path).map_err(failed)?;
            // Reading a pipe or device may never end.
            if !about.is_file() {
                return Err(CdpError::failed(format!(
                    "{} is not a file",
                    path.display()
                )));
            }
            left = left
                .checked_sub(about.len())
                .ok_or(CdpError::Limit("bytes in files"))?;
            let data = std::fs::read(path).map_err(failed)?;
            let ending = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            files.push(json!({
                "name": path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                "type": kind_of(ending),
                "data": BASE64_STANDARD.encode(data),
            }));
        }
        Ok(files.into())
    }

    fn network(&mut self, method: &str, mut params: Value) -> Result<Value, CdpError> {
        let jar = &self.target.shared.jar;
        let done = Ok(json!({}));
        match method {
            "Network.setExtraHTTPHeaders" => {
                let given = params["headers"].as_object();
                let given = given
                    .ok_or_else(|| CdpError::InvalidParams("headers: object expected".into()))?;
                let mut headers = Vec::new();
                for (name, value) in given.iter().take(1000) {
                    let value = value.as_str().unwrap_or_default();
                    let valid = http::HeaderName::from_bytes(name.as_bytes()).is_ok()
                        && http::HeaderValue::from_str(value).is_ok();
                    if !valid {
                        return Err(CdpError::InvalidParams(format!(
                            "header {name:?} is not valid"
                        )));
                    }
                    headers.push((name.clone(), value.to_owned()));
                }
                lock(&self.target.network).headers = headers;
                done
            }
            "Network.setUserAgentOverride" => {
                self.emulate("Emulation.setUserAgentOverride", &params)
            }
            "Network.emulateNetworkConditions" | "Network.overrideNetworkState" => {
                lock(&self.target.network).offline = params["offline"] == true;
                done
            }
            "Network.emulateNetworkConditionsByRule" => {
                let mut rules = params["matchedNetworkConditions"]
                    .as_array()
                    .into_iter()
                    .flatten();
                let offline =
                    rules.any(|rule| rule["offline"] == true) || params["offline"] == true;
                lock(&self.target.network).offline = offline;
                done
            }
            "Network.getCookies" => {
                let urls = match params["urls"].as_array() {
                    Some(urls) => urls
                        .iter()
                        .filter_map(|u| Url::parse(u.as_str()?).ok())
                        .collect(),
                    None => vec![self.url.clone()],
                };
                Ok(json!({ "cookies": cookies::for_urls(jar, &urls) }))
            }
            "Network.getAllCookies" | "Storage.getCookies" => {
                let list: Vec<_> = jar.list().iter().map(cookies::show).collect();
                Ok(json!({ "cookies": list }))
            }
            "Network.setCookie" => {
                let named = !params["url"].is_null() || !params["domain"].is_null();
                if !named {
                    params["url"] = self.url.as_str().into();
                }
                Ok(json!({ "success": cookies::set(jar, params)? }))
            }
            "Network.setCookies" | "Storage.setCookies" => {
                cookies::set_all(jar, &mut params)?;
                done
            }
            "Network.deleteCookies" => {
                cookies::delete(jar, &params)?;
                done
            }
            "Network.clearBrowserCookies" | "Storage.clearCookies" => {
                jar.remove(|_| true);
                done
            }
            "Storage.clearDataForOrigin" => {
                let origin = text(&params, "origin")?;
                let types = text(&params, "storageTypes")?;
                if types
                    .split(',')
                    .any(|kind| matches!(kind.trim(), "all" | "local_storage"))
                {
                    let origin = origin.trim_end_matches('/');
                    lock(&self.target.shared.storage).write(origin, None, None);
                }
                done
            }
            _ => Err(CdpError::UnknownMethod(method.to_owned())),
        }
    }

    fn emulate(&mut self, method: &str, params: &Value) -> Result<Value, CdpError> {
        let side = |name: &str| params[name].as_u64().unwrap_or(0).min(10_000) as u32;
        let change = match method {
            "Emulation.setDeviceMetricsOverride" | "Emulation.clearDeviceMetricsOverride" => {
                let usual = Viewport::default();
                let or = |given: u32, usual: u32| if given == 0 { usual } else { given };
                let ratio = params["deviceScaleFactor"].as_f64().filter(|r| *r > 0.0);
                let viewport = Viewport {
                    width: or(side("width"), usual.width),
                    height: or(side("height"), usual.height),
                    pixel_ratio: ratio.unwrap_or(1.0).clamp(0.25, 4.0) as f32,
                    mobile: params["mobile"] == true,
                };
                self.options.viewport = viewport;
                self.tab.set_viewport(viewport);
                let angle = params["screenOrientation"]["type"].as_str();
                json!({ "view": {
                    "width": viewport.width,
                    "height": viewport.height,
                    "scale": viewport.pixel_ratio,
                    "mobile": viewport.mobile,
                    "screenWidth": side("screenWidth"),
                    "screenHeight": side("screenHeight"),
                    "orientation": angle.and_then(|a| a.strip_suffix("Primary").or(a.strip_suffix("Secondary"))),
                }})
            }
            "Emulation.setEmulatedMedia" => json!({ "media": {
                "media": params["media"].as_str().unwrap_or_default(),
                "features": params["features"].as_array().cloned().unwrap_or_default(),
            }}),
            "Emulation.setTouchEmulationEnabled" => json!({ "touch": params["enabled"] == true }),
            "Emulation.setUserAgentOverride" => {
                let name = text(params, "userAgent")?;
                if http::HeaderValue::from_str(name).is_err() {
                    return Err(CdpError::InvalidParams("userAgent is not valid".into()));
                }
                self.options.user_agent = (!name.is_empty()).then(|| name.to_owned());
                let usual = || self.hub.browser.user_agent();
                json!({ "agent": {
                    "userAgent": self.options.user_agent.clone().unwrap_or_else(usual),
                    "platform": params["platform"],
                    "acceptLanguage": params["acceptLanguage"],
                }})
            }
            "Emulation.setLocaleOverride" => {
                let Some(locale) = params["locale"].as_str().filter(|l| !l.is_empty()) else {
                    return Ok(json!({}));
                };
                let mut agent = self.emulation.get("agent").cloned().unwrap_or(json!({}));
                agent["acceptLanguage"] = locale.replace('_', "-").into();
                json!({ "agent": agent })
            }
            "Emulation.setTimezoneOverride" if params["timezoneId"] == "" => return Ok(json!({})),
            "Emulation.setTimezoneOverride" => {
                return Err(CdpError::Unsupported("Another time zone"));
            }
            "Emulation.setGeolocationOverride" => {
                return Err(CdpError::Unsupported("Geolocation"));
            }
            "Emulation.setScriptExecutionDisabled" if params["value"] != true => {
                return Ok(json!({}));
            }
            "Emulation.setScriptExecutionDisabled" => {
                return Err(CdpError::Unsupported("Turning JavaScript off"));
            }
            _ => return Err(CdpError::UnknownMethod(method.to_owned())),
        };
        self.have("Emulation.apply", &change)?;
        if let Value::Object(change) = change {
            self.emulation.extend(change);
        }
        Ok(json!({}))
    }
}

/// The type of a file, by its ending.
fn kind_of(ending: &str) -> &'static str {
    match ending.to_ascii_lowercase().as_str() {
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "text/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "",
    }
}
