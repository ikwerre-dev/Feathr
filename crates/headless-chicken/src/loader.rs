//! Loads what pages ask for: scripts, `fetch` calls, stylesheets, images.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use headless_chicken_dom::{Change, Geometry, NodeId};
use headless_chicken_dom::{Document, Limits};
use headless_chicken_js::{
    JsConfig, PageEvent, PageLayout, PageRequest, PageResponse, Painter, Purpose, ResourceLoader,
    TextExtent, Viewport,
};
use headless_chicken_net::{Connection, CookieJar, FetchError, RawResponse, Said};
use headless_chicken_render::{LiveLayout, RenderOptions};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use url::Url;

use crate::stop::Stop;
use crate::traffic::{FileKind, Line};

/// Most downloads started ahead of time for one page.
const MAX_PRELOADS: usize = 96;

/// Most bytes one page may download besides its HTML: scripts, `fetch`
/// answers, stylesheets, images and fonts together.
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;

/// What the renderer gets to draw. It works recursively (512 is also how
/// deep Chromium nests elements when parsing) and needs a few KB for every
/// node, so a page far beyond any real one is drawn as far as this goes.
const DRAWN: Limits = Limits {
    depth: 512,
    nodes: 150_000,
    text: 1024 * 1024,
};

/// Downloads started before anything asked for them, so files the page is
/// known to need arrive in parallel. Dropping it cancels the rest.
pub(crate) struct Preloads {
    line: Line,
    runtime: Handle,
    tasks: HashMap<String, JoinHandle<Result<RawResponse, FetchError>>>,
}

impl Preloads {
    pub(crate) fn new(line: impl Into<Line>, runtime: Handle) -> Self {
        Self {
            line: line.into().with_budget(MAX_PAGE_BYTES),
            runtime,
            tasks: HashMap::new(),
        }
    }

    /// Starts downloads. Without a kind, addresses tell what a file is.
    pub(crate) fn start(&mut self, urls: impl IntoIterator<Item = Url>, kind: Option<FileKind>) {
        for url in urls {
            if self.tasks.len() >= MAX_PRELOADS {
                return;
            }
            if !matches!(url.scheme(), "http" | "https") || self.tasks.contains_key(url.as_str()) {
                continue;
            }
            let line = self.line.clone();
            let key = url.to_string();
            let task = self
                .runtime
                .spawn(async move { line.get(&url, kind).await });
            self.tasks.insert(key, task);
        }
    }

    /// The download of `url`: the one already started, or a new one.
    fn take(
        &mut self,
        url: &Url,
        kind: Option<FileKind>,
    ) -> JoinHandle<Result<RawResponse, FetchError>> {
        self.tasks.remove(url.as_str()).unwrap_or_else(|| {
            let (line, url) = (self.line.clone(), url.clone());
            self.runtime
                .spawn(async move { line.get(&url, kind).await })
        })
    }
}

impl Drop for Preloads {
    fn drop(&mut self) {
        for task in self.tasks.values() {
            task.abort();
        }
    }
}

/// Files a render of the page will need: stylesheets, images and whatever
/// the page itself asks to preload.
pub(crate) fn render_urls(doc: &Document) -> Vec<Url> {
    let Some(base) = doc.base_url() else {
        return Vec::new();
    };
    let links = doc
        .elements_by_tag("link")
        .into_iter()
        .filter(|&id| {
            let rel = doc.attribute(id, "rel").unwrap_or("");
            rel.eq_ignore_ascii_case("stylesheet")
                || (rel.eq_ignore_ascii_case("preload")
                    && matches!(doc.attribute(id, "as"), Some("style" | "font")))
        })
        .filter_map(|id| doc.attribute(id, "href"));
    let images = doc
        .elements_by_tag("img")
        .into_iter()
        .filter_map(|id| doc.attribute(id, "src"));
    links
        .chain(images)
        .filter(|href| !href.trim().is_empty())
        .filter_map(|href| base.join(href).ok())
        .collect()
}

