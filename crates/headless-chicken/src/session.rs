//! Sessions: a live page you drive step by step, like a user would.
//!
//! A [`Session`] keeps one page's JavaScript running between steps, so a
//! click can open a menu that the next step clicks into. Links, form
//! submissions and `location` changes load the next page in the same
//! session, with its own cookie jar.
//!
//! QuickJS is single-threaded, so each session owns a thread. Steps are
//! sent to it one at a time; the thread ends when the last [`Session`]
//! handle is dropped.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use headless_chicken_dom::{Document, ElementData, Link, NodeId};
use headless_chicken_js::{ActError, JsPage, Wait};
use headless_chicken_net::CookieJar;
use headless_chicken_render::RenderOptions;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use url::Url;

use crate::Error;
use crate::browser::Browser;
use crate::loader::{BatchFetcher, NetLoader, Preloads};
use crate::stop::{Leash, Stop};

/// Most steps accepted by one [`Browser::run`].
pub const MAX_STEPS: usize = 200;
/// Most page loads one step may cause (form posts, then script redirects).
pub const MAX_HOPS: usize = 10;
/// Pages remembered for `back`.
const MAX_HISTORY: usize = 50;
/// Most elements a `snapshot` lists.
pub const MAX_SNAPSHOT_ELEMENTS: usize = 500;

/// One thing to do in a session. Serialized with an `action` tag, e.g.
/// `{"action": "click", "selector": "text=Sign in"}`.
///
/// Selectors are CSS, or `text=…` to find a link, button or other control
/// by its visible text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Step {
    /// Load a URL, running its scripts as `wait` asks.
    Goto {
        /// Absolute URL.
        url: String,
        /// `wait_until`, `wait_for`, `wait_ms`.
        #[serde(flatten)]
        wait: Wait,
    },
    /// Click an element: runs its handlers, follows links, submits forms,
    /// toggles checkboxes.
    Click {
        /// The element.
        selector: String,
    },
    /// Move the pointer over an element (`mouseover`, `mouseenter`).
    Hover {
        /// The element.
        selector: String,
    },
    /// Type text after the field's current value, one key at a time.
    Type {
        /// The field.
        selector: String,
        /// Text to type; `\n` presses Enter.
        text: String,
    },
    /// Replace a field's value by typing.
    Fill {
        /// The field.
        selector: String,
        /// The new value.
        text: String,
    },
    /// Choose an option of a `<select>` by value or visible text.
    Select {
        /// The `<select>`.
        selector: String,
        /// Option value or text.
        value: String,
    },
    /// Make sure a checkbox or radio button is checked.
    Check {
        /// The input.
        selector: String,
    },
    /// Make sure a checkbox is unchecked.
    Uncheck {
        /// The input.
        selector: String,
    },
    /// Press a key (`Enter`, `Escape`, `ArrowDown`, …) on an element, or on
    /// the focused one.
    Press {
        /// Key name, as in `KeyboardEvent.key`.
        key: String,
        /// The element; the focused element when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
    /// Submit the form an element belongs to.
    Submit {
        /// The form or a field in it.
        selector: String,
    },
    /// Fire `scroll` events (infinite lists load more on scroll).
    Scroll,
    /// Keep the page running: until `wait_for` matches, or for `wait_ms`
    /// of virtual time.
    Wait {
        /// `wait_for`, `wait_ms`.
        #[serde(flatten)]
        wait: Wait,
    },
    /// Run JavaScript in the page and return its value as JSON.
    Eval {
        /// Script source; a returned promise is awaited.
        script: String,
    },
    /// Read data from the page.
    Extract {
        /// CSS selectors; each one's matches are returned under its key.
        #[serde(default)]
        selectors: Vec<String>,
        /// Include every link.
        #[serde(default)]
        links: bool,
        /// Include the visible text.
        #[serde(default)]
        text: bool,
        /// Include the page's HTML as it is after its scripts ran.
        #[serde(default)]
        html: bool,
        /// Include the page as Markdown.
        #[serde(default)]
        markdown: bool,
        /// Include every table as rows of text.
        #[serde(default)]
        tables: bool,
        /// Include what the page says about itself: description, social media
        /// cards, icons, structured data.
        #[serde(default)]
        metadata: bool,
    },
    /// List the elements a user can interact with, each with a selector
    /// that finds it again. Made for agents deciding what to do next.
    Snapshot,
    /// Render the page to a picture.
    Screenshot {
        /// Size, scale and full-page settings.
        #[serde(flatten)]
        render: RenderOptions,
        /// Where the CLI writes the file; ignored elsewhere.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Go back to the previous page (it is loaded again).
    Back,
}

impl Step {
    /// The `action` tag.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Goto { .. } => "goto",
            Self::Click { .. } => "click",
            Self::Hover { .. } => "hover",
            Self::Type { .. } => "type",
            Self::Fill { .. } => "fill",
            Self::Select { .. } => "select",
            Self::Check { .. } => "check",
            Self::Uncheck { .. } => "uncheck",
            Self::Press { .. } => "press",
            Self::Submit { .. } => "submit",
            Self::Scroll => "scroll",
            Self::Wait { .. } => "wait",
            Self::Eval { .. } => "eval",
            Self::Extract { .. } => "extract",
            Self::Snapshot => "snapshot",
            Self::Screenshot { .. } => "screenshot",
            Self::Back => "back",
        }
    }
}

/// Why a step failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepError {
    /// Stable code, e.g. `element_not_found`.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

impl StepError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

impl From<Error> for StepError {
    fn from(err: Error) -> Self {
        Self::new(err.code(), err.to_string())
    }
}

