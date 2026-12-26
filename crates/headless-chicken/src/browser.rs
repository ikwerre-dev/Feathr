//! The browser: shared fetcher, concurrency limit, plan cache and JS engine.

use std::sync::Arc;
use std::time::{Duration, Instant};

use headless_chicken_dom::Document;
use headless_chicken_js::{JsConfig, JsReport, ScriptCache, Viewport, Wait};
use headless_chicken_net::{CookieJar, FetchConfig, Fetcher};
use headless_chicken_signature::{PlanCache, Signature};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

use crate::Error;
use crate::loader::{BatchFetcher, NetLoader, Preloads};
use crate::page_cache::PageContent;
use crate::report::{
    Extract, PageReport, PdfRequest, PdfResult, PlanMatch, ScreenshotOptions, ScreenshotResult,
    ScreenshotTimings, Timings,
};
use crate::stop::Leash;

/// Browser-wide settings.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    /// Network limits.
    pub fetch: FetchConfig,
    /// Run page JavaScript by default (requests can override it).
    pub javascript: bool,
    /// JavaScript limits.
    pub js: JsConfig,
    /// Skip files from well-known ad and tracking hosts by default (requests
    /// can override it). Pages load faster, but one that insists on them may
    /// look different.
    pub block_trackers: bool,
    /// Maximum pages loading at the same time.
    pub max_concurrency: usize,
    /// Maximum plans kept in the plan cache.
    pub plan_cache_capacity: usize,
    /// Minimum similarity for a non-exact plan-cache hit.
    pub plan_similarity: f32,
    /// Maximum rendered screenshots kept for reuse (0 disables the cache).
    /// A hit returns the stored PNG without running layout, paint or PNG
    /// encode again — fetch, parse and JavaScript still run.
    pub screenshot_cache_capacity: usize,
    /// Memory budget for cached PNGs in bytes (0 disables the cache).
    pub screenshot_cache_bytes: usize,
    /// Memory budget (approximate bytes) for reusing processed pages whose
    /// HTML has not changed; 0 disables it. A hit skips parsing and
    /// JavaScript. Pages with quick scripts are kept from the second visit on.
    /// Pages without scripts, or whose scripts touched the network, are not.
    pub page_cache_bytes: usize,
    /// Memory budget for keeping page scripts compiled, in memory only, so
    /// that pages with the same scripts need not compile them again; 0
    /// disables it. Not used if `js.scripts` is set.
    pub script_cache_bytes: usize,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            fetch: FetchConfig::default(),
            javascript: true,
            js: JsConfig::default(),
            block_trackers: false,
            max_concurrency: 64,
            plan_cache_capacity: 1024,
            plan_similarity: 0.9,
            screenshot_cache_capacity: 256,
            screenshot_cache_bytes: 32 * 1024 * 1024,
            page_cache_bytes: 32 * 1024 * 1024,
            script_cache_bytes: 32 * 1024 * 1024,
        }
    }
}

pub(crate) struct Inner {
    pub(crate) fetcher: Fetcher,
    pub(crate) limiter: Semaphore,
    /// JavaScript is CPU-bound: more engines than cores only adds memory
    /// and contention, so engines are limited to the core count.
    pub(crate) js_limiter: Arc<Semaphore>,
    /// Same reasoning for layout and painting.
    pub(crate) render_limiter: Arc<Semaphore>,
    pub(crate) plans: PlanCache<serde_json::Value>,
    pub(crate) plan_similarity: f32,
    pub(crate) javascript: bool,
    pub(crate) js: JsConfig,
    pub(crate) screenshots: crate::screenshot_cache::ScreenshotCache,
    pub(crate) pages: crate::page_cache::PageCache,
}

/// What a browser is doing with a page, for progress displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Stage {
    /// Waiting for a free slot, then for the site to send the page.
    Loading,
    /// Running the page's scripts, and loading what they ask for.
    Running,
    /// Loading images and styles, and drawing.
    Drawing,
}

type Watcher = Arc<dyn Fn(Stage) + Send + Sync>;

/// A headless browser. Cheap to clone; clones share connections, the
/// concurrency limit and the plan cache.
#[derive(Clone)]
pub struct Browser {
    pub(crate) inner: Arc<Inner>,
    /// The screen pages see.
    view: Viewport,
    block_trackers: bool,
    /// Told about every new stage.
    watcher: Option<Watcher>,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("available_slots", &self.inner.limiter.available_permits())
            .field("plans", &self.inner.plans.len())
            .field("javascript", &self.inner.javascript)
            .finish()
    }
}

/// A loaded page.
#[derive(Debug, Clone)]
pub struct Page {
    url: String,
    final_url: Url,
    status: u16,
    bytes: usize,
    content: PageContent,
    cached: bool,
    from_http_cache: bool,
    fetch_time: Duration,
    parse_time: Duration,
    js_time: Duration,
}

