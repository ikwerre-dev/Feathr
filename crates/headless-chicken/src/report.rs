//! Serializable extraction requests and page reports.

use std::collections::BTreeMap;

use headless_chicken_dom::{ElementData, Link};
use headless_chicken_js::{JsReport, Wait};
use headless_chicken_signature::Signature;
use serde::{Deserialize, Serialize};

/// What to extract from a page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Extract {
    /// CSS selectors; each one's matches are returned under its own key.
    pub selectors: Vec<String>,
    /// Include every link (absolute URLs).
    pub links: bool,
    /// Include the page's visible text.
    pub text: bool,
    /// Run JavaScript for this page; `None` uses the browser default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js: Option<bool>,
    /// How long to let the page run: `wait_until`, `wait_for`, `wait_ms`.
    #[serde(flatten)]
    pub wait: Wait,
}

/// Where the time went, in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Timings {
    /// Network: request until the last body byte.
    pub fetch_ms: f64,
    /// HTML parsing and signature computation.
    pub parse_ms: f64,
    /// Running the page's JavaScript (0 when none ran).
    pub js_ms: f64,
    /// Running the requested extraction.
    pub extract_ms: f64,
    /// Everything, end to end.
    pub total_ms: f64,
}

/// A plan found in the plan cache for this page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanMatch {
    /// Structure hash the plan was stored under.
    pub structure: String,
    /// Similarity to the stored page (1.0 is exact).
    pub similarity: f32,
    /// Whether the structure matched exactly.
    pub exact: bool,
    /// The stored plan.
    pub plan: serde_json::Value,
}

/// Everything Headless Chicken learned about one page, ready to serialize.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageReport {
    /// URL that was requested.
    pub url: String,
    /// URL after redirects.
    pub final_url: String,
    /// HTTP status.
    pub status: u16,
    /// Document title.
    pub title: Option<String>,
    /// Page signature.
    pub signature: Signature,
    /// Number of elements in the DOM.
    pub element_count: usize,
    /// Response size in bytes.
    pub bytes: usize,
    /// Matches per requested selector.
    pub matches: BTreeMap<String, Vec<ElementData>>,
    /// Links, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<Link>>,
    /// Visible text, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A known plan for this kind of page, if the plan cache had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanMatch>,
    /// What the page's JavaScript did, when it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js: Option<JsReport>,
    /// True when parsing and JavaScript were skipped because the same HTML
    /// was processed before (the page cache).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
    /// True when the document itself came from the HTTP cache.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub http_cached: bool,
    /// Timing breakdown.
    pub timings: Timings,
}

/// What to capture in a screenshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenshotOptions {
    /// Size, scale and full-page settings.
    #[serde(flatten)]
    pub render: headless_chicken_render::RenderOptions,
    /// Run JavaScript before rendering; `None` uses the browser default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js: Option<bool>,
    /// How long to let the page run before rendering.
    #[serde(flatten)]
    pub wait: Wait,
}

/// Where a screenshot's time went, in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotTimings {
    /// Network for the document.
    pub fetch_ms: f64,
    /// HTML parsing and signature.
    pub parse_ms: f64,
    /// Page JavaScript.
    pub js_ms: f64,
    /// Loading stylesheets, fonts and images.
    pub resources_ms: f64,
    /// Style and layout.
    pub layout_ms: f64,
    /// Rasterization.
    pub paint_ms: f64,
    /// PNG encoding.
    pub encode_ms: f64,
    /// Everything, end to end.
    pub total_ms: f64,
}

/// A rendered page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenshotResult {
    /// URL that was requested.
    pub url: String,
    /// URL after redirects.
    pub final_url: String,
    /// HTTP status.
    pub status: u16,
    /// Document title (after JavaScript).
    pub title: Option<String>,
    /// Image width in device pixels.
    pub width: u32,
    /// Image height in device pixels.
    pub height: u32,
    /// Subresources loaded for rendering.
    pub resources_loaded: usize,
    /// Subresources that failed or were skipped.
    pub resources_failed: usize,
    /// PNG size in bytes.
    pub bytes: usize,
    /// Timing breakdown.
    pub timings: ScreenshotTimings,
    /// The PNG image.
    #[serde(skip)]
    pub png: Vec<u8>,
    /// True when the PNG came from the screenshot cache instead of being
    /// freshly rendered. Fetch, parse and JavaScript still ran; layout,
    /// paint and encode did not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
}
