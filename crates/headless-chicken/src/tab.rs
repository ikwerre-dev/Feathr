//! Tabs: pages for developer tools, driven by whoever owns the thread.
//!
//! Unlike a [`Session`](crate::Session), a [`Tab`] runs in real time and
//! takes commands of the Chrome DevTools Protocol. It lives on the thread
//! that made it, which calls [`Tab::turn`] and [`Tab::rest`] in a loop;
//! [`TabControl::wake`] ends a rest from another thread.

use std::sync::Arc;
use std::time::Duration;

use headless_chicken_dom::Document;
use headless_chicken_js::{Inspector, JsPage, Navigation, Viewport};
use headless_chicken_net::{CookieJar, Fetcher, RawResponse, Visit};
use headless_chicken_render::{Painter, PdfOptions, RenderOptions};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use url::Url;

use crate::Error;
use crate::browser::Browser;
use crate::loader::{BatchFetcher, NetLoader, Preloads};
use crate::stop::{Leash, Stop};
use crate::traffic::{Line, Traffic};

/// Longest a page may keep its thread busy without a break.
const TURN_BUDGET: Duration = Duration::from_secs(10);

/// Longest wait for a file. A program may decide about each request.
const PATIENCE: Duration = Duration::from_secs(30);

/// How much memory the scripts of a tab may use. Tools bring large scripts
/// of their own and keep pages open for long.
const MEMORY: usize = 256 * 1024 * 1024;

/// Most pixels a picture may have on a side.
const MAX_SIDE: f64 = 16_384.0;

/// How a tab presents itself to websites, and what they may keep.
#[derive(Clone, Default)]
pub struct TabOptions {
    /// The size of the page.
    pub viewport: Viewport,
    /// A `User-Agent` other than the browser's.
    pub user_agent: Option<String>,
    /// Headers sent with every request.
    pub headers: Vec<(String, String)>,
    /// Cookies of the tab. Clones share them.
    pub jar: CookieJar,
    /// Who watches what the tab loads.
    pub traffic: Option<Arc<dyn Traffic>>,
}

impl std::fmt::Debug for TabOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabOptions").finish_non_exhaustive()
    }
}

/// Wakes a [`Tab`] from another thread. The tab stops whatever it does when
/// the last clone is dropped.
#[derive(Debug, Clone)]
pub struct TabControl {
    waker: Arc<Notify>,
    _leash: Arc<Leash>,
}

impl TabControl {
    /// Ends the [`Tab::rest`] going on, or else the next one.
    pub fn wake(&self) {
        self.waker.notify_one();
    }
}

/// Part of a page to take a picture of, in CSS pixels from its top left
/// corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    /// Distance from the left edge of the page.
    pub x: f64,
    /// Distance from the top of the page.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
    /// Enlargement, besides the device's pixel ratio.
    pub scale: f64,
}

/// A page driven by commands. See the [module's description](self).
pub struct Tab {
    browser: Browser,
    runtime: Handle,
    stop: Stop,
    waker: Arc<Notify>,
    page: Option<(JsPage, Url)>,
    viewport: Viewport,
}

impl std::fmt::Debug for Tab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tab").finish_non_exhaustive()
    }
}

impl Browser {
    /// The client of a tab: as its options say.
    fn tab_fetcher(&self, options: &TabOptions, files: bool) -> Result<Fetcher, Error> {
        let fetcher = if files {
            self.file_fetcher()
        } else {
            self.fetcher()
        };
        let mut headers = options.headers.clone();
        if let Some(name) = &options.user_agent {
            headers.push(("user-agent".to_owned(), name.clone()));
        }
        Ok(fetcher.with_headers(&headers)?)
    }

    /// What `navigator.userAgent` is without anything set.
    pub fn user_agent(&self) -> String {
        self.fetcher().user_agent().to_owned()
    }

    /// Makes one request for the document of a tab. Redirects are returned,
    /// not followed.
    pub async fn visit(
        &self,
        options: &TabOptions,
        visit: Visit<'_>,
    ) -> Result<RawResponse, Error> {
        let visit = Visit {
            jar: Some(&options.jar),
            ..visit
        };
        Ok(self.tab_fetcher(options, false)?.visit(visit).await?)
    }

