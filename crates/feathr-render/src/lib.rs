//! Layout, paint and screenshots for Feathr.
//!
//! [`screenshot`] turns an HTML document into a PNG using the Blitz engine:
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

mod fonts;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{DocumentConfig, Point};
use blitz_html::HtmlDocument;
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use serde::{Deserialize, Serialize};
use url::Url;

/// Fetches page subresources (stylesheets, fonts, images) in batches.
pub trait ResourceFetcher {
    /// Fetches every URL; results are returned in the same order.
    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>>;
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderOptions {
    /// Viewport width in CSS pixels.
    pub width: u32,
    /// Viewport height in CSS pixels.
    pub height: u32,
    /// Capture the whole scrollable page instead of just the viewport.
    pub full_page: bool,
    /// Device pixel ratio (2.0 for "retina" screenshots).
    pub scale: f32,
    /// Hard cap on the output height in device pixels.
    pub max_height: u32,
    /// Maximum subresources (stylesheets, fonts, images) loaded.
    pub max_resources: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            full_page: false,
            scale: 1.0,
            max_height: 16_384,
            max_resources: 128,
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
    /// PNG encoding failed.
    #[error("encoding PNG failed: {0}")]
    Encode(String),
}

/// A rendered screenshot.
#[derive(Debug, Clone)]
pub struct Screenshot {
    /// PNG bytes.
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
    /// PNG encoding time in milliseconds.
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

/// Height of each horizontal strip in device pixels. Chosen so that a
/// 1280×512 RGBA buffer is about 2.5 MB — one strip at a time holds
/// well under the budget even for very wide pages.
const STRIP_HEIGHT_DEVICE: u32 = 512;

/// Renders `html` to a PNG.
pub fn screenshot(
    html: &str,
    base_url: Option<&Url>,
    fetcher: &dyn ResourceFetcher,
    options: &RenderOptions,
) -> Result<Screenshot, RenderError> {
    let scale = options.scale.clamp(0.25, 4.0);
    let device = |css: u32| (css as f32 * scale).round() as u32;
    let (vw, vh) = (device(options.width), device(options.height));
    if vw == 0 || vh == 0 || vw > 16_384 || vh > options.max_height {
        return Err(RenderError::InvalidSize {
            width: vw,
            height: vh,
        });
    }

    let started = Instant::now();
    let provider = Arc::new(QueueProvider::default());
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            base_url: base_url.map(Url::to_string),
            viewport: Some(Viewport::new(vw, vh, scale, ColorScheme::Light)),
            net_provider: Some(Arc::clone(&provider) as Arc<dyn NetProvider>),
            font_ctx: Some(fonts::context(html)),
            ..Default::default()
        },
    );

    // Load subresources in rounds: stylesheets can import more stylesheets
    // and fonts, so keep going until nothing new is requested.
    let resources_started = Instant::now();
    let (mut loaded, mut failed) = (0usize, 0usize);
    for _ in 0..MAX_RESOURCE_ROUNDS {
        doc.handle_messages();
        let batch = provider.take();
        if batch.is_empty() {
            break;
        }
        let budget = options.max_resources.saturating_sub(loaded + failed);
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
            match result {
                Ok(body) => {
                    loaded += 1;
                    handler.bytes(request.url.to_string(), bytes::Bytes::from(body));
                }
                Err(err) => {
                    failed += 1;
                    handler.error(request.url.to_string(), err);
                }
            }
        }
    }
    doc.handle_messages();
    // Anything still queued past the round limit will never arrive.
    for (request, handler) in provider.take() {
        failed += 1;
        handler.error(request.url.to_string(), "too many nested resources".into());
    }
    doc.handle_messages();
    let resources_ms = ms(resources_started.elapsed());

    let layout_started = Instant::now();
    doc.resolve(0.0);
    let (width, height) = if options.full_page {
        let root = doc.root_element();
        let css_height = root
            .final_layout()
            .size
            .height
            .max(root.scroll_height())
            .max(options.height as f32);
        (
            vw,
            ((css_height * scale).ceil() as u32).clamp(1, options.max_height),
        )
    } else {
        (vw, vh)
    };
    let layout_ms = ms(layout_started.elapsed());

    let (png, paint_ms, encode_ms) = paint_and_encode_strips(&mut doc, scale, width, height)?;
    let _ = started;

    Ok(Screenshot {
        png,
        width,
        height,
        resources_loaded: loaded,
        resources_failed: failed,
        layout_ms,
        resources_ms,
        paint_ms,
        encode_ms,
    })
}

