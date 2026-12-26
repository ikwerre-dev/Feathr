//! Layout, paint and screenshots for Headless Chicken.
//!
//! [`screenshot`] turns an HTML document into a picture, and [`pdf`](pdf())
//! into a PDF, using the Blitz engine:
//! Stylo (Firefox's CSS engine) for styles, Taffy for block/flex/grid
//! layout, Parley for text and Vello's CPU rasterizer for painting. No GPU,
//! no browser process.
//!
//! Stylesheets, fonts and images the page references are requested through a
//! caller-supplied [`ResourceFetcher`], in batches, so the caller decides how
//! (and whether) the network is used. This crate contains no network code.
//!
//! Fonts are loaded from well-known font files on disk the first time a
//! screenshot is taken, not through the OS font APIs. That keeps the
//! platform's font frameworks out of the process until rendering is
//! actually used, so plain page loads keep their fast startup.

mod canvas;
mod clips;
mod colors;
mod fonts;
mod limits;
mod live;
mod pdf;
mod shifted;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{DocumentConfig, Point, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use serde::{Deserialize, Serialize};
use style::computed_values::background_attachment::single_value::T as Attachment;
use style::computed_values::position::T as Position;
use url::Url;

pub use canvas::{Painter, TextSize, css_color, image_size};
pub use live::LiveLayout;
pub use pdf::{Paper, Pdf, PdfOptions};
use shifted::Shifted;

/// Fetches page subresources (stylesheets, fonts, images) in batches.
pub trait ResourceFetcher: Sync {
    /// Fetches every URL; results are returned in the same order.
    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>>;

    /// Whether nobody waits for the picture any more. Checked between steps;
    /// rendering then ends with [`RenderError::Cancelled`].
    fn cancelled(&self) -> bool {
        false
    }
}

/// A fetcher that loads nothing: the page renders with inline styles only.
#[derive(Debug, Default, Clone, Copy)]
pub struct Offline;

impl ResourceFetcher for Offline {
    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>> {
        urls.iter().map(|_| Err("offline".to_owned())).collect()
    }
}

/// Screenshot settings.
///
/// Read from JSON, every field is optional, and `mobile` changes the
/// defaults of the others to [`RenderOptions::phone`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "PartialOptions")]
pub struct RenderOptions {
    /// Viewport width in CSS pixels.
    pub width: u32,
    /// Viewport height in CSS pixels.
    pub height: u32,
    /// Capture the whole scrollable page instead of just the viewport.
    pub full_page: bool,
    /// Device pixel ratio (2.0 for "retina" screenshots).
    pub scale: f32,
    /// Page zoom, like Ctrl and + in a browser (1.5 is 150%). The picture
    /// keeps its size, and the page has less room in it.
    pub zoom: f32,
    /// Load the page as a phone does: touch screen, mobile user agent.
    pub mobile: bool,
    /// Hard cap on the output height in device pixels.
    pub max_height: u32,
    /// Maximum subresources (stylesheets, fonts, images) loaded.
    pub max_resources: usize,
    /// The kind of file.
    pub format: Format,
    /// How much of a JPEG's detail is kept, 1 to 100.
    pub quality: u8,
}

/// The kind of file a screenshot becomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Exact.
    #[default]
    Png,
    /// Smaller for pages with photographs, but not exact.
    #[serde(alias = "jpg")]
    Jpeg,
}

impl Format {
    /// The media type, for `Content-Type`.
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            full_page: false,
            scale: 1.0,
            zoom: 1.0,
            mobile: false,
            max_height: 16_384,
            max_resources: 128,
            format: Format::Png,
            quality: 80,
        }
    }
}

impl RenderOptions {
    /// A phone: 390 by 844 CSS pixels, two device pixels each.
    pub fn phone() -> Self {
        Self {
            width: 390,
            height: 844,
            scale: 2.0,
            mobile: true,
            ..Self::default()
        }
    }

    fn zoom_factor(&self) -> f32 {
        self.zoom.clamp(0.25, 4.0)
    }