impl From<ActError> for StepError {
    fn from(err: ActError) -> Self {
        Self::new(err.code(), err.to_string())
    }
}

impl From<headless_chicken_net::FetchError> for StepError {
    fn from(err: headless_chicken_net::FetchError) -> Self {
        Error::from(err).into()
    }
}

impl From<headless_chicken_dom::DomError> for StepError {
    fn from(err: headless_chicken_dom::DomError) -> Self {
        Error::from(err).into()
    }
}

/// An element a user can interact with, as listed by `snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotElement {
    /// A CSS selector that finds this element in the current page.
    pub selector: String,
    /// Tag name.
    pub tag: String,
    /// What it is for a user: `link`, `button`, `textbox`, `checkbox`, …
    pub role: String,
    /// Visible text, value or label (trimmed to 160 characters).
    pub text: String,
    /// Link target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// Form field name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Current value of a field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Size of a screenshot taken by a step; the PNG is in [`StepResult::png`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShotInfo {
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// PNG size in bytes.
    pub bytes: usize,
}

/// What one step did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    /// The step's `action`.
    pub action: String,
    /// Whether it succeeded.
    pub ok: bool,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StepError>,
    /// URL of the page after the step.
    pub url: String,
    /// Title of the page after the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// True when the step loaded a new page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub navigated: bool,
    /// HTTP status of the page, when the step loaded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Whether `wait_for` matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<bool>,
    /// `eval` result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// `extract` matches per selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<BTreeMap<String, Vec<ElementData>>>,
    /// `extract` links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<Link>>,
    /// `extract` text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The HTML, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// The page as Markdown, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    /// The tables, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<Vec<headless_chicken_dom::Table>>,
    /// What the page says about itself, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<headless_chicken_dom::Metadata>,
    /// `snapshot` elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<SnapshotElement>>,
    /// `screenshot` size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<ShotInfo>,
    /// The `screenshot` PNG (not serialized; the API and CLI deliver it).
    #[serde(skip)]
    pub png: Option<Vec<u8>>,
    /// JavaScript errors the page reported during this step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub js_errors: Vec<String>,
    /// Wall-clock time for the step, in milliseconds.
    pub elapsed_ms: f64,
}

/// What [`Browser::run`] did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    /// True when every step succeeded.
    pub ok: bool,
    /// URL of the last page.
    pub url: String,
    /// Title of the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// One result per step that ran; steps after a failure are not run.
    pub steps: Vec<StepResult>,
    /// Wall-clock time for everything, in milliseconds.
    pub total_ms: f64,
}

struct Job {
    step: Step,
    reply: oneshot::Sender<StepResult>,
}

/// A live page that runs steps. Cheap to clone; clones drive the same page.
#[derive(Clone, Debug)]
pub struct Session {
    jobs: mpsc::Sender<Job>,
    /// Dropped with the last clone, which also ends a step still running.
    _leash: Arc<Leash>,
}

impl Session {
    pub(crate) fn start(browser: Browser) -> Result<Self, Error> {
        let (jobs, mut queue) = mpsc::channel::<Job>(1);
        let runtime = Handle::try_current().map_err(|e| Error::Session(e.to_string()))?;
        let leash = Leash::new();
        let stop = leash.stop();
        std::thread::Builder::new()
            .name("headless-chicken-session".into())
            .spawn(move || {
                let mut driver = Driver {
                    browser,
                    stop,
                    runtime,
                    jar: CookieJar::new(),
                    page: None,
                    history: Vec::new(),
                    last_shot: None,
                };
                while let Some(job) = queue.blocking_recv() {
                    let result = driver.run(job.step);
                    // The caller may have given up waiting; that's fine.
                    let _ = job.reply.send(result);
                }
            })
            .map_err(|e| Error::Session(e.to_string()))?;
        Ok(Self {
            jobs,
            _leash: Arc::new(leash),
        })
    }

    /// Runs one step and reports what it did. Never fails as a whole: a
    /// step that cannot be done comes back with `ok: false` and an error.
    pub async fn step(&self, step: Step) -> StepResult {
        let action = step.name().to_owned();
        let (reply, result) = oneshot::channel();
        if self.jobs.send(Job { step, reply }).await.is_err() {
            return closed(action);
        }
        result.await.unwrap_or_else(|_| closed(action))
    }
}

fn closed(action: String) -> StepResult {
    StepResult {
        action,
        error: Some(StepError::new("session_closed", "the session has ended")),
        ..Default::default()
    }
}

struct Live {
    url: Url,
    js: JsPage,
}

/// Who started a navigation. Sites learn where a link or form was, but not
/// which page was open before someone typed an address.
enum Origin {
    /// A link, form or script of the open page.
    Page,
    /// A `goto` or `back` step.
    User {
        /// Whether `back` returns to the page open now.
        remember: bool,
    },
}

/// Owns the page on the session thread.
struct Driver {
    browser: Browser,
    stop: Stop,
    runtime: Handle,
    jar: CookieJar,
    page: Option<Live>,
    history: Vec<Url>,
    /// The last screenshot and a hash of the HTML it shows, so a page that
    /// has not changed is not drawn again.
    last_shot: Option<(
        blake3::Hash,
        RenderOptions,
        headless_chicken_render::Screenshot,
    )>,
}

/// What a step produced besides success.
#[derive(Default)]
struct Outcome {
    status: Option<u16>,
    navigated: bool,
    result: StepResult,
}