impl Page {
    /// URL that was requested.
    pub fn url(&self) -> &str {
        &self.url
    }
    /// URL after redirects.
    pub fn final_url(&self) -> &Url {
        &self.final_url
    }
    /// HTTP status code.
    pub fn status(&self) -> u16 {
        self.status
    }
    /// The parsed (and, if JavaScript ran, mutated) document.
    pub fn document(&self) -> &Document {
        &self.content.document
    }
    /// The page signature, computed after JavaScript ran.
    pub fn signature(&self) -> &Signature {
        &self.content.signature
    }
    /// What the page's JavaScript did, if any ran.
    pub fn js(&self) -> Option<&JsReport> {
        self.content.js.as_ref()
    }
    /// True when parsing and JavaScript were skipped because an identical
    /// download was processed before.
    pub fn cached(&self) -> bool {
        self.cached
    }
}

impl Browser {
    /// Creates a browser.
    pub fn new(config: BrowserConfig) -> Result<Self, Error> {
        let mut js = config.js;
        if js.scripts.is_none() && config.script_cache_bytes > 0 {
            js.scripts = Some(ScriptCache::new(config.script_cache_bytes));
        }
        Ok(Self {
            view: js.viewport,
            block_trackers: config.block_trackers,
            watcher: None,
            inner: Arc::new(Inner {
                fetcher: Fetcher::new(&config.fetch)?,
                limiter: Semaphore::new(config.max_concurrency.max(1)),
                js_limiter: Arc::new(Semaphore::new(cores())),
                render_limiter: Arc::new(Semaphore::new(cores())),
                plans: PlanCache::new(config.plan_cache_capacity),
                plan_similarity: config.plan_similarity,
                javascript: config.javascript,
                js,
                screenshots: crate::screenshot_cache::ScreenshotCache::new(
                    config.screenshot_cache_capacity,
                    config.screenshot_cache_bytes,
                ),
                pages: crate::page_cache::PageCache::new(config.page_cache_bytes),
            }),
        })
    }

    /// Number of processed pages currently in the page cache.
    pub fn page_cache_len(&self) -> usize {
        self.inner.pages.len()
    }

    /// Number of responses currently in the HTTP cache.
    pub fn http_cache_len(&self) -> usize {
        self.inner.fetcher.cached_responses()
    }

    /// Number of compiled scripts currently in the script cache.
    pub fn script_cache_len(&self) -> usize {
        self.inner.js.scripts.as_ref().map_or(0, ScriptCache::len)
    }

    /// Drops pages, files, scripts and screenshots from the caches that were not used
    /// for `age`. A program that keeps a browser for long can call this now
    /// and then, so that a quiet browser does not hold on to memory.
    pub fn forget_unused(&self, age: Duration) {
        self.inner.pages.forget_unused(age);
        self.inner.screenshots.forget_unused(age);
        self.inner.fetcher.forget_unused(age);
        if let Some(scripts) = &self.inner.js.scripts {
            scripts.forget_unused(age);
        }
    }

    /// Number of screenshots currently in the result cache.
    pub fn screenshot_cache_len(&self) -> usize {
        self.inner.screenshots.len()
    }

    /// The plan cache shared by every page of this browser.
    pub fn plans(&self) -> &PlanCache<serde_json::Value> {
        &self.inner.plans
    }

    /// Fetches and parses a page, running its JavaScript if the browser is
    /// configured to.
    pub async fn open(&self, url: &str) -> Result<Page, Error> {
        self.open_with(url, self.inner.javascript).await
    }

    /// Fetches and parses a page; `javascript` overrides the browser default.
    ///
    /// Pages without runnable scripts never start a JavaScript engine, so
    /// static pages cost the same with JavaScript enabled.
    pub async fn open_with(&self, url: &str, javascript: bool) -> Result<Page, Error> {
        self.open_waiting(url, javascript, &Wait::default()).await
    }

    /// The same browser with the screen of `render`: pages opened with it see
    /// that width, height and pixel ratio, and a phone if it is `mobile`.
    /// [`Browser::screenshot`] and [`Browser::stream`] do this themselves.
    #[must_use]
    pub fn with_view(&self, render: &headless_chicken_render::RenderOptions) -> Self {
        let (width, height) = render.layout_size();
        Self {
            inner: Arc::clone(&self.inner),
            block_trackers: self.block_trackers,
            watcher: self.watcher.clone(),
            view: Viewport {
                width,
                height,
                pixel_ratio: render.pixel_ratio(),
                mobile: render.mobile,
            },
        }
    }

    /// The same browser, calling `watcher` whenever a page gets to a new
    /// [`Stage`]. Not every page goes through all of them.
    #[must_use]
    pub fn with_progress(&self, watcher: impl Fn(Stage) + Send + Sync + 'static) -> Self {
        let mut browser = self.clone();
        browser.watcher = Some(Arc::new(watcher));
        browser
    }

    fn enter(&self, stage: Stage) {
        if let Some(watcher) = &self.watcher {
            watcher(stage);
        }
    }

    pub(crate) fn fetcher(&self) -> Fetcher {
        if self.view.mobile {
            self.inner.fetcher.mobile()
        } else {
            self.inner.fetcher.clone()
        }
    }