    /// The size pages see and are laid out for: the viewport divided by the
    /// zoom.
    pub fn layout_size(&self) -> (u32, u32) {
        let css = |v: u32| ((v as f32 / self.zoom_factor()).round() as u32).max(1);
        (css(self.width), css(self.height))
    }

    /// Device pixels per CSS pixel of the page: scale times zoom.
    pub fn pixel_ratio(&self) -> f32 {
        self.scale.clamp(0.25, 4.0) * self.zoom_factor()
    }
}

/// [`RenderOptions`] as written by a caller, who may leave anything out.
#[derive(Default, Deserialize)]
#[serde(default)]
struct PartialOptions {
    width: Option<u32>,
    height: Option<u32>,
    full_page: bool,
    scale: Option<f32>,
    zoom: Option<f32>,
    mobile: bool,
    max_height: Option<u32>,
    max_resources: Option<usize>,
    format: Format,
    quality: Option<u8>,
}

impl From<PartialOptions> for RenderOptions {
    fn from(given: PartialOptions) -> Self {
        let base = if given.mobile {
            Self::phone()
        } else {
            Self::default()
        };
        Self {
            width: given.width.unwrap_or(base.width),
            height: given.height.unwrap_or(base.height),
            full_page: given.full_page,
            scale: given.scale.unwrap_or(base.scale),
            zoom: given.zoom.unwrap_or(base.zoom),
            mobile: given.mobile,
            max_height: given.max_height.unwrap_or(base.max_height),
            max_resources: given.max_resources.unwrap_or(base.max_resources),
            format: given.format,
            quality: given.quality.unwrap_or(base.quality),
        }
    }
}

/// Errors produced while rendering.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// The requested size is zero or too large.
    #[error("invalid screenshot size {width}x{height}")]
    InvalidSize {
        /// Width in device pixels.
        width: u32,
        /// Height in device pixels.
        height: u32,
    },
    /// Writing the picture failed.
    #[error("encoding the picture failed: {0}")]
    Encode(String),
    /// The page took longer than [`PAINT_BUDGET`] to draw, or would.
    #[error("the page is too expensive to draw")]
    TooSlow,
    /// [`ResourceFetcher::cancelled`] asked to stop.
    #[error("cancelled")]
    Cancelled,
    /// The renderer failed on this page.
    #[error("the renderer failed on this page")]
    Crashed,
}

/// A rendered screenshot.
#[derive(Debug, Clone)]
pub struct Screenshot {
    /// The file, a PNG unless [`RenderOptions::format`] says otherwise.
    pub png: Vec<u8>,
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// Subresources loaded.
    pub resources_loaded: usize,
    /// Subresources that failed or were skipped.
    pub resources_failed: usize,
    /// Style and layout time in milliseconds (excluding resource loading).
    pub layout_ms: f64,
    /// Resource loading time in milliseconds.
    pub resources_ms: f64,
    /// Rasterization time in milliseconds.
    pub paint_ms: f64,
    /// Encoding time in milliseconds.
    pub encode_ms: f64,
}

/// Queues Blitz's resource requests so they can be fetched in batches.
#[derive(Default)]
struct QueueProvider {
    queue: Mutex<Vec<(Request, Box<dyn NetHandler>)>>,
}

impl NetProvider for QueueProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        if let Ok(mut q) = self.queue.lock() {
            q.push((request, handler));
        }
    }
}