fn screenshot_outcome(shot: &headless_chicken_render::Screenshot) -> Outcome {
    Outcome {
        result: StepResult {
            screenshot: Some(ShotInfo {
                width: shot.width,
                height: shot.height,
                bytes: shot.png.len(),
            }),
            png: Some(shot.png.clone()),
            ..Default::default()
        },
        ..Default::default()
    }
}

impl Driver {
    fn run(&mut self, step: Step) -> StepResult {
        let started = Instant::now();
        let action = step.name().to_owned();
        let errors_before = self.js_error_count();
        let outcome = self.dispatch(step);
        let errors_after = self.page.as_ref().map(|p| p.js.report().errors);
        let (mut result, error) = match outcome {
            Ok(outcome) => {
                let mut result = outcome.result;
                result.navigated = outcome.navigated;
                result.status = outcome.status;
                (result, None)
            }
            Err(err) => (StepResult::default(), Some(err)),
        };
        result.action = action;
        result.ok = error.is_none();
        result.error = error;
        if let Some(page) = &self.page {
            result.url = page.url.to_string();
            result.title = page.js.document().title();
        }
        if let Some(errors) = errors_after {
            // A navigation starts a fresh error list.
            let skip = if result.navigated { 0 } else { errors_before };
            result.js_errors = errors.into_iter().skip(skip).collect();
        }
        result.elapsed_ms = crate::browser::ms(started.elapsed());
        result
    }

    fn js_error_count(&self) -> usize {
        self.page.as_ref().map_or(0, |p| p.js.report().errors.len())
    }

    fn page(&mut self) -> Result<&mut Live, StepError> {
        self.page
            .as_mut()
            .ok_or_else(|| StepError::new("no_page", "no page is open yet; start with goto"))
    }

    fn dispatch(&mut self, step: Step) -> Result<Outcome, StepError> {
        match step {
            Step::Goto { url, wait } => {
                let url = Url::parse(&url).map_err(|e| {
                    StepError::from(Error::InvalidUrl {
                        url: url.clone(),
                        reason: e.to_string(),
                    })
                })?;
                if let Some(css) = &wait.wait_for {
                    Document::parse("", None).count(css)?;
                }
                let status = self.navigate(url, None, &wait, Origin::User { remember: true })?;
                let found = self
                    .page
                    .as_ref()
                    .and_then(|p| p.js.report().wait_for_found);
                if found == Some(false) {
                    let css = wait.wait_for.unwrap_or_default();
                    return Err(StepError::new(
                        "wait_timeout",
                        format!("`{css}` did not appear within the wait"),
                    ));
                }
                Ok(Outcome {
                    status: Some(status),
                    navigated: true,
                    result: StepResult {
                        found,
                        ..Default::default()
                    },
                })
            }
            Step::Click { selector } => self.act("click", Some(&selector), ""),
            Step::Hover { selector } => self.act("hover", Some(&selector), ""),
            Step::Type { selector, text } => self.act("type", Some(&selector), &text),
            Step::Fill { selector, text } => self.act("fill", Some(&selector), &text),
            Step::Select { selector, value } => self.act("select", Some(&selector), &value),
            Step::Check { selector } => self.act("check", Some(&selector), ""),
            Step::Uncheck { selector } => self.act("uncheck", Some(&selector), ""),
            Step::Press { key, selector } => self.act("press", selector.as_deref(), &key),
            Step::Submit { selector } => self.act("submit", Some(&selector), ""),
            Step::Scroll => self.act("scroll", None, ""),
            Step::Wait { wait } => {
                if let Some(css) = &wait.wait_for {
                    Document::parse("", None).count(css)?;
                }
                let found = self.with_js_permit(|driver| {
                    let page = driver.page()?;
                    Ok(page.js.wait(&wait))
                })?;
                if found == Some(false) {
                    let css = wait.wait_for.unwrap_or_default();
                    return Err(StepError::new(
                        "wait_timeout",
                        format!("`{css}` did not appear within the wait"),
                    ));
                }
                let mut outcome = self.follow()?;
                outcome.result.found = found;
                Ok(outcome)
            }
            Step::Eval { script } => {
                let value = self.with_js_permit(|driver| Ok(driver.page()?.js.eval(&script)?))?;
                let mut outcome = self.follow()?;
                outcome.result.value = Some(value);
                Ok(outcome)
            }
            Step::Extract {
                selectors,
                links,
                text,
                html,
                markdown,
                tables,
                metadata,
            } => {
                let page = self.page()?;
                let doc = page.js.document();
                let doc = doc.flattened();
                let matches = crate::report::select_all(&doc, &selectors)?;
                Ok(Outcome {
                    result: StepResult {
                        matches: Some(matches),
                        links: links.then(|| doc.links()),
                        text: text.then(|| doc.text()),
                        html: html.then(|| doc.to_html()),
                        markdown: markdown.then(|| doc.to_markdown()),
                        tables: tables.then(|| doc.tables()),
                        metadata: metadata.then(|| doc.metadata()),
                        ..Default::default()
                    },
                    ..Default::default()
                })
            }
            Step::Snapshot => {
                let page = self.page()?;
                let elements = snapshot(&page.js.document().flattened());
                Ok(Outcome {
                    result: StepResult {
                        elements: Some(elements),
                        ..Default::default()
                    },
                    ..Default::default()
                })
            }
            Step::Screenshot { render, .. } => {
                let (html, base) = {
                    let page = self.page()?;
                    (
                        crate::loader::render_html(&page.js.document().flattened()),
                        page.url.clone(),
                    )
                };
                let mut hash = blake3::Hasher::new();
                hash.update(base.as_str().as_bytes());
                hash.update(html.as_bytes());
                let hash = hash.finalize();
                if let Some((_, _, shot)) = self
                    .last_shot
                    .as_ref()
                    .filter(|(h, r, _)| *h == hash && *r == render)
                {
                    return Ok(screenshot_outcome(shot));
                }
                let fetcher = BatchFetcher {
                    preloads: std::sync::Mutex::new(Preloads::new(
                        self.browser.file_fetcher(),
                        self.runtime.clone(),
                    )),
                    patience: self.browser.inner.js.request_patience,
                    stop: self.stop.clone(),
                };
                let _permit = self
                    .runtime
                    .block_on(self.browser.inner.render_limiter.acquire())
                    .ok();
                let shot =
                    headless_chicken_render::screenshot(&html, Some(&base), &fetcher, &render)
                        .map_err(Error::from)?;
                let outcome = screenshot_outcome(&shot);
                // A missing file may load next time, so don't settle for it.
                self.last_shot = (shot.resources_failed == 0).then_some((hash, render, shot));
                Ok(outcome)
            }
            Step::Back => {
                let previous = self
                    .history
                    .pop()
                    .ok_or_else(|| StepError::new("no_history", "there is no previous page"))?;
                let status = self.navigate(
                    previous,
                    None,
                    &Wait::default(),
                    Origin::User { remember: false },
                )?;
                Ok(Outcome {
                    status: Some(status),
                    navigated: true,
                    ..Default::default()
                })
            }
        }
    }