/// Paints the page in horizontal bands and streams each band straight into
/// the PNG writer. The RGBA buffer never holds more than one band, so the
/// peak memory does not grow with page height. A viewport screenshot fits
/// in a single band; a tall full-page screenshot is split into several.
///
/// Rows are flattened from premultiplied RGBA onto a white background (like
/// a browser's default canvas) and written as RGB, so there is no second
/// full-size image buffer at any point.
fn paint_and_encode_strips(
    doc: &mut blitz_html::HtmlDocument,
    scale: f32,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, f64, f64), RenderError> {
    use std::io::Write;
    let err = |e: &dyn std::fmt::Display| RenderError::Encode(e.to_string());

    let mut paint_total = std::time::Duration::ZERO;
    let mut encode_total = std::time::Duration::ZERO;

    // Start with one strip's worth of capacity; a PNG of a well-compressing
    // page is usually smaller than that, and the Vec grows for the rest.
    // Allocating the full raw size up front would wipe out the memory win.
    let mut out = Vec::with_capacity(width as usize * STRIP_HEIGHT_DEVICE as usize);

    {
        let encode_start = Instant::now();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fastest);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder.write_header().map_err(|e| err(&e))?;
        let mut stream = writer.stream_writer().map_err(|e| err(&e))?;
        encode_total += encode_start.elapsed();

        let mut row = vec![0u8; width as usize * 3];
        // One renderer, reused for every strip. For same-sized strips we only
        // pay for `reset()` (cheap: drops recorded commands, keeps buffers);
        // the last strip may be shorter, which triggers one `resize()`.
        let first_strip_h = STRIP_HEIGHT_DEVICE.min(height);
        let mut renderer = VelloCpuImageRenderer::new(width, first_strip_h);
        let mut current_strip_h = first_strip_h;
        let mut rgba: Vec<u8> = Vec::with_capacity(width as usize * first_strip_h as usize * 4);
        let mut y: u32 = 0;
        while y < height {
            let strip_h = STRIP_HEIGHT_DEVICE.min(height - y);

            let paint_start = Instant::now();
            if strip_h != current_strip_h {
                renderer.resize(width, strip_h);
                current_strip_h = strip_h;
            } else {
                renderer.reset();
            }
            // Scroll the document so that document row `y` (device px) lands
            // at the top of this strip. paint_scene reads viewport_scroll
            // live and translates every element by -scroll * scale, so we
            // never need a negative initial_y (which the u32 API disallows).
            doc.set_viewport_scroll(Point {
                x: 0.0,
                y: y as f64 / scale as f64,
            });
            renderer.render_to_vec(
                |scene| blitz_paint::paint_scene(scene, doc, scale as f64, width, strip_h, 0, 0),
                &mut rgba,
            );
            paint_total += paint_start.elapsed();

            let enc_start = Instant::now();
            for source in rgba.chunks_exact(width as usize * 4) {
                for (dst, px) in row.chunks_exact_mut(3).zip(source.chunks_exact(4)) {
                    let inv = 255 - px[3] as u16;
                    dst[0] = (px[0] as u16 + inv).min(255) as u8;
                    dst[1] = (px[1] as u16 + inv).min(255) as u8;
                    dst[2] = (px[2] as u16 + inv).min(255) as u8;
                }
                stream.write_all(&row).map_err(|e| err(&e))?;
            }
            encode_total += enc_start.elapsed();

            y += strip_h;
        }

        let enc_start = Instant::now();
        stream.finish().map_err(|e| err(&e))?;
        encode_total += enc_start.elapsed();
    }

    Ok((out, ms(paint_total), ms(encode_total)))
}

fn ms(d: std::time::Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

#[cfg(test)]
mod tests;