/// The page as HTML for the renderer, with what it does not draw itself
/// spelled out: placeholders become gray values, and filters that do
/// nothing (left behind by finished animations) go, as they clip text.
pub(crate) fn render_html(doc: &Document) -> String {
    let find = |css: &str| doc.query(doc.document_id(), css, false).unwrap_or_default();
    let fields: Vec<_> = find("input[placeholder],textarea[placeholder]")
        .into_iter()
        .filter(|&id| match doc.tag_name(id) {
            Some("input") => doc.attribute(id, "value").unwrap_or("").is_empty(),
            _ => doc.text_content(id).is_empty(),
        })
        .collect();
    let filtered = find("[style*='blur(0px)']");
    if fields.is_empty() && filtered.is_empty() {
        return doc.to_drawable_html(DRAWN);
    }
    let mut copy = doc.clone();
    for id in filtered {
        let style = doc.attribute(id, "style").unwrap_or("");
        copy.set_attribute(
            id,
            "style",
            &style.replace("filter: blur(0px)", "filter: none"),
        );
    }
    for id in fields {
        let text = doc.attribute(id, "placeholder").unwrap_or("");
        let style = doc.attribute(id, "style").unwrap_or("");
        copy.set_attribute(id, "style", &format!("{style};color:#757575"));
        if doc.tag_name(id) == Some("input") {
            copy.set_attribute(id, "value", text);
            if doc.attribute(id, "type") == Some("password") {
                copy.set_attribute(id, "type", "text");
            }
        } else {
            copy.set_text_content(id, text);
        }
    }
    copy.to_drawable_html(DRAWN)
}

type Hearing = mpsc::Sender<(u32, Said)>;

/// Loads page subresources from the JavaScript thread by blocking on the
/// shared async fetcher.
pub(crate) struct NetLoader {
    preloads: Preloads,
    page: Option<Url>,
    jar: CookieJar,
    requests: JoinSet<(u32, Result<PageResponse, String>)>,
    /// Open connections by id: how to talk to them, and what stops them.
    connections: HashMap<u32, (mpsc::Sender<Said>, tokio::task::AbortHandle)>,
    /// What they say.
    heard: (Hearing, mpsc::Receiver<(u32, Said)>),
    /// Longest wait for one script.
    patience: Duration,
    stop: Stop,
    /// Ends [`ResourceLoader::next`] early.
    waker: Option<Arc<Notify>>,
}

impl NetLoader {
    /// A loader for `doc` that starts downloading its scripts right away.
    /// `jar` holds the cookies of the page's requests.
    pub(crate) fn new(
        line: impl Into<Line>,
        runtime: Handle,
        doc: &Document,
        config: &JsConfig,
        stop: Stop,
        jar: CookieJar,
    ) -> Self {
        let mut preloads = Preloads::new(line, runtime);
        let scripts = headless_chicken_js::script_urls(doc);
        let scripts = scripts.into_iter().take(config.max_loads);
        preloads.start(scripts, Some(FileKind::Script));
        Self {
            preloads,
            page: doc.base_url().cloned(),
            jar,
            requests: JoinSet::new(),
            connections: HashMap::new(),
            heard: mpsc::channel(64),
            patience: config.request_patience,
            stop,
            waker: None,
        }
    }

    /// Lets `waker` end a wait for news.
    pub(crate) fn woken_by(mut self, waker: Arc<Notify>) -> Self {
        self.waker = Some(waker);
        self
    }
}

impl ResourceLoader for NetLoader {
    fn is_here(&self, url: &Url) -> bool {
        let task = self.preloads.tasks.get(url.as_str());
        task.is_none_or(|task| task.is_finished())
    }

    fn load(&mut self, url: &Url) -> Result<(u16, String), String> {
        let task = self.preloads.take(url, Some(FileKind::Script));
        let deadline = Instant::now() + self.patience;
        let raw = self
            .preloads
            .runtime
            .block_on(finish_by(task, deadline, &mut self.stop))?
            .into_text();
        Ok((raw.status, raw.body))
    }

    fn prefetch(&mut self, urls: &[Url]) {
        self.preloads
            .start(urls.iter().cloned(), Some(FileKind::Script));
    }

    fn renew(&mut self) {
        self.preloads.line = self.preloads.line.with_budget(MAX_PAGE_BYTES);
    }