    /// Runs `f` holding a JavaScript engine slot, so sessions share the
    /// CPU fairly with page loads.
    fn with_js_permit<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, StepError>,
    ) -> Result<T, StepError> {
        let inner = std::sync::Arc::clone(&self.browser.inner);
        let _permit = self.runtime.block_on(inner.js_limiter.acquire()).ok();
        f(self)
    }

    fn act(
        &mut self,
        action: &str,
        selector: Option<&str>,
        arg: &str,
    ) -> Result<Outcome, StepError> {
        self.with_js_permit(|driver| Ok(driver.page()?.js.act(action, selector, arg)?))?;
        self.follow()
    }

    /// Loads the page the last action navigated to, if it did.
    fn follow(&mut self) -> Result<Outcome, StepError> {
        let navigation = self.page()?.js.take_navigation();
        match navigation {
            Some(nav) => {
                let status = self.navigate(nav.url, nav.form, &Wait::default(), Origin::Page)?;
                Ok(Outcome {
                    status: Some(status),
                    navigated: true,
                    ..Default::default()
                })
            }
            None => Ok(Outcome::default()),
        }
    }

    /// Loads `url` (posting `form` when given), runs its scripts and follows
    /// script redirects. Returns the final HTTP status.
    fn navigate(
        &mut self,
        url: Url,
        form: Option<String>,
        wait: &Wait,
        origin: Origin,
    ) -> Result<u16, StepError> {
        let remember = !matches!(origin, Origin::User { remember: false });
        if remember && let Some(old) = &self.page {
            if self.history.len() >= MAX_HISTORY {
                self.history.remove(0);
            }
            self.history.push(old.url.clone());
        }
        // The old page's engine is released before the next one starts.
        let old = self.page.take().map(|old| old.url);
        let mut referrer = old.filter(|_| matches!(origin, Origin::Page));
        let inner = std::sync::Arc::clone(&self.browser.inner);
        let fetcher = self.browser.fetcher();
        let mut config = self.browser.js_config();
        config.stop = Some(self.stop.flag());
        let mut next = Some((url, form));
        let mut status = 0;
        for _ in 0..MAX_HOPS {
            let Some((url, form)) = next.take() else {
                return Ok(status);
            };
            let response = self.runtime.block_on(async {
                let _permit = inner.limiter.acquire().await.ok();
                fetcher
                    .navigate(&url, form.as_deref(), Some(&self.jar), referrer.as_ref())
                    .await
            })?;
            status = response.status;
            let doc = Document::parse(&response.body, Some(&response.url));
            let loader = NetLoader::new(
                self.browser.file_fetcher(),
                self.runtime.clone(),
                &doc,
                &config,
                self.stop.clone(),
                self.jar.clone(),
            );
            let _permit = self.runtime.block_on(inner.js_limiter.acquire()).ok();
            let mut js = JsPage::load(doc, Box::new(loader), &config, wait).map_err(|failed| {
                let (_, report) = *failed;
                StepError::new(
                    "js_failed",
                    report
                        .errors
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "the JavaScript engine did not start".into()),
                )
            })?;
            next = js.take_navigation().map(|nav| (nav.url, nav.form));
            referrer = Some(response.url.clone());
            self.page = Some(Live {
                url: response.url,
                js,
            });
        }
        match next {
            None => Ok(status),
            Some(_) => Err(StepError::new(
                "too_many_navigations",
                format!("more than {MAX_HOPS} page loads in one step"),
            )),
        }
    }
}

/// Elements a user can interact with.
const INTERACTIVE: &str = "a[href],button,input:not([type=hidden]),select,textarea,summary,\
    [role=button],[role=link],[role=checkbox],[role=tab],[role=menuitem],[role=option],\
    [onclick],[contenteditable]:not([contenteditable=false])";