    /// The same browser, skipping files from ad and tracking hosts or not.
    /// `None` keeps the setting.
    #[must_use]
    pub fn with_trackers_blocked(&self, block: Option<bool>) -> Self {
        let mut browser = self.clone();
        browser.block_trackers = block.unwrap_or(self.block_trackers);
        browser
    }

    /// The fetcher for the files of a page, but not the page itself.
    pub(crate) fn file_fetcher(&self) -> Fetcher {
        let fetcher = self.fetcher();
        if self.block_trackers {
            fetcher.without_trackers()
        } else {
            fetcher
        }
    }

    pub(crate) fn js_config(&self) -> JsConfig {
        let mut config = self.inner.js.clone();
        config.viewport = self.view;
        self.fetcher()
            .user_agent()
            .clone_into(&mut config.user_agent);
        config
    }

    /// Like [`Browser::open_with`], letting the page run as `wait` asks:
    /// stop right after `load`, or run until a selector appears.
    pub async fn open_waiting(
        &self,
        url: &str,
        javascript: bool,
        wait: &Wait,
    ) -> Result<Page, Error> {
        self.open_inner(url, javascript, wait, None).await
    }

    /// Opens a page. With `render`, also starts downloading what a render
    /// of it will need, while its scripts run.
    async fn open_inner(
        &self,
        url: &str,
        javascript: bool,
        wait: &Wait,
        render: Option<&mut Preloads>,
    ) -> Result<Page, Error> {
        if let Some(css) = &wait.wait_for {
            // Fail before fetching rather than after running the page.
            Document::parse("", None).count(css)?;
        }
        let parsed = Url::parse(url).map_err(|err| Error::InvalidUrl {
            url: url.to_owned(),
            reason: err.to_string(),
        })?;

        self.enter(Stage::Loading);
        // Held for the whole page (fetch + JS) so concurrency also bounds
        // memory. Closed only if the semaphore is dropped, which cannot
        // happen while `self` is alive.
        let _permit = self.inner.limiter.acquire().await.ok();
        let response = self.fetcher().get(&parsed).await?;
        let fetcher = self.file_fetcher();

        let cache_key = self.inner.pages.enabled().then(|| {
            // Without scripts, a page is the same on every screen.
            let view = javascript.then_some(&self.view);
            let mut address = response.url.to_string();
            if self.block_trackers {
                address.push_str(" without trackers");
            }
            crate::page_cache::key(&address, &response.body, view, wait)
        });
        if let Some(content) = cache_key.as_ref().and_then(|k| self.inner.pages.get(k)) {
            return Ok(Page {
                url: url.to_owned(),
                final_url: response.url,
                status: response.status,
                bytes: response.bytes,
                content,
                cached: true,
                from_http_cache: response.from_cache,
                fetch_time: response.elapsed,
                parse_time: Duration::ZERO,
                js_time: Duration::ZERO,
            });
        }

        let parse_started = Instant::now();
        let mut document = Document::parse(&response.body, Some(&response.url));
        let mut parse_time = parse_started.elapsed();

        if let Some(preloads) = render {
            preloads.start(crate::loader::render_urls(&document), None);
        }

        let mut js_report = None;
        let mut js_time = Duration::ZERO;
        if javascript && headless_chicken_js::has_scripts(&document) {
            self.enter(Stage::Running);
            let mut config = self.js_config();
            // Dropped with this future when nobody waits for the page.
            let leash = Leash::new();
            config.stop = Some(leash.stop().flag());
            // Before waiting for an engine slot: scripts download meanwhile.
            let loader = NetLoader::new(
                fetcher,
                Handle::current(),
                &document,
                &config,
                leash.stop(),
                CookieJar::new(),
            );
            let slot = Arc::clone(&self.inner.js_limiter).acquire_owned().await;
            let js_started = Instant::now();
            let wait = wait.clone();
            let (tell, told) = tokio::sync::oneshot::channel();
            let work = tokio::task::spawn_blocking(move || {
                // Kept until the engine is gone, even if the caller left.
                let _slot = slot;
                let done = |doc, report| drop(tell.send((doc, report)));
                headless_chicken_js::run_page_then(
                    document,
                    Box::new(loader),
                    &config,
                    &wait,
                    done,
                );
            });
            let (doc, report) = match told.await {
                Ok(result) => result,
                Err(_) => match work.await {
                    Err(err) => std::panic::resume_unwind(err.into_panic()),
                    Ok(()) => unreachable!("a page always gives a result"),
                },
            };
            document = doc;
            js_report = Some(report);
            js_time = js_started.elapsed();
        }

        let document = document.into_flattened();
        let sign_started = Instant::now();
        let signature = Signature::of(&document);
        parse_time += sign_started.elapsed();

        // Only deterministic results are reusable: scripts that hit the
        // network or the time budget may produce a different DOM next time.
        let deterministic = js_report
            .as_ref()
            .is_none_or(|r| r.network_loads == 0 && !r.timed_out);
        let content = PageContent {
            document,
            signature,
            js: js_report,
        };
        if let Some(key) = cache_key
            && deterministic
            && self.inner.pages.wants(&key, content.js.as_ref())
        {
            self.inner.pages.insert(key, content.clone());
        }
        Ok(Page {
            url: url.to_owned(),
            final_url: response.url,
            status: response.status,
            bytes: response.bytes,
            content,
            cached: false,
            from_http_cache: response.from_cache,
            fetch_time: response.elapsed,
            parse_time,
            js_time,
        })
    }