    fn start(&mut self, id: u32, request: &PageRequest) -> bool {
        let line = self.preloads.line.clone();
        let request = request.clone();
        let page = self.page.clone().unwrap_or_else(|| request.url.clone());
        let jar = self.jar.clone();
        self.requests.spawn_on(
            async move {
                let url = request.url.clone();
                let kind = match request.purpose {
                    Purpose::Fetch => None,
                    Purpose::Image => Some(FileKind::Image),
                    Purpose::Stylesheet => Some(FileKind::Stylesheet),
                    Purpose::Link => Some(FileKind::of(&url)),
                };
                let result = if kind.is_some() {
                    line.get(&url, kind).await.map(|file| PageResponse {
                        status: file.status,
                        body: file.body,
                        headers: Vec::new(),
                        url: None,
                    })
                } else {
                    line.call(&page, request, &jar).await.map(answer)
                };
                let result = result.map_err(|err| format!("{url}: {err}"));
                (id, result)
            },
            &self.preloads.runtime,
        );
        true
    }

    fn connect(&mut self, id: u32, url: &Url, protocols: Vec<String>) -> bool {
        let connection = Connection {
            url: url.clone(),
            page: self.page.clone().unwrap_or_else(|| url.clone()),
            protocols,
            jar: Some(self.jar.clone()),
        };
        let fetcher = self.preloads.line.fetcher.clone();
        let (say, said) = mpsc::channel(256);
        let (hear, mut hearing) = mpsc::channel(1);
        let heard = self.heard.0.clone();
        let task = self.preloads.runtime.spawn(async move {
            let pass_on = async {
                while let Some(event) = hearing.recv().await {
                    if heard.send((id, event)).await.is_err() {
                        return;
                    }
                }
            };
            tokio::join!(fetcher.connect(connection, said, hear), pass_on);
        });
        self.connections.insert(id, (say, task.abort_handle()));
        true
    }

    fn say(&mut self, id: u32, event: PageEvent) {
        let said = match event {
            PageEvent::Text(text) => Said::Text(text),
            PageEvent::Bytes(bytes) => Said::Bytes(bytes),
            PageEvent::Closed { code, reason } => Said::Closed { code, reason },
            PageEvent::Answer(_) | PageEvent::Open(_) => return,
        };
        if let Some((say, task)) = self.connections.get(&id) {
            // A server that reads nothing while the page keeps sending.
            if matches!(say.try_send(said), Err(mpsc::error::TrySendError::Full(_))) {
                task.abort();
                self.connections.remove(&id);
            }
        }
    }

    fn layout(&mut self, viewport: Viewport) -> Option<Box<dyn PageLayout>> {
        let options = RenderOptions {
            width: viewport.width,
            height: viewport.height,
            ..RenderOptions::default()
        };
        Some(Box::new(NetLayout {
            layout: LiveLayout::new(self.page.as_ref(), &options),
            line: self.preloads.line.clone(),
            runtime: self.preloads.runtime.clone(),
            stop: self.stop.clone(),
            wanted: Vec::new(),
        }))
    }

    fn painter(&mut self) -> Option<Box<dyn Painter>> {
        Some(Box::new(PagePainter(
            headless_chicken_render::Painter::new(),
        )))
    }

    fn cookies(&mut self) -> Option<String> {
        let page = self.page.as_ref()?;
        Some(self.jar.visible_to_scripts(page))
    }

    fn set_cookie(&mut self, cookie: &str) -> bool {
        if let Some(page) = &self.page {
            self.jar.store_from_script(page, cookie);
        }
        true
    }

    fn next(&mut self, timeout: Duration) -> Option<(u32, PageEvent)> {
        let requests = &mut self.requests;
        let heard = &mut self.heard.1;
        let waker = self.waker.clone();
        let woken = async {
            match &waker {
                Some(waker) => waker.notified().await,
                None => std::future::pending().await,
            }
        };
        self.preloads.runtime.block_on(async {
            tokio::select! {
                Some(done) = requests.join_next() => {
                    let (id, result) = done.ok()?;
                    Some((id, PageEvent::Answer(result)))
                }
                Some((id, said)) = heard.recv() => Some((id, match said {
                    Said::Open(protocol) => PageEvent::Open(protocol),
                    Said::Text(text) => PageEvent::Text(text),
                    Said::Bytes(bytes) => PageEvent::Bytes(bytes),
                    Said::Closed { code, reason } => PageEvent::Closed { code, reason },
                })),
                () = tokio::time::sleep(timeout) => None,
                () = woken => None,
                () = self.stop.wait() => None,
            }
        })
    }