    /// A tab for this thread. Must be called where [`Handle::enter`] is in
    /// effect, on a thread that may block.
    pub fn tab(&self) -> Result<(Tab, TabControl), Error> {
        let runtime = Handle::try_current().map_err(|e| Error::Session(e.to_string()))?;
        let leash = Leash::new();
        let waker = Arc::new(Notify::new());
        let tab = Tab {
            browser: self.clone(),
            runtime,
            stop: leash.stop(),
            waker: Arc::clone(&waker),
            page: None,
            viewport: Viewport::default(),
        };
        let control = TabControl {
            waker,
            _leash: Arc::new(leash),
        };
        Ok((tab, control))
    }
}

impl Tab {
    /// Replaces the page. Nothing of the new one runs before the next
    /// [`turn`](Self::turn). `setup` is JSON for `inspector.js`.
    pub fn show(
        &mut self,
        url: &Url,
        html: &str,
        options: &TabOptions,
        inspector: Box<dyn Inspector>,
        setup: &str,
    ) -> Result<(), Error> {
        self.page = None;
        self.viewport = options.viewport;
        let mut config = self.browser.js_config();
        config.viewport = options.viewport;
        config.memory_limit = config.memory_limit.max(MEMORY);
        config.time_budget = TURN_BUDGET;
        config.request_patience = PATIENCE;
        config.network_budget = PATIENCE;
        config.stop = Some(self.stop.flag());
        let fetcher = self.browser.tab_fetcher(options, true)?;
        fetcher.user_agent().clone_into(&mut config.user_agent);
        let doc = Document::parse(html, Some(url));
        let loader = NetLoader::new(
            Line::watched(fetcher, options.traffic.clone()),
            self.runtime.clone(),
            &doc,
            &config,
            self.stop.clone(),
            options.jar.clone(),
        )
        .woken_by(Arc::clone(&self.waker));
        let page = JsPage::inspected(doc, Box::new(loader), &config, inspector, setup)
            .map_err(Error::Session)?;
        self.page = Some((page, url.clone()));
        Ok(())
    }

    /// Whether the tab was told to stop.
    pub fn stopped(&self) -> bool {
        self.stop.is_set()
    }

    /// Carries out a command. See [`Inspector::reply`].
    pub fn command(&mut self, id: u64, method: &str, params: &str) {
        if let Some((page, _)) = &mut self.page {
            page.inspect(id, method, params);
        }
    }

    /// The size used for pictures from now on. The page learns of its size
    /// through a command.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    /// Runs what is due in the page.
    pub fn turn(&mut self) {
        if let Some((page, _)) = &mut self.page {
            page.turn();
        }
    }

    /// Waits for `most` at the longest, or until there is something to do.
    pub fn rest(&mut self, most: Duration) {
        if let Some((page, _)) = &mut self.page {
            page.rest(most);
        } else {
            let news = async { tokio::time::timeout(most, self.waker.notified()).await };
            // Either way there is nothing more to wait for.
            let _ = self.runtime.block_on(news);
        }
    }

    /// Requests of scripts that wait for an answer.
    pub fn requests_in_flight(&self) -> usize {
        self.page
            .as_ref()
            .map_or(0, |(page, _)| page.requests_in_flight())
    }

    /// Where a link, form or script wants to go, if anywhere.
    pub fn take_navigation(&mut self) -> Option<Navigation> {
        self.page.as_mut()?.0.take_navigation()
    }

    /// The title of the document.
    pub fn title(&self) -> String {
        let title = self.page.as_ref().and_then(|(p, _)| p.document().title());
        title.unwrap_or_default()
    }

