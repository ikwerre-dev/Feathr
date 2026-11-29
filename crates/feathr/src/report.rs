//! Serializable extraction requests and page reports.

use std::collections::BTreeMap;

use feathr_dom::{ElementData, Link};
use feathr_js::JsReport;
use feathr_signature::Signature;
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

/// Everything Feathr learned about one page, ready to serialize.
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
    /// Timing breakdown.
    pub timings: Timings,
}