    fn cancel_pending(&mut self) {
        // Dropping the previous JoinSet aborts every in-flight task without
        // leaving cancelled completions in the new set.
        self.requests = JoinSet::new();
    }
}

/// Draws the pictures of a page.
struct PagePainter(headless_chicken_render::Painter);

impl Painter for PagePainter {
    fn color(&mut self, css: &str) -> Option<[u8; 4]> {
        headless_chicken_render::css_color(css)
    }

    fn make(&mut self, width: u32, height: u32) -> Option<u32> {
        self.0.make(width, height)
    }

    fn decode(&mut self, file: Vec<u8>) -> Option<(u32, u32, u32)> {
        self.0.decode(file)
    }

    fn discard(&mut self, id: u32) {
        self.0.discard(id);
    }

    fn draw(
        &mut self,
        id: u32,
        commands: &[f64],
        texts: &[String],
        deadline: std::time::Instant,
    ) -> bool {
        self.0.draw(id, commands, texts, deadline)
    }

    fn measure(&mut self, font: &str, text: &str) -> TextExtent {
        let size = self.0.measure(font, text);
        [
            size.width,
            size.letters_above,
            size.letters_below,
            size.ascent,
            size.descent,
        ]
    }

    fn read(&mut self, id: u32, x: i32, y: i32, width: u32, height: u32) -> Option<Vec<u8>> {
        self.0.read(id, x, y, width, height)
    }

    fn write(&mut self, id: u32, x: i32, y: i32, width: u32, pixels: Vec<u8>) {
        self.0.write(id, x, y, width, pixels);
    }

    fn encode(&mut self, id: u32, kind: &str, quality: f64) -> Option<(&'static str, Vec<u8>)> {
        self.0.encode(id, kind, quality)
    }
}

/// The layout scripts ask, with its stylesheets from the network.
struct NetLayout {
    layout: LiveLayout,
    line: Line,
    runtime: Handle,
    stop: Stop,
    wanted: Vec<Url>,
}

/// How deep stylesheets may import each other.
const MAX_IMPORT_DEPTH: usize = 6;

impl PageLayout for NetLayout {
    fn apply(&mut self, changes: Vec<Change>, patience: Duration) -> bool {
        self.wanted = self.layout.apply(changes, patience);
        !self.wanted.is_empty()
    }

    fn load(&mut self, patience: Duration) {
        let until = Instant::now() + patience;
        for _ in 0..MAX_IMPORT_DEPTH {
            if self.wanted.is_empty() {
                return;
            }
            let tasks: Vec<_> = std::mem::take(&mut self.wanted)
                .into_iter()
                .map(|url| {
                    let line = self.line.clone();
                    let kind = Some(FileKind::Stylesheet);
                    self.runtime
                        .spawn(async move { line.get(&url, kind).await })
                })
                .collect();
            let sheets = self.runtime.block_on(async {
                let mut sheets = Vec::with_capacity(tasks.len());
                for mut task in tasks {
                    let result = tokio::select! {
                        result = &mut task => match result {
                            Ok(Ok(sheet)) if sheet.status < 400 => Ok(sheet.body),
                            Ok(Ok(sheet)) => Err(format!("HTTP {}", sheet.status)),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("failed".to_owned()),
                        },
                        () = tokio::time::sleep_until(until) => Err("too slow".to_owned()),
                        () = self.stop.wait() => Err("cancelled".to_owned()),
                    };
                    task.abort();
                    sheets.push(result);
                }
                sheets
            });
            self.wanted = self.layout.deliver(sheets, patience);
        }
    }

    fn geometry(&mut self, id: NodeId, patience: Duration) -> Option<Geometry> {
        self.layout.geometry(id, patience)
    }