fn snapshot(doc: &Document) -> Vec<SnapshotElement> {
    let Ok(ids) = doc.query(doc.document_id(), INTERACTIVE, false) else {
        return Vec::new();
    };
    ids.into_iter()
        .filter(|&id| !hidden(doc, id))
        .take(MAX_SNAPSHOT_ELEMENTS)
        .map(|id| {
            let tag = doc.tag_name(id).unwrap_or("").to_owned();
            let attr = |name: &str| doc.attribute(id, name).map(str::to_owned);
            let kind = attr("type").unwrap_or_default().to_ascii_lowercase();
            let role = attr("role").unwrap_or_else(|| {
                match (tag.as_str(), kind.as_str()) {
                    ("a", _) => "link",
                    ("button", _) | ("input", "submit" | "button" | "reset" | "image") => "button",
                    ("input", "checkbox") => "checkbox",
                    ("input", "radio") => "radio",
                    ("select", _) => "combobox",
                    ("summary", _) => "disclosure",
                    _ => "textbox",
                }
                .to_owned()
            });
            let mut text = String::new();
            headless_chicken_dom::push_words(&mut text, &doc.text_content(id));
            if text.is_empty() {
                text = ["aria-label", "placeholder", "title", "alt", "value"]
                    .into_iter()
                    .find_map(|a| attr(a).filter(|v| !v.trim().is_empty()))
                    .unwrap_or_default();
            }
            if text.chars().count() > 160 {
                text = text.chars().take(159).collect::<String>() + "…";
            }
            let field = matches!(tag.as_str(), "input" | "textarea" | "select");
            SnapshotElement {
                selector: selector_for(doc, id),
                href: (tag == "a").then(|| attr("href")).flatten().map(|h| {
                    doc.base_url()
                        .and_then(|b| b.join(&h).ok())
                        .map_or(h, String::from)
                }),
                name: field.then(|| attr("name")).flatten(),
                value: (field && !matches!(kind.as_str(), "password"))
                    .then(|| attr("value"))
                    .flatten(),
                tag,
                role,
                text,
            }
        })
        .collect()
}

/// Hidden by an attribute on the element or an ancestor.
fn hidden(doc: &Document, id: NodeId) -> bool {
    let mut current = Some(id);
    while let Some(node) = current {
        let style = doc.attribute(node, "style").unwrap_or("");
        let compact: String = style.chars().filter(|c| !c.is_whitespace()).collect();
        if doc.attribute(node, "hidden").is_some()
            || doc.attribute(node, "aria-hidden") == Some("true")
            || compact.contains("display:none")
            || compact.contains("visibility:hidden")
        {
            return true;
        }
        current = doc.parent(node);
    }
    false
}