    /// Draws part of the page as a file of a MIME type (`image/png`,
    /// `image/jpeg`, `image/webp`). `quality` from 0 to 1 is for JPEG.
    pub fn picture(
        &mut self,
        options: &TabOptions,
        area: Area,
        kind: &str,
        quality: f64,
    ) -> Result<Vec<u8>, Error> {
        let bad = |what: &str| Error::InvalidRequest(what.to_owned());
        let Some((page, url)) = &mut self.page else {
            return Err(bad("no page is open"));
        };
        let url = url.clone();
        let numbers = [area.x, area.y, area.width, area.height, area.scale];
        if !numbers.iter().all(|n| n.is_finite()) || area.width <= 0.0 || area.height <= 0.0 {
            return Err(bad("the area of the picture is empty"));
        }
        let ratio = f64::from(self.viewport.pixel_ratio) * area.scale.clamp(0.1, 10.0);
        let ratio = ratio.clamp(0.25, 4.0);
        let (view_width, view_height) = (self.viewport.width, self.viewport.height);
        let bottom = area.y.max(0.0) + area.height;
        let full_page = area.y > 0.0 || bottom > f64::from(view_height);
        if area.width.max(area.height) * ratio > MAX_SIDE || bottom * ratio > MAX_SIDE {
            return Err(bad("the picture would be too large"));
        }
        let html = shown(page);
        let fetcher = self.files(options)?;
        let render = RenderOptions {
            width: view_width,
            height: view_height,
            full_page,
            scale: ratio as f32,
            mobile: self.viewport.mobile,
            ..RenderOptions::default()
        };
        let limiter = Arc::clone(&self.browser.inner.render_limiter);
        let _permit = self.runtime.block_on(limiter.acquire()).ok();
        let shot = headless_chicken_render::screenshot(&html, Some(&url), &fetcher, &render)?;
        let device = |n: f64| (n * ratio).round();
        let (x, y) = (device(area.x) as i32, device(area.y) as i32);
        let (width, height) = (
            device(area.width).max(1.0) as u32,
            device(area.height).max(1.0) as u32,
        );
        let whole = x == 0 && y == 0 && width == shot.width && height == shot.height;
        if whole && kind == "image/png" {
            return Ok(shot.png);
        }
        crop(shot.png, (x, y, width, height), kind, quality)
            .ok_or_else(|| bad("the picture could not be made"))
    }

    /// Puts the page on paper as a PDF document.
    pub fn pdf(&mut self, options: &TabOptions, paper: &PdfOptions) -> Result<Vec<u8>, Error> {
        let Some((page, url)) = &mut self.page else {
            return Err(Error::InvalidRequest("no page is open".to_owned()));
        };
        let url = url.clone();
        let html = shown(page);
        let fetcher = self.files(options)?;
        let limiter = Arc::clone(&self.browser.inner.render_limiter);
        let _permit = self.runtime.block_on(limiter.acquire()).ok();
        Ok(headless_chicken_render::pdf(&html, Some(&url), &fetcher, paper)?.bytes)
    }

    /// Loads what drawing the page needs.
    fn files(&self, options: &TabOptions) -> Result<BatchFetcher, Error> {
        let line = Line::watched(
            self.browser.tab_fetcher(options, true)?,
            options.traffic.clone(),
        );
        Ok(BatchFetcher {
            preloads: std::sync::Mutex::new(Preloads::new(line, self.runtime.clone())),
            patience: PATIENCE,
            stop: self.stop.clone(),
        })
    }
}

/// The page as it looks now, for drawing.
fn shown(page: &mut JsPage) -> String {
    page.show_forms();
    crate::loader::render_html(&page.document().flattened())
}

/// Cuts a part out of a picture. What lies outside of it is white.
fn crop(
    png: Vec<u8>,
    (x, y, width, height): (i32, i32, u32, u32),
    kind: &str,
    quality: f64,
) -> Option<Vec<u8>> {
    let mut painter = Painter::new();
    let (whole, _, _) = painter.decode(png)?;
    let mut pixels = painter.read(whole, x, y, width, height)?;
    painter.discard(whole);
    for pixel in pixels.chunks_exact_mut(4).filter(|p| p[3] == 0) {
        pixel.fill(255);
    }
    let part = painter.make(width, height)?;
    painter.write(part, 0, 0, width, pixels);
    let (made, file) = painter.encode(part, kind, quality)?;
    (made == kind).then_some(file)
}