impl QueueProvider {
    fn take(&self) -> Vec<(Request, Box<dyn NetHandler>)> {
        self.queue
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

const MAX_RESOURCE_ROUNDS: usize = 6;

/// Most files drawn from `data:` URLs. They are part of the page and need no
/// download, so they don't count as resources.
const MAX_EMBEDDED: usize = 2048;

/// The contents of a `data:` URL.
fn embedded(url: &Url) -> Result<Vec<u8>, String> {
    let data = data_url::DataUrl::process(url.as_str()).map_err(|err| err.to_string())?;
    let (body, _) = data.decode_to_vec().map_err(|err| err.to_string())?;
    Ok(body)
}

/// Height of each horizontal strip in device pixels. Chosen so that a
/// 1280×512 RGBA buffer is about 2.5 MB — one strip at a time holds
/// well under the budget even for very wide pages.
const STRIP_HEIGHT_DEVICE: u32 = 512;

/// Most pixels of a JPEG, which is not encoded strip by strip.
const MAX_JPEG_PIXELS: u64 = 64_000_000;

/// How far into its CSS animations a page is drawn. Much of what pages show
/// fades or slides in, and is invisible at the start.
const SETTLED: Duration = Duration::from_secs(5);

/// Longest time spent painting. Checked between strips, so a picture can take
/// a little longer.
pub const PAINT_BUDGET: Duration = Duration::from_secs(20);

/// Stack of the thread a page is drawn on. Style, layout, paint and SVG
/// parsing recurse once or more per nested element; only the part a page
/// uses takes up memory.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Bytes of HTML from which several threads lay out the text of a page.
const LONG_PAGE: usize = 256 * 1024;

/// Renders `html` to a PNG, on a thread of its own.
///
/// Callers limit how deep and how long `html` is.
pub fn screenshot(
    html: &str,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
    options: &RenderOptions,
) -> Result<Screenshot, RenderError> {
    apart(html, || draw(html, base_url, fetcher, options))
}

/// Writes `html` as a PDF document, on a thread of its own.
///
/// Callers limit how deep and how long `html` is.
pub fn pdf(
    html: &str,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
    options: &PdfOptions,
) -> Result<Pdf, RenderError> {
    apart(html, || {
        let sheet = options.sheet();
        let mut page = lay_out(
            html,
            base_url,
            fetcher,
            (sheet.width, sheet.height),
            1.0,
            options.max_resources,
        )?;
        let height = page.css_height(sheet.height as f32);
        let (bytes, pages) = pdf::write(&mut page.doc, sheet, height.into(), base_url, fetcher)?;
        Ok(Pdf {
            bytes,
            pages,
            resources_loaded: page.loaded,
            resources_failed: page.failed,
        })
    })
}

/// Runs `work` on a thread with a large stack.
fn apart<T: Send>(
    html: &str,
    work: impl FnOnce() -> Result<T, RenderError> + Send,
) -> Result<T, RenderError> {
    // Short pages do not gain from more threads.
    let threads = if html.len() < LONG_PAGE {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    let pool = pool(threads)?;
    catch_unwind(AssertUnwindSafe(|| pool.install(work))).unwrap_or(Err(RenderError::Crashed))
}

/// Threads with stacks deep enough for any page. Layout hands work to the
/// pool it runs in; the shared one has small stacks.
fn pool(threads: usize) -> Result<rayon::ThreadPool, RenderError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|_| "render".to_owned())
        .stack_size(STACK_BYTES)
        .build()
        .map_err(|_| RenderError::Crashed)
}

/// Hands a file to the renderer, unless it is too large to decode. Returns
/// whether it was usable.
fn deliver(
    url: String,
    handler: Box<dyn NetHandler>,
    result: Result<Vec<u8>, String>,
    pixels: &mut u64,
) -> bool {
    match result {
        Ok(body) if !limits::admit(&body, pixels) => {
            handler.error(url, "too large to decode".into());
            false
        }
        Ok(body) => {
            let body = match std::str::from_utf8(&body).map(colors::plain_colors) {
                Ok(std::borrow::Cow::Owned(css)) => css.into_bytes(),
                _ => body,
            };
            handler.bytes(url, bytes::Bytes::from(body));
            true
        }
        Err(err) => {
            handler.error(url, err);
            false
        }
    }
}

/// A page with its files loaded and its boxes in place.
struct LaidOut {
    doc: HtmlDocument,
    loaded: usize,
    failed: usize,
    layout_ms: f64,
    resources_ms: f64,
}

impl LaidOut {
    /// Height of all there is to see, at least `least`.
    fn css_height(&self, least: f32) -> f32 {
        let root = self.doc.root_element();
        root.final_layout()
            .size
            .height
            .max(root.scroll_height())
            .max(least)
    }
}

fn draw(
    html: &str,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
    options: &RenderOptions,
) -> Result<Screenshot, RenderError> {
    let scale = options.scale.clamp(0.25, 4.0);
    let device = |css: u32| (css as f32 * scale).round() as u32;
    // Zooming packs more device pixels into each of the page's CSS pixels.
    let ratio = options.pixel_ratio();
    let (vw, vh) = (device(options.width), device(options.height));
    if vw == 0 || vh == 0 || vw > 16_384 || vh > options.max_height {
        return Err(RenderError::InvalidSize {
            width: vw,
            height: vh,
        });
    }

    let mut page = lay_out(
        html,
        base_url,
        fetcher,
        (vw, vh),
        ratio,
        options.max_resources,
    )?;
    let height = if options.full_page {
        let css_height = page.css_height(vh as f32 / ratio);
        ((css_height * ratio).ceil() as u32).clamp(1, options.max_height)
    } else {
        vh
    };
    let (png, paint_ms, encode_ms) = encode(&mut page.doc, ratio, vw, height, options, &|| {
        fetcher.cancelled()
    })?;

    Ok(Screenshot {
        png,
        width: vw,
        height,
        resources_loaded: page.loaded,
        resources_failed: page.failed,
        layout_ms: page.layout_ms,
        resources_ms: page.resources_ms,
        paint_ms,
        encode_ms,
    })
}

/// Parses `html`, loads its files and lays it out for a window of
/// `size` device pixels, `ratio` of them to a CSS pixel.
fn lay_out(
    html: &str,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
    (vw, vh): (u32, u32),
    ratio: f32,
    max_resources: usize,
) -> Result<LaidOut, RenderError> {
    let provider = Arc::new(QueueProvider::default());
    let html = &*colors::plain_style_blocks(html);
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            base_url: base_url.map(Url::to_string),
            viewport: Some(Viewport::new(vw, vh, ratio, ColorScheme::Light)),
            net_provider: Some(Arc::clone(&provider) as Arc<dyn NetProvider>),
            font_ctx: Some(fonts::context(html)),
            // Growing the list of nodes copies all of them. Closing tags make
            // up for the texts in between.
            node_capacity: html.bytes().filter(|&b| b == b'<').count(),
            ..Default::default()
        },
    );

    if html.contains("data-modal") || html.contains("data-popover-open") {
        doc.add_user_agent_stylesheet(UserAgentStylesheet::parse(TOP_LAYER));
    }

    if html.contains("<select") || html.contains("type=\"file\"") {
        doc.add_user_agent_stylesheet(UserAgentStylesheet::parse(CONTROLS));
    }

    // Load subresources in rounds: stylesheets can import more stylesheets
    // and fonts, so keep going until nothing new is requested.
    let resources_started = Instant::now();
    let (mut loaded, mut failed) = (0usize, 0usize);
    let mut pixels = limits::MAX_IMAGE_PIXELS;
    let mut embedded_files = 0usize;
    let (mut laid_out, mut layout_time) = (false, Duration::ZERO);
    // Whether the layout is missing something that arrived since.
    let mut outdated = true;
    for _ in 0..MAX_RESOURCE_ROUNDS {
        if fetcher.cancelled() {
            return Err(RenderError::Cancelled);
        }
        doc.handle_messages();
        let mut batch = provider.take();
        if batch.is_empty() && !laid_out {
            // Backgrounds are asked for once the styles are known.
            let started = Instant::now();
            doc.resolve_at_time_origin();
            layout_time += started.elapsed();
            laid_out = true;
            outdated = false;
            batch = provider.take();
        }
        if batch.is_empty() {
            break;
        }
        outdated = true;
        let (inline, batch): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .partition(|(request, _)| request.url.scheme() == "data");
        for (request, handler) in inline {
            let body = if embedded_files < MAX_EMBEDDED {
                embedded(&request.url)
            } else {
                Err("too many embedded files".to_owned())
            };
            embedded_files += 1;
            deliver(request.url.to_string(), handler, body, &mut pixels);
        }
        let budget = max_resources.saturating_sub(loaded + failed);
        let (wanted, skipped): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .enumerate()
            .partition(|(i, _)| *i < budget);
        for (_, (request, handler)) in skipped {
            failed += 1;
            handler.error(request.url.to_string(), "resource limit reached".into());
        }
        let urls: Vec<Url> = wanted.iter().map(|(_, (r, _))| r.url.clone()).collect();
        let results = fetcher.fetch(&urls);
        for ((_, (request, handler)), result) in wanted.into_iter().zip(results) {
            if deliver(request.url.to_string(), handler, result, &mut pixels) {
                loaded += 1;
            } else {
                failed += 1;
            }
        }
    }
    doc.handle_messages();
    // Anything still queued past the round limit will never arrive.
    for (request, handler) in provider.take() {
        failed += 1;
        outdated = true;
        handler.error(request.url.to_string(), "too many nested resources".into());
    }
    doc.handle_messages();
    let resources_ms = ms(resources_started.elapsed().saturating_sub(layout_time));

    if fetcher.cancelled() {
        return Err(RenderError::Cancelled);
    }
    let layout_started = Instant::now();
    // Going over a long page again takes a quarter more memory.
    if outdated {
        doc.resolve_at_time_origin();
    }
    if doc.is_animating() {
        doc.resolve_frame(Timestamp::from_duration(SETTLED));
    }
    clips::contain_escapes(&mut doc);
    limits::simplify(&mut doc)?;
    Ok(LaidOut {
        doc,
        loaded,
        failed,
        layout_ms: ms(layout_time + layout_started.elapsed()),
        resources_ms,
    })
}