    /// Opens a page and extracts a serializable report from it.
    pub async fn report(&self, url: &str, extract: &Extract) -> Result<PageReport, Error> {
        let started = Instant::now();
        let page = self
            .with_trackers_blocked(extract.block_trackers)
            .open_waiting(
                url,
                extract.js.unwrap_or(self.inner.javascript),
                &extract.wait,
            )
            .await?;
        let mut report = self.build_report(&page, extract)?;
        report.timings.total_ms = ms(started.elapsed());
        Ok(report)
    }

    /// Opens `url` and writes it as a PDF document.
    pub async fn pdf(&self, url: &str, request: &PdfRequest) -> Result<PdfResult, Error> {
        let started = Instant::now();
        let browser = self.with_trackers_blocked(request.block_trackers);
        let mut preloads = Preloads::new(browser.file_fetcher(), Handle::current());
        let page = browser
            .open_inner(
                url,
                request.js.unwrap_or(self.inner.javascript),
                &request.wait,
                Some(&mut preloads),
            )
            .await?;
        self.enter(Stage::Drawing);
        let html = crate::loader::render_html(&page.content.document);
        let title = page.content.document.title();
        let content = page.content;
        let base = page.final_url.clone();
        let options = request.render.clone();
        let leash = Leash::new();
        let fetcher = BatchFetcher {
            preloads: std::sync::Mutex::new(preloads),
            patience: self.inner.js.request_patience,
            stop: leash.stop(),
        };
        let slot = Arc::clone(&self.inner.render_limiter).acquire_owned().await;
        let made = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            // Freed here, on the kind of thread that made it, so that drawing a
            // long page can use the memory.
            drop(content);
            headless_chicken_render::pdf(&html, Some(&base), &fetcher, &options)
        })
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()))?;
        Ok(PdfResult {
            url: page.url,
            final_url: page.final_url.to_string(),
            status: page.status,
            title,
            pages: made.pages,
            resources_loaded: made.resources_loaded,
            resources_failed: made.resources_failed,
            bytes: made.bytes.len(),
            total_ms: ms(started.elapsed()),
            pdf: made.bytes,
        })
    }

    /// Reports on many pages concurrently (bounded by `max_concurrency`).
    /// Results are returned in the same order as `urls`.
    pub async fn report_many(
        &self,
        urls: Vec<String>,
        extract: Extract,
    ) -> Vec<Result<PageReport, Error>> {
        let extract = Arc::new(extract);
        let mut tasks = JoinSet::new();
        for (index, url) in urls.iter().cloned().enumerate() {
            let browser = self.clone();
            let extract = Arc::clone(&extract);
            tasks.spawn(async move { (index, browser.report(&url, &extract).await) });
        }

        let mut results: Vec<Option<Result<PageReport, Error>>> =
            std::iter::repeat_with(|| None).take(urls.len()).collect();
        while let Some(joined) = tasks.join_next().await {
            // A task can only fail to join if it panicked; the panic is
            // propagated so bugs are never silently swallowed.
            let (index, result) = match joined {
                Ok(value) => value,
                Err(err) => std::panic::resume_unwind(err.into_panic()),
            };
            results[index] = Some(result);
        }
        results.into_iter().flatten().collect()
    }

    /// Opens a page (running its JavaScript unless disabled) and renders it
    /// to a PNG: the viewport, or the whole page with `full_page`.
    ///
    /// When the browser's screenshot cache is enabled and the page's
    /// content signature plus options match a previous render, the cached
    /// PNG is returned (`cached: true`) without running layout, paint or
    /// PNG encode again.
    pub async fn screenshot(
        &self,
        url: &str,
        options: &ScreenshotOptions,
    ) -> Result<ScreenshotResult, Error> {
        let started = Instant::now();
        let browser = self
            .with_view(&options.render)
            .with_trackers_blocked(options.block_trackers);
        let mut preloads = Preloads::new(browser.file_fetcher(), Handle::current());
        let page = browser
            .open_inner(
                url,
                options.js.unwrap_or(self.inner.javascript),
                &options.wait,
                Some(&mut preloads),
            )
            .await?;

        // Cache lookup: the key combines the post-JS content hash (the
        // visible-text signature) and the options. A match means the user
        // would see the same pixels, so we can skip the render.
        // The key hashes the exact post-JavaScript HTML and final URL, so any
        // change to markup, inline styles or stylesheet links is a miss.
        // (Visible text alone is not enough: CSS changes alter pixels.)
        let html = crate::loader::render_html(&page.content.document);
        let cache_key = if self.inner.screenshots.enabled() {
            let mut digest = blake3::Hasher::new();
            digest.update(page.final_url.as_str().as_bytes());
            digest.update(&[u8::from(browser.block_trackers)]);
            digest.update(&[0]);
            digest.update(html.as_bytes());
            Some(crate::screenshot_cache::key_for(
                &digest.finalize().to_hex(),
                options,
            ))
        } else {
            None
        };
        if let Some(key) = cache_key.as_deref() {
            if let Some(hit) = self.inner.screenshots.get(key) {
                let mut result = (*hit).clone();
                // Keep the fields that describe *this* request; rendering
                // was skipped, so its stage timings stay zero.
                result.url = page.url.clone();
                result.final_url = page.final_url.to_string();
                result.status = page.status;
                result.title = page.content.document.title();
                result.timings.fetch_ms = ms(page.fetch_time);
                result.timings.parse_ms = ms(page.parse_time);
                result.timings.js_ms = ms(page.js_time);
                result.timings.resources_ms = 0.0;
                result.timings.layout_ms = 0.0;
                result.timings.paint_ms = 0.0;
                result.timings.encode_ms = 0.0;
                result.timings.total_ms = ms(started.elapsed());
                result.cached = true;
                return Ok(result);
            }
        }

        self.enter(Stage::Drawing);
        let title = page.content.document.title();
        let content = page.content;
        let base = page.final_url.clone();
        let render = options.render.clone();
        let leash = Leash::new();
        let fetcher = BatchFetcher {
            preloads: std::sync::Mutex::new(preloads),
            patience: self.inner.js.request_patience,
            stop: leash.stop(),
        };

        let slot = Arc::clone(&self.inner.render_limiter).acquire_owned().await;
        let shot = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            // Freed here, on the kind of thread that made it, so that drawing a
            // long page can use the memory.
            drop(content);
            headless_chicken_render::screenshot(&html, Some(&base), &fetcher, &render)
        })
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()))?;

        let result = ScreenshotResult {
            url: page.url,
            final_url: page.final_url.to_string(),
            status: page.status,
            title,
            width: shot.width,
            height: shot.height,
            resources_loaded: shot.resources_loaded,
            resources_failed: shot.resources_failed,
            bytes: shot.png.len(),
            timings: ScreenshotTimings {
                fetch_ms: ms(page.fetch_time),
                parse_ms: ms(page.parse_time),
                js_ms: ms(page.js_time),
                resources_ms: shot.resources_ms,
                layout_ms: shot.layout_ms,
                paint_ms: shot.paint_ms,
                encode_ms: shot.encode_ms,
                total_ms: ms(started.elapsed()),
            },
            png: shot.png,
            cached: false,
        };

        if let Some(key) = cache_key {
            self.inner
                .screenshots
                .insert(key, std::sync::Arc::new(result.clone()));
        }

        Ok(result)
    }

    fn build_report(&self, page: &Page, extract: &Extract) -> Result<PageReport, Error> {
        let started = Instant::now();
        let doc = &page.content.document;
        let matches = crate::report::select_all(doc, &extract.selectors)?;
        let plan = self
            .inner
            .plans
            .find(&page.content.signature, self.inner.plan_similarity)
            .map(|hit| PlanMatch {
                structure: hit.structure,
                similarity: hit.similarity,
                exact: hit.exact,
                plan: hit.value,
            });

        Ok(PageReport {
            url: page.url.clone(),
            final_url: page.final_url.to_string(),
            status: page.status,
            title: doc.title(),
            signature: page.content.signature.clone(),
            element_count: doc.element_count(),
            bytes: page.bytes,
            matches,
            links: extract.links.then(|| doc.links()),
            text: extract.text.then(|| doc.text()),
            html: extract.html.then(|| doc.to_html()),
            markdown: extract.markdown.then(|| doc.to_markdown()),
            tables: extract.tables.then(|| doc.tables()),
            metadata: extract.metadata.then(|| doc.metadata()),
            plan,
            js: page.content.js.clone(),
            cached: page.cached,
            http_cached: page.from_http_cache,
            timings: Timings {
                fetch_ms: ms(page.fetch_time),
                parse_ms: ms(page.parse_time),
                js_ms: ms(page.js_time),
                extract_ms: ms(started.elapsed()),
                total_ms: 0.0,
            },
        })
    }
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get)
}