    fn style(&mut self, id: NodeId, property: String, patience: Duration) -> Option<String> {
        self.layout.style(id, property, patience)
    }

    fn element_at(&mut self, x: f64, y: f64, patience: Duration) -> Option<NodeId> {
        self.layout.element_at(x, y, patience)
    }

    fn scroll(&mut self, id: NodeId, x: f64, y: f64, patience: Duration) {
        self.layout.scroll(id, x, y, patience);
    }

    fn supports(&mut self, condition: String, patience: Duration) -> bool {
        self.layout.supports(condition, patience)
    }
}

impl Drop for NetLoader {
    fn drop(&mut self) {
        for (_, task) in self.connections.values() {
            task.abort();
        }
    }
}

/// An answer the way scripts get it.
fn answer(raw: RawResponse) -> PageResponse {
    let mut headers = raw.headers;
    if headers.is_empty()
        && let Some(kind) = raw.content_type
    {
        headers.push(("content-type".to_owned(), kind));
    }
    // They describe what was sent, not the unpacked body.
    headers.retain(|(name, _)| name != "content-encoding" && name != "content-length");
    PageResponse {
        status: raw.status,
        body: raw.body,
        headers,
        url: Some(raw.url),
    }
}

/// Waits for a download, and drops it when it is not done by `deadline` or
/// nobody needs it any more.
async fn finish_by(
    mut task: JoinHandle<Result<RawResponse, FetchError>>,
    deadline: Instant,
    stop: &mut Stop,
) -> Result<RawResponse, String> {
    let reason = tokio::select! {
        done = &mut task => return match done {
            Ok(result) => result.map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        },
        () = tokio::time::sleep_until(deadline) => "no answer in time",
        () = stop.wait() => "cancelled",
    };
    task.abort();
    Err(reason.to_owned())
}

/// Loads screenshot subresources concurrently from the rendering thread.
pub(crate) struct BatchFetcher {
    pub(crate) preloads: std::sync::Mutex<Preloads>,
    /// Longest wait for one batch; a picture is drawn without the rest.
    pub(crate) patience: Duration,
    pub(crate) stop: Stop,
}

impl headless_chicken_render::ResourceFetcher for BatchFetcher {
    fn cancelled(&self) -> bool {
        self.stop.is_set()
    }

    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>> {
        let Ok(mut preloads) = self.preloads.lock() else {
            return urls.iter().map(|_| Err("not loaded".to_owned())).collect();
        };
        let tasks: Vec<_> = urls.iter().map(|url| preloads.take(url, None)).collect();
        let deadline = Instant::now() + self.patience;
        let mut stop = self.stop.clone();
        preloads.runtime.block_on(async {
            let mut results = Vec::with_capacity(tasks.len());
            for task in tasks {
                results.push(match finish_by(task, deadline, &mut stop).await {
                    Ok(r) if r.status < 400 => Ok(r.body),
                    Ok(r) => Err(format!("HTTP {}", r.status)),
                    Err(err) => Err(err),
                });
            }
            results
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_and_finished_filters_are_drawn_like_a_browser_would() {
        let doc = Document::parse(
            "<input placeholder=Name><input placeholder=X value=typed>\
             <textarea placeholder=Msg></textarea><b style='filter: blur(0px)'>g</b>",
            None,
        );
        let html = render_html(&doc);
        assert!(html.contains(r#"value="Name""#) && html.contains(r#"value="typed""#));
        assert!(html.contains(">Msg</textarea>") && html.contains("filter: none"));
        assert!(!doc.to_html().contains("#757575"), "the page is untouched");
    }

    #[test]
    fn render_urls_cover_styles_fonts_and_images() {
        let base = Url::parse("https://a.test/x/").ok();
        let doc = Document::parse(
            "<link rel=stylesheet href=a.css><link rel=preload as=font href=/f.woff2>\
             <link rel=icon href=i.png><img src=p.png><img src=''>",
            base.as_ref(),
        );
        let urls: Vec<_> = render_urls(&doc)
            .iter()
            .map(|u| u.path().to_owned())
            .collect();
        assert_eq!(urls, ["/x/a.css", "/f.woff2", "/x/p.png"]);
    }
}