/// Paints the page and encodes it as `options` ask. Returns the file with
/// the times painting and encoding took.
fn encode(
    doc: &mut HtmlDocument,
    scale: f32,
    width: u32,
    height: u32,
    options: &RenderOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, f64, f64), RenderError> {
    use std::io::Write;
    let err = |e: &dyn std::fmt::Display| RenderError::Encode(e.to_string());
    let started = Instant::now();
    // Start with one strip's worth of capacity; a PNG of a well-compressing
    // page is usually smaller than that, and the Vec grows for the rest.
    // Allocating the full raw size up front would wipe out the memory win.
    let mut out = Vec::with_capacity(width as usize * STRIP_HEIGHT_DEVICE as usize);
    let paint = match options.format {
        Format::Png => {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fastest);
            encoder.set_filter(png::Filter::Sub);
            let mut writer = encoder.write_header().map_err(|e| err(&e))?;
            let mut stream = writer.stream_writer().map_err(|e| err(&e))?;
            let paint = paint_strips(doc, scale, width, height, cancelled, |row| {
                stream.write_all(row).map_err(|e| err(&e))
            })?;
            stream.finish().map_err(|e| err(&e))?;
            paint
        }
        Format::Jpeg => {
            if u64::from(width) * u64::from(height) > MAX_JPEG_PIXELS {
                return Err(RenderError::InvalidSize { width, height });
            }
            let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
            let paint = paint_strips(doc, scale, width, height, cancelled, |row| {
                pixels.extend_from_slice(row);
                Ok(())
            })?;
            let quality = options.quality.clamp(1, 100);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode(&pixels, width, height, image::ExtendedColorType::Rgb8)
                .map_err(|e| err(&e))?;
            paint
        }
    };
    Ok((out, ms(paint), ms(started.elapsed().saturating_sub(paint))))
}