pub(crate) fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use headless_chicken_testkit::FixtureServer;

    fn browser() -> Browser {
        Browser::new(BrowserConfig::default()).unwrap()
    }

    #[tokio::test]
    async fn open_parses_and_signs() {
        let server = FixtureServer::start().await;
        let page = browser()
            .open(server.url("/article").as_str())
            .await
            .unwrap();
        assert_eq!(page.status(), 200);
        assert_eq!(page.document().title().as_deref(), Some("Fixture Article"));
        assert_eq!(page.signature().structure.len(), 32);
    }

    #[tokio::test]
    async fn work_ends_when_nobody_waits_for_it() {
        let server = FixtureServer::start().await;
        let browser = browser();
        let slots = browser.inner.js_limiter.available_permits();
        for path in ["/slow-files", "/busy"] {
            let url = server.url(path);
            let page = browser.open(url.as_str());
            let left = tokio::time::timeout(Duration::from_millis(500), page).await;
            assert!(left.is_err(), "{path} was too quick");
            assert!(browser.inner.js_limiter.available_permits() < slots);
            let started = Instant::now();
            while browser.inner.js_limiter.available_permits() < slots {
                assert!(started.elapsed() < Duration::from_secs(1), "{path} goes on");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    #[tokio::test]
    async fn slow_files_do_not_hold_up_the_page() {
        let server = FixtureServer::start().await;
        let mut config = BrowserConfig::default();
        config.js.request_patience = Duration::from_millis(200);
        let browser = Browser::new(config).unwrap();
        let started = Instant::now();
        let shot = browser
            .screenshot(server.url("/slow-files").as_str(), &Default::default())
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(shot.title.as_deref(), Some("Slow files shown"));
        assert_eq!(shot.resources_failed, 1);
    }

    #[tokio::test]
    async fn watchers_hear_about_every_stage() {
        let server = FixtureServer::start().await;
        let (sender, stages) = std::sync::mpsc::channel();
        let browser = browser().with_progress(move |stage| sender.send(stage).unwrap());
        let url = server.url("/app");
        browser
            .screenshot(url.as_str(), &Default::default())
            .await
            .unwrap();
        browser
            .open(server.url("/cache/etag").as_str())
            .await
            .unwrap();
        let stages: Vec<_> = stages.try_iter().collect();
        assert_eq!(
            stages,
            [
                Stage::Loading,
                Stage::Running,
                Stage::Drawing,
                Stage::Loading
            ]
        );
    }

    #[tokio::test]
    async fn report_extracts_requested_data() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["h1".into(), "p.lead".into()],
            links: true,
            text: true,
            html: true,
            markdown: true,
            tables: true,
            metadata: true,
            js: None,
            block_trackers: None,
            wait: Wait::default(),
        };
        let report = browser()
            .report(server.url("/article").as_str(), &extract)
            .await
            .unwrap();
        assert_eq!(report.matches["h1"][0].text, "Headless Chicken fixture");
        let markdown = report.markdown.unwrap();
        assert!(
            markdown.contains("# Headless Chicken fixture"),
            "{markdown}"
        );
        assert!(report.html.unwrap().contains("<h1"));
        assert!(report.metadata.is_some() && report.tables.is_some());
        assert_eq!(report.matches["p.lead"][0].text, "Light as a feather.");
        let links = report.links.unwrap();
        assert_eq!(links.len(), 2);
        assert!(links[1].href.ends_with("/listing/3"));
        assert!(!report.text.unwrap().contains("hidden"));
        assert!(report.timings.total_ms >= report.timings.fetch_ms);
        assert!(report.plan.is_none());
    }

    #[tokio::test]
    async fn invalid_inputs_have_stable_codes() {
        let b = browser();
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["p".into(); crate::report::MAX_SELECTORS + 1],
            ..Default::default()
        };
        let err = b
            .report(server.url("/article").as_str(), &extract)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_request");
        let err = b.open("not a url").await.unwrap_err();
        assert_eq!(err.code(), "invalid_url");

        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["[[".into()],
            ..Default::default()
        };
        let err = b
            .report(server.url("/article").as_str(), &extract)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_selector");
    }

    #[tokio::test]
    async fn report_many_preserves_order_and_isolates_errors() {
        let server = FixtureServer::start().await;
        let urls = vec![
            server.url("/listing/1").to_string(),
            "ftp://nope".to_owned(),
            server.url("/listing/2").to_string(),
        ];
        let results = browser().report_many(urls, Extract::default()).await;
        assert_eq!(results.len(), 3);
        assert_eq!(
            results[0].as_ref().unwrap().title.as_deref(),
            Some("Listing 1")
        );
        assert_eq!(
            results[1].as_ref().unwrap_err().code(),
            "unsupported_scheme"
        );
        assert_eq!(
            results[2].as_ref().unwrap().title.as_deref(),
            Some("Listing 2")
        );
    }

    #[tokio::test]
    async fn report_many_handles_hundreds_of_pages() {
        let server = FixtureServer::start().await;
        let urls: Vec<_> = (0..300)
            .map(|i| server.url(&format!("/listing/{}", i % 7)).to_string())
            .collect();
        let results = browser().report_many(urls, Extract::default()).await;
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 300);
    }

    #[tokio::test]
    async fn known_page_types_hit_the_plan_cache() {
        let server = FixtureServer::start().await;
        let b = browser();
        let first = b.open(server.url("/listing/10").as_str()).await.unwrap();
        b.plans()
            .insert(first.signature(), serde_json::json!({"items": "li.item"}));

        let same = b
            .report(server.url("/listing/10").as_str(), &Extract::default())
            .await
            .unwrap();
        assert!(same.plan.as_ref().unwrap().exact);

        let similar = b
            .report(server.url("/listing/11").as_str(), &Extract::default())
            .await
            .unwrap();
        let hit = similar.plan.unwrap();
        assert!(!hit.exact);
        assert_eq!(hit.plan["items"], "li.item");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn javascript_rendered_content_is_extracted() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["li.item".into()],
            ..Default::default()
        };
        let report = browser()
            .report(server.url("/spa").as_str(), &extract)
            .await
            .unwrap();
        let js = report.js.as_ref().unwrap();
        assert!(js.errors.is_empty(), "{:?}", js.errors);
        assert_eq!(js.scripts_run, 1);
        assert_eq!(report.title.as_deref(), Some("SPA ready"));
        let names: Vec<_> = report.matches["li.item"]
            .iter()
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(names, ["Alpha", "Beta", "Gamma"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn javascript_can_be_disabled_per_request() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["li.item".into()],
            js: Some(false),
            ..Default::default()
        };
        let report = browser()
            .report(server.url("/spa").as_str(), &extract)
            .await
            .unwrap();
        assert!(report.js.is_none());
        assert!(report.matches["li.item"].is_empty());
        assert_eq!(report.title.as_deref(), Some("Loading…"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pages_see_the_screen_of_the_screenshot() {
        let server = FixtureServer::start().await;
        let url = server.url("/screen");
        let browser = browser();
        let shot = |json: &str| {
            let options: ScreenshotOptions = serde_json::from_str(json).unwrap();
            let (browser, url) = (browser.clone(), url.clone());
            async move { browser.screenshot(url.as_str(), &options).await.unwrap() }
        };
        let desktop = shot("{}").await;
        assert_eq!(desktop.title.as_deref(), Some("1280x800@1 mouse desktop"));
        let phone = shot(r#"{"mobile": true}"#).await;
        assert_eq!(phone.title.as_deref(), Some("390x844@2 touch mobile"));
        assert_eq!((phone.width, phone.height), (780, 1688));
        let zoomed = shot(r#"{"zoom": 2}"#).await;
        assert_eq!(zoomed.title.as_deref(), Some("640x400@2 mouse desktop"));
        assert_eq!((zoomed.width, zoomed.height), (1280, 800));
        // The phone's copy of the page was not cached for everyone.
        assert_eq!(shot("{}").await.title, desktop.title);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screenshots_render_javascript_output() {
        let server = FixtureServer::start().await;
        let options = ScreenshotOptions {
            render: headless_chicken_render::RenderOptions {
                width: 320,
                height: 240,
                full_page: true,
                ..Default::default()
            },
            js: None,
            block_trackers: None,
            wait: Wait::default(),
        };
        let shot = browser()
            .screenshot(server.url("/spa").as_str(), &options)
            .await
            .unwrap();
        assert_eq!(shot.title.as_deref(), Some("SPA ready"));
        assert_eq!(shot.width, 320);
        assert!(shot.height >= 240);
        assert_eq!(&shot.png[1..4], b"PNG");
        assert!(shot.timings.total_ms >= shot.timings.paint_ms);
    }

    #[tokio::test]
    async fn repeat_screenshots_of_the_same_page_hit_the_cache() {
        let server = FixtureServer::start().await;
        let options = ScreenshotOptions {
            render: headless_chicken_render::RenderOptions {
                width: 320,
                height: 240,
                full_page: true,
                ..Default::default()
            },
            js: None,
            block_trackers: None,
            wait: Wait::default(),
        };
        let browser = browser();
        let first = browser
            .screenshot(server.url("/spa").as_str(), &options)
            .await
            .unwrap();
        assert!(!first.cached, "first render is not a cache hit");
        assert_eq!(browser.screenshot_cache_len(), 1);

        let second = browser
            .screenshot(server.url("/spa").as_str(), &options)
            .await
            .unwrap();
        assert!(second.cached, "second render should hit the cache");
        assert_eq!(second.png, first.png, "cached PNG matches the first");
        assert_eq!(second.timings.paint_ms, 0.0);
        assert_eq!(second.timings.encode_ms, 0.0);
        assert_eq!(second.timings.layout_ms, 0.0);
        // Changing an option (here, a different width) must miss the cache
        // because the pixels would differ.
        let wider = ScreenshotOptions {
            render: headless_chicken_render::RenderOptions {
                width: 400,
                ..options.render.clone()
            },
            ..options.clone()
        };
        let third = browser
            .screenshot(server.url("/spa").as_str(), &wider)
            .await
            .unwrap();
        assert!(!third.cached, "different options should not hit");
        assert_eq!(browser.screenshot_cache_len(), 2);
    }

    #[tokio::test]
    async fn screenshot_cache_can_be_disabled() {
        let server = FixtureServer::start().await;
        let browser = Browser::new(BrowserConfig {
            screenshot_cache_bytes: 0,
            ..Default::default()
        })
        .unwrap();
        let options = ScreenshotOptions {
            render: headless_chicken_render::RenderOptions {
                width: 320,
                height: 240,
                full_page: true,
                ..Default::default()
            },
            js: None,
            block_trackers: None,
            wait: Wait::default(),
        };
        let first = browser
            .screenshot(server.url("/spa").as_str(), &options)
            .await
            .unwrap();
        let second = browser
            .screenshot(server.url("/spa").as_str(), &options)
            .await
            .unwrap();
        assert!(!first.cached);
        assert!(!second.cached);
        assert_eq!(browser.screenshot_cache_len(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unchanged_pages_skip_parsing_and_javascript() {
        let server = FixtureServer::start().await;
        let b = browser();
        let extract = Extract {
            selectors: vec!["li.item".into()],
            ..Default::default()
        };
        let first = b
            .report(server.url("/inline-js").as_str(), &extract)
            .await
            .unwrap();
        b.report(server.url("/inline-js").as_str(), &extract)
            .await
            .unwrap();
        // Kept the second time if the scripts were quick.
        let again = b
            .report(server.url("/inline-js").as_str(), &extract)
            .await
            .unwrap();
        assert!(!first.cached);
        assert!(again.cached);
        assert_eq!(again.timings.js_ms, 0.0);
        assert_eq!(
            again.matches["li.item"].len(),
            2,
            "cached DOM includes script output"
        );
        assert_eq!(first.signature, again.signature);
        assert_eq!(b.page_cache_len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unused_pages_are_forgotten() {
        let server = FixtureServer::start().await;
        let b = browser();
        let open = async || {
            b.report(server.url("/inline-js").as_str(), &Extract::default())
                .await
                .unwrap()
        };
        open().await;
        open().await;
        b.forget_unused(Duration::from_secs(60));
        assert!(open().await.cached);
        b.forget_unused(Duration::ZERO);
        assert_eq!((b.page_cache_len(), b.http_cache_len()), (0, 0));
        assert!(!open().await.cached);
        assert_eq!(b.page_cache_len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pages_whose_scripts_use_the_network_are_not_cached() {
        let server = FixtureServer::start().await;
        let b = browser();
        b.report(server.url("/spa").as_str(), &Extract::default())
            .await
            .unwrap();
        let again = b
            .report(server.url("/spa").as_str(), &Extract::default())
            .await
            .unwrap();
        assert!(!again.cached);
        assert!(again.js.unwrap().network_loads > 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pages_share_compiled_scripts() {
        let server = FixtureServer::start().await;
        for (script_cache_bytes, kept) in [(1 << 20, 1), (0, 0)] {
            let b = Browser::new(BrowserConfig {
                script_cache_bytes,
                ..Default::default()
            })
            .unwrap();
            for n in 0..4 {
                let url = server.url(&format!("/library/{n}"));
                let page = b.report(url.as_str(), &Extract::default()).await.unwrap();
                assert_eq!(page.title.as_deref(), Some(format!("Hi {n}").as_str()));
            }
            assert_eq!(b.script_cache_len(), kept);
            b.forget_unused(Duration::ZERO);
            assert_eq!(b.script_cache_len(), 0);
        }
    }

    #[tokio::test]
    async fn page_cache_can_be_disabled() {
        let server = FixtureServer::start().await;
        let b = Browser::new(BrowserConfig {
            page_cache_bytes: 0,
            ..Default::default()
        })
        .unwrap();
        for _ in 0..3 {
            let page = b
                .report(server.url("/inline-js").as_str(), &Extract::default())
                .await
                .unwrap();
            assert!(!page.cached);
        }
        assert_eq!(b.page_cache_len(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_can_wait_for_module_rendered_content() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["li.todo".into()],
            wait: Wait {
                wait_for: Some("li.todo".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = browser()
            .report(server.url("/app").as_str(), &extract)
            .await
            .unwrap();
        let js = report.js.as_ref().unwrap();
        assert!(js.errors.is_empty(), "{:?}", js.errors);
        assert_eq!(js.wait_for_found, Some(true));
        assert_eq!(report.matches["li.todo"][0].text, "Write tests");

        let bad = Extract {
            wait: Wait {
                wait_for: Some("[[".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let err = browser()
            .report(server.url("/app").as_str(), &bad)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_selector");
    }

    #[tokio::test]
    async fn trackers_can_be_skipped() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            text: true,
            block_trackers: Some(true),
            ..Default::default()
        };
        let url = server.url("/tracked");
        let report = browser().report(url.as_str(), &extract).await.unwrap();
        assert_eq!(report.text.as_deref(), Some("undefined"));
        let errors = report.js.unwrap().errors;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("skipped"), "{errors:?}");
        // The choice of one request does not stick.
        let plain = browser();
        assert!(plain.with_trackers_blocked(Some(true)).block_trackers);
        assert!(!plain.with_trackers_blocked(None).block_trackers);
    }

    #[tokio::test]
    async fn static_pages_never_start_the_js_engine() {
        let server = FixtureServer::start().await;
        let report = browser()
            .report(server.url("/listing/3").as_str(), &Extract::default())
            .await
            .unwrap();
        assert!(report.js.is_none());
        assert_eq!(report.timings.js_ms, 0.0);
    }
}