/// The shortest of `#id`, `tag[name=…]` or `tag.class` that is unique in
/// the page; otherwise a `>` path of `:nth-of-type` steps up to the
/// nearest ancestor that has one (or `body`).
fn selector_for(doc: &Document, id: NodeId) -> String {
    let unique = |node: NodeId| -> Option<String> {
        let tag = doc.tag_name(node)?;
        let mut candidates = Vec::new();
        if let Some(v) = doc.attribute(node, "id").filter(|v| is_ident(v)) {
            candidates.push(format!("#{v}"));
        }
        if let Some(v) = doc.attribute(node, "name").filter(|v| is_ident(v)) {
            candidates.push(format!("{tag}[name={v}]"));
        }
        for attr in ["href", "aria-label", "placeholder"] {
            if let Some(v) = doc
                .attribute(node, attr)
                .filter(|v| !v.is_empty() && v.len() <= 120)
            {
                let quoted = v.replace('\\', "\\\\").replace('"', "\\\"");
                candidates.push(format!("{tag}[{attr}=\"{quoted}\"]"));
            }
        }
        for class in doc
            .attribute(node, "class")
            .unwrap_or("")
            .split_ascii_whitespace()
        {
            if is_ident(class) {
                candidates.push(format!("{tag}.{class}"));
            }
        }
        candidates
            .into_iter()
            .take(8)
            .find(|sel| doc.count(sel).is_ok_and(|n| n == 1))
    };
    let mut parts = Vec::new();
    let mut current = Some(id);
    while let Some(node) = current {
        if let Some(sel) = unique(node) {
            parts.push(sel);
            break;
        }
        let Some(tag) = doc.tag_name(node) else {
            break;
        };
        if matches!(tag, "html" | "body") {
            parts.push(tag.to_owned());
            break;
        }
        let parent = doc.parent(node);
        let position = parent.map_or(1, |p| {
            doc.children(p)
                .into_iter()
                .filter(|&c| doc.tag_name(c) == Some(tag))
                .position(|c| c == node)
                .map_or(1, |i| i + 1)
        });
        parts.push(format!("{tag}:nth-of-type({position})"));
        current = parent.filter(|&p| doc.tag_name(p).is_some());
    }
    parts.reverse();
    parts.join(" > ")
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl Browser {
    /// Starts an interactive session. Send it steps with
    /// [`Session::step`]; begin with [`Step::Goto`].
    pub fn session(&self) -> Result<Session, Error> {
        Session::start(self.clone())
    }

    /// Opens `url`, then runs `steps` in order in a fresh session. Stops at
    /// the first step that fails; its result says why.
    pub async fn run(&self, url: &str, wait: &Wait, steps: Vec<Step>) -> Result<RunReport, Error> {
        if steps.len() > MAX_STEPS {
            return Err(Error::InvalidRequest(format!(
                "at most {MAX_STEPS} steps per run"
            )));
        }
        let started = Instant::now();
        let session = self.session()?;
        let mut report = RunReport {
            ok: true,
            ..Default::default()
        };
        let first = Step::Goto {
            url: url.to_owned(),
            wait: wait.clone(),
        };
        for step in std::iter::once(first).chain(steps) {
            let result = session.step(step).await;
            report.url.clone_from(&result.url);
            report.title.clone_from(&result.title);
            let ok = result.ok;
            report.steps.push(result);
            if !ok {
                report.ok = false;
                break;
            }
        }
        report.total_ms = crate::browser::ms(started.elapsed());
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::BrowserConfig;
    use headless_chicken_testkit::FixtureServer;

    fn browser() -> Browser {
        Browser::new(BrowserConfig::default()).unwrap()
    }

    fn steps(json: serde_json::Value) -> Vec<Step> {
        serde_json::from_value(json).unwrap()
    }

    /// Runs `script` on the page at `path` and returns what it logged.
    async fn logged(server: &FixtureServer, path: &str, script: &str) -> Vec<String> {
        let report = browser()
            .run(
                server.url(path).as_str(),
                &Wait::default(),
                steps(serde_json::json!([
                    { "action": "eval", "script": format!("globalThis.lines = []; function out(x) {{ lines.push(x); }} (async () => {{ {script} }})().then(() => out(\"done\"), (e) => out(\"failed: \" + e + e.stack));") },
                    { "action": "wait", "ms": 1000 },
                    { "action": "eval", "script": "JSON.stringify(lines)" },
                ])),
            )
            .await
            .unwrap();
        assert!(report.ok, "{:#?}", report.steps);
        let value = report.steps[3].value.as_ref().unwrap();
        serde_json::from_str(value.as_str().unwrap()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scripts_send_requests_with_bodies_and_cookies() {
        let server = FixtureServer::start().await;
        let lines = logged(
            &server,
            "/login",
            r#"
            document.cookie = "mine=yes";
            let r = await fetch("/echo", { method: "post", body: JSON.stringify({ a: 1 }), headers: { "Content-Type": "application/json", "X-Asked": "x" } });
            out([r.status, r.statusText, r.headers.get("x-kind"), r.headers.has("set-cookie"), await r.text()].join("|"));
            out(document.cookie);
            document.cookie = "hidden=stolen";
            r = await fetch("/echo", { method: "PUT", body: new URLSearchParams({ q: "a b" }) });
            out(await r.text());
            r = await fetch("/bytes", { method: "POST", body: new Uint8Array([1, 200, 255]) });
            out([...new Uint8Array(await r.arrayBuffer())].join());
            const x = new XMLHttpRequest();
            await new Promise((done) => {
                x.onload = done;
                x.open("DELETE", "/echo");
                x.send();
            });
            out([x.status, x.getResponseHeader("X-Kind"), x.responseText].join("|"));
            "#,
        )
        .await;
        assert_eq!(
            lines,
            [
                "201|Created|echo|false|POST application/json cookie=mine=yes asked=x {\"a\":1}",
                "mine=yes; seen=1",
                "PUT application/x-www-form-urlencoded;charset=UTF-8 cookie=mine=yes; seen=1; hidden=1 asked=- q=a+b",
                "255,200,1",
                "201|echo|DELETE - cookie=mine=yes; seen=1; hidden=1 asked=- ",
                "done"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn other_origins_are_asked_before_unusual_requests() {
        let server = FixtureServer::start().await;
        // The same server under another name is another origin.
        let other = server.url("").as_str().replace("127.0.0.1", "localhost");
        let script = r#"
            const send = async (path, init) => {
                try { out(await (await fetch("OTHER" + path, init)).text()); }
                catch (e) { out(e.name); }
            };
            document.cookie = "mine=yes";
            await send("shared-echo", { method: "PUT", headers: { "X-Asked": "x" }, body: "b" });
            await send("shared-echo", { method: "DELETE" });
            await send("shared-echo", { headers: { "X-Other": "x" } });
            await send("shared-echo", { credentials: "include" });
            await send("echo", { method: "PUT" });
            await send("echo", { method: "POST", body: "plain" });
        "#
        .replace("OTHER", &other);
        assert_eq!(
            logged(&server, "/login", &script).await,
            [
                "PUT text/plain;charset=UTF-8 cookie=- asked=x b",
                "TypeError",
                "TypeError",
                "TypeError",
                "TypeError",
                "POST text/plain;charset=UTF-8 cookie=- asked=- plain",
                "done"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scripts_draw_on_canvases() {
        let server = FixtureServer::start().await;
        let lines = logged(
            &server,
            "/login",
            r##"
            const canvas = document.createElement("canvas");
            [canvas.width, canvas.height] = [100, 50];
            const c = canvas.getContext("2d");
            const at = (x, y) => [...c.getImageData(x, y, 1, 1).data].join();
            c.fillStyle = "rgb(200 0 0)";
            c.fillRect(0, 0, 50, 50);
            const fade = c.createLinearGradient(50, 0, 100, 0);
            fade.addColorStop(0, "#000");
            fade.addColorStop(1, "#fff");
            c.fillStyle = fade;
            c.fillRect(50, 0, 50, 50);
            out([c.fillStyle === fade, at(10, 10), at(75, 10)[0] > "0", at(200, 10)].join(" "));
            c.save();
            c.beginPath();
            c.rect(0, 0, 5, 50);
            c.clip();
            c.translate(0, 10);
            c.fillStyle = "blue";
            c.fillRect(0, 0, 20, 20);
            c.restore();
            c.clearRect(20, 0, 10, 10);
            out([at(2, 15), at(8, 15), at(25, 5), c.fillStyle === fade].join(" "));
            c.fillStyle = "nonsense";
            c.globalAlpha = 7;
            const size = c.measureText("wide words").width;
            c.font = "20px sans-serif";
            out([c.globalAlpha, c.measureText("wide words").width / size, c.isPointInPath(new Path2D("M0 0h10v10h-10z"), 5, 5)].join(" "));
            const image = new Image();
            const url = canvas.toDataURL();
            image.onload = async () => {
                c.clearRect(0, 0, 100, 50);
                c.drawImage(image, 0, 0);
                out([image.naturalWidth, image.naturalHeight, image.complete, at(8, 15), url.slice(0, 22)].join(" "));
                const gl = document.createElement("canvas").getContext("webgl");
                gl.clearColor(0, 1, 0, 1);
                gl.clear(gl.COLOR_BUFFER_BIT);
                c.drawImage(gl.canvas, 0, 0);
                const blob = await new Promise((done) => canvas.toBlob(done, "image/jpeg"));
                const bitmap = await createImageBitmap(blob);
                out([at(8, 15), blob.type, bitmap.width, gl instanceof WebGLRenderingContext].join(" "));
            };
            image.onerror = () => out("failed");
            image.src = url;
            const missing = new Image();
            missing.addEventListener("error", () => out("missing"));
            missing.src = "/nowhere.png";
            "##,
        )
        .await;
        assert_eq!(
            lines[..3],
            [
                "true 200,0,0,255 true 0,0,0,0",
                "0,0,255,255 200,0,0,255 0,0,0,0 true",
                "1 2 true",
            ]
        );
        let mut rest = lines[3..].to_vec();
        rest.sort();
        assert_eq!(
            rest,
            [
                "0,255,0,255 image/jpeg 100 true",
                "100 50 true 200,0,0,255 data:image/png;base64,",
                "done",
                "missing",
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scripts_see_where_things_are() {
        let server = FixtureServer::start().await;
        let lines = logged(
            &server,
            "/login",
            r#"
            const css = document.createElement("style");
            css.textContent = `body { margin: 0; font: 16px/20px sans-serif }
                #grid { display: grid; grid-template-columns: 100px 1fr; width: 500px; margin: 10px 20px; position: relative }
                #b { padding: 5px; border: 2px solid red; height: 50px; transform: translateX(7px); color: green }
                #list { height: 40px; overflow: auto } .gone { display: none }
                @media (min-width: 1000px) { #a { opacity: .5 } }`;
            document.head.append(css);
            document.body.innerHTML = "<div id=grid><div id=a>a</div><div id=b>b</div></div><div id=list><p style=height:300px;margin:0></p></div><p class=gone>x</p>";
            const $ = (id) => document.getElementById(id);
            const box = (el) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].join(); };
            out(box($("grid")) + " " + box($("a")) + " " + box($("b")));
            const b = $("b");
            out([b.offsetLeft, b.offsetTop, b.offsetWidth, b.offsetHeight, b.clientLeft, b.clientWidth, b.offsetParent.id].join());
            const style = getComputedStyle(b);
            out([style.color, style.paddingLeft, style.getPropertyValue("height"), getComputedStyle($("a")).opacity, "display" in style, style.nothing].join());
            const gone = document.querySelector(".gone");
            out([gone.offsetWidth, gone.offsetParent, gone.getClientRects().length, getComputedStyle(gone).display].join());
            b.style.width = "80px";
            b.after("text");
            out(b.offsetWidth + "," + document.elementFromPoint(160, 20).id);
            const list = $("list");
            list.addEventListener("scroll", () => out("scrolled " + list.scrollTop));
            list.scrollTop = 5000;
            out([list.scrollHeight, list.clientHeight, list.scrollTop].join());
            out([CSS.supports("display", "grid"), CSS.supports("(display: nonsense)")].join());
            await new Promise((done) => {
                let seen = 0;
                new ResizeObserver(([{ contentRect: r }]) => {
                    out("size " + [r.width, r.height].join());
                    if (seen++) done(); else b.style.height = "90px";
                }).observe(b);
            });
            "#,
        )
        .await;
        assert_eq!(
            lines,
            [
                "20,10,500,64 20,10,100,64 127,10,400,64",
                "100,0,400,64,2,396,grid",
                "rgb(0, 128, 0),5px,50px,0.5,true,",
                "0,,0,none",
                "94,b",
                "300,40,260",
                "true,false",
                "scrolled 260",
                "size 80,50",
                "size 80,90",
                "done"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sockets_and_event_streams_talk() {
        let server = FixtureServer::start().await;
        let lines = logged(
            &server,
            "/login",
            r#"
            const socket = new WebSocket("/socket", ["loud"]);
            socket.binaryType = "arraybuffer";
            await new Promise((done) => {
                socket.onopen = () => { out("open " + socket.protocol); socket.send("hello"); };
                socket.onmessage = ({ data }) => {
                    if (typeof data === "string") { out(data); socket.send(new Uint8Array([1, 200])); }
                    else { out([...new Uint8Array(data)].join()); socket.send("bye"); }
                };
                socket.onclose = (e) => { out([e.code, e.reason, e.wasClean].join()); done(); };
            });
            const events = new EventSource("/events");
            await new Promise((done) => {
                events.onmessage = (e) => out(e.data);
                events.addEventListener("news", (e) => out(e.lastEventId + ":" + e.data));
                events.onerror = done;
            });
            "#,
        )
        .await;
        assert_eq!(
            lines,
            [
                "open loud",
                "HELLO",
                "200,1",
                "4001,see you,true",
                "one",
                "7:two\nlines",
                "done"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn logs_in_through_a_form_and_keeps_the_cookie() {
        let server = FixtureServer::start().await;
        let report = browser()
            .run(
                server.url("/login").as_str(),
                &Wait::default(),
                steps(serde_json::json!([
                    { "action": "fill", "selector": "[name=user]", "text": "ada" },
                    { "action": "fill", "selector": "text=Password", "text": "secret" },
                    { "action": "click", "selector": "text=Sign in" },
                    { "action": "extract", "selectors": ["h1"] },
                    { "action": "goto", "url": server.url("/account").as_str() },
                ])),
            )
            .await
            .unwrap();
        assert!(report.ok, "{:#?}", report.steps);
        let click = &report.steps[3];
        assert!(click.navigated);
        assert_eq!(click.status, Some(200));
        assert!(click.url.ends_with("/account"));
        assert_eq!(
            report.steps[4].matches.as_ref().unwrap()["h1"][0].text,
            "Welcome, Ada"
        );
        assert_eq!(
            report.title.as_deref(),
            Some("Account"),
            "the cookie was sent again"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drives_a_module_app_and_waits_for_late_content() {
        let server = FixtureServer::start().await;
        let session = browser().session().unwrap();
        let open = session
            .step(Step::Goto {
                url: server.url("/app").to_string(),
                wait: Wait {
                    wait_for: Some("#add".into()),
                    ..Default::default()
                },
            })
            .await;
        assert!(open.ok, "{open:#?}");
        assert_eq!(open.title.as_deref(), Some("App ready"));
        assert_eq!(open.found, Some(true));

        for step in steps(serde_json::json!([
            { "action": "type", "selector": "text=New todo", "text": "Buy milk" },
            { "action": "press", "key": "Enter" },
            { "action": "click", "selector": "text=Load more" },
        ])) {
            let result = session.step(step).await;
            assert!(result.ok, "{result:#?}");
        }
        let todos = session
            .step(Step::Eval {
                script: "[...document.querySelectorAll('li.todo')].map((li) => li.textContent)"
                    .into(),
            })
            .await;
        assert_eq!(
            todos.value,
            Some(serde_json::json!(["Write tests", "Buy milk"]))
        );

        let late = session
            .step(Step::Wait {
                wait: Wait {
                    wait_for: Some("p.more".into()),
                    wait_ms: Some(30_000),
                    ..Default::default()
                },
            })
            .await;
        assert!(late.ok, "{late:#?}");
        assert_eq!(late.found, Some(true));

        let snapshot = session.step(Step::Snapshot).await;
        let elements = snapshot.elements.unwrap();
        let add = elements.iter().find(|e| e.text == "Add").unwrap();
        assert_eq!(
            (add.selector.as_str(), add.role.as_str()),
            ("#add", "button")
        );
        let input = elements.iter().find(|e| e.role == "textbox").unwrap();
        assert_eq!(input.selector, "#new");

        let shot = session
            .step(Step::Screenshot {
                render: RenderOptions {
                    width: 320,
                    height: 240,
                    ..Default::default()
                },
                path: None,
            })
            .await;
        assert!(shot.ok, "{shot:#?}");
        assert_eq!(shot.screenshot.unwrap().width, 320);
        assert_eq!(&shot.png.unwrap()[1..4], b"PNG");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_step_stops_the_run() {
        let server = FixtureServer::start().await;
        let report = browser()
            .run(
                server.url("/article").as_str(),
                &Wait::default(),
                steps(serde_json::json!([
                    { "action": "click", "selector": "#missing" },
                    { "action": "snapshot" },
                ])),
            )
            .await
            .unwrap();
        assert!(!report.ok);
        assert_eq!(report.steps.len(), 2);
        assert_eq!(
            report.steps[1].error.as_ref().unwrap().code,
            "element_not_found"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn links_navigate_and_back_returns() {
        let server = FixtureServer::start().await;
        let report = browser()
            .run(
                server.url("/article").as_str(),
                &Wait::default(),
                steps(serde_json::json!([
                    { "action": "click", "selector": "a[href$='/listing/3']" },
                    { "action": "back" },
                ])),
            )
            .await
            .unwrap();
        assert!(report.ok, "{:#?}", report.steps);
        assert!(report.steps[1].url.ends_with("/listing/3"));
        assert!(report.steps[2].url.ends_with("/article"));
    }

    #[test]
    fn snapshot_selectors_find_exactly_their_element() {
        let doc = Document::parse(
            r#"<body><nav><a href="/">Home</a><a href="/a">A</a></nav>
            <div class=card><a href="/same">More</a><button>Buy</button></div>
            <div class=card><a href="/same">More</a><button>Buy</button></div>
            <form><input name=q placeholder="Search"><input name=q><select id=s></select>
            <input type=hidden name=t><button hidden>Ghost</button></form>
            <div style="display: none"><a href="/x">Hidden</a></div></body>"#,
            None,
        );
        let elements = snapshot(&doc);
        assert_eq!(elements.len(), 9, "{elements:#?}");
        let mut seen = std::collections::HashSet::new();
        for e in &elements {
            let hits = doc.query(doc.document_id(), &e.selector, false).unwrap();
            assert_eq!(hits.len(), 1, "{} matches {}", e.selector, hits.len());
            assert!(seen.insert(hits[0]), "{} repeats an element", e.selector);
        }
        assert_eq!(elements[0].selector, r#"a[href="/"]"#);
        assert_eq!(elements[8].selector, "#s");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn steps_need_a_page_and_runs_are_bounded() {
        let session = browser().session().unwrap();
        let result = session.step(Step::Snapshot).await;
        assert_eq!(result.error.unwrap().code, "no_page");
        let err = browser()
            .run(
                "http://127.0.0.1:1/",
                &Wait::default(),
                vec![Step::Scroll; MAX_STEPS + 1],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_request");
    }
}