/// Paints the page in horizontal bands and hands over each row of pixels.
/// The RGBA buffer never holds more than one band, so the peak memory does
/// not grow with page height. A viewport screenshot fits in a single band; a
/// tall full-page screenshot is split into several.
///
/// Rows are flattened from premultiplied RGBA onto a white background (like
/// a browser's default canvas) and handed over as RGB, so there is no second
/// full-size image buffer at any point. Returns the time spent painting.
fn paint_strips(
    doc: &mut HtmlDocument,
    scale: f32,
    width: u32,
    height: u32,
    cancelled: &dyn Fn() -> bool,
    mut each_row: impl FnMut(&[u8]) -> Result<(), RenderError>,
) -> Result<Duration, RenderError> {
    let mut paint_total = Duration::ZERO;
    let mut row = vec![0u8; width as usize * 3];
    let sticks = sticks_to_screen(doc);
    // One renderer, reused for every strip. For same-sized strips we only
    // pay for `reset()` (cheap: drops recorded commands, keeps buffers);
    // the last strip may be shorter, which triggers one `resize()`.
    let first_strip_h = STRIP_HEIGHT_DEVICE.min(height);
    let mut renderer = VelloCpuImageRenderer::new(width, first_strip_h);
    let mut current_strip_h = first_strip_h;
    let mut rgba: Vec<u8> = Vec::with_capacity(width as usize * first_strip_h as usize * 4);
    let mut y: u32 = 0;
    while y < height {
        if cancelled() {
            return Err(RenderError::Cancelled);
        }
        if paint_total > PAINT_BUDGET {
            return Err(RenderError::TooSlow);
        }
        let strip_h = STRIP_HEIGHT_DEVICE.min(height - y);

        let paint_start = Instant::now();
        if strip_h != current_strip_h {
            renderer.resize(width, strip_h);
            current_strip_h = strip_h;
        } else {
            renderer.reset();
        }
        if sticks {
            renderer.render_to_vec(
                |scene| {
                    let mut strip = Shifted::new(scene, y, strip_h);
                    blitz_paint::paint_scene(&mut strip, doc, scale as f64, width, height, 0, 0);
                },
                &mut rgba,
            );
        } else {
            // Scroll the document so that document row `y` (device px)
            // lands at the top of this strip. paint_scene translates
            // every element by -scroll * scale and skips what is outside
            // of the strip, which is quicker than shifting the picture.
            doc.set_viewport_scroll(Point {
                x: 0.0,
                y: y as f64 / scale as f64,
            });
            renderer.render_to_vec(
                |scene| blitz_paint::paint_scene(scene, doc, scale as f64, width, strip_h, 0, 0),
                &mut rgba,
            );
        }
        paint_total += paint_start.elapsed();

        for source in rgba.chunks_exact(width as usize * 4) {
            for (dst, px) in row.chunks_exact_mut(3).zip(source.chunks_exact(4)) {
                let inv = 255 - px[3] as u16;
                dst[0] = (px[0] as u16 + inv).min(255) as u8;
                dst[1] = (px[1] as u16 + inv).min(255) as u8;
                dst[2] = (px[2] as u16 + inv).min(255) as u8;
            }
            each_row(&row)?;
        }

        y += strip_h;
    }
    Ok(paint_total)
}

/// Whether anything on the page is placed on the screen instead of the page.
fn sticks_to_screen(doc: &blitz_dom::BaseDocument) -> bool {
    doc.tree().iter().any(|(_, node)| {
        node.primary_styles().is_some_and(|style| {
            style.get_box().position == Position::Fixed
                || style
                    .get_background()
                    .background_attachment
                    .0
                    .contains(&Attachment::Fixed)
        })
    })
}

fn ms(d: std::time::Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

/// How open modal dialogs and popovers look. Scripts mark them with
/// attributes, as the engine has no layer above the page.
const TOP_LAYER: &str = "\
    dialog[data-modal]{position:fixed;overflow:auto;z-index:2147483647;\
    inset-block:0;max-width:calc(100% - 6px - 2em);max-height:calc(100% - 6px - 2em);\
    box-shadow:0 0 0 100vmax rgba(0,0,0,.1)}\
    [popover][data-popover-open]:not(dialog[open]){display:block!important;position:fixed;\
    inset:0;width:fit-content;height:fit-content;margin:auto;border:solid;padding:.25em;\
    overflow:auto;color:CanvasText;background-color:Canvas;z-index:2147483647}";

/// Controls the engine leaves out. A closed `<select>` is as wide as its
/// widest option and has room for one, which is the chosen one or the first.
const CONTROLS: &str = "\
    select{display:inline-flex;flex-direction:column;box-sizing:border-box;\
    border:1px solid #767676;background-color:#fff;color:#000;padding:1px 4px;\
    min-width:3em;height:1.6em;overflow:hidden;white-space:nowrap}\
    select[multiple]{height:5em}\
    select optgroup{display:contents}\
    select option{display:block;flex:none;line-height:1.3;pointer-events:none}\
    select:not([multiple]) option[selected]{order:-1}\
    input[type=file]{display:inline-block;width:250px;height:21px}";

#[cfg(test)]
mod tests;
