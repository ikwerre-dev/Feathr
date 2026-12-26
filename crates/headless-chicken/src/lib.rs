//! # Headless Chicken
//!
//! A feather-light headless browser engine. One process, many pages:
//! every page is an async task, not an OS process, so opening a page costs
//! kilobytes and microseconds instead of megabytes and hundreds of
//! milliseconds.
//!
//! ```no_run
//! # async fn demo() -> Result<(), headless_chicken::Error> {
//! use headless_chicken::{Browser, BrowserConfig, Extract};
//!
//! let browser = Browser::new(BrowserConfig::default())?;
//! let page = browser.open("https://example.com").await?;
//! println!("{:?} {}", page.document().title(), page.signature().structure);
//!
//! let extract = Extract { selectors: vec!["h1".into()], ..Default::default() };
//! let reports = browser.report_many(vec!["https://example.com".into()], extract).await;
//! # Ok(()) }
//! ```

mod browser;
mod loader;
mod page_cache;
mod report;
mod screenshot_cache;
mod session;
mod stop;
mod stream;
mod tab;
mod traffic;

pub use browser::{Browser, BrowserConfig, Page, Stage};
pub use headless_chicken_render::{Format, Paper, PdfOptions, RenderError, RenderOptions};
pub use report::{
    Extract, PageReport, PdfRequest, PdfResult, PlanMatch, ScreenshotOptions, ScreenshotResult,
    ScreenshotTimings, Timings,
};
pub use session::{
    MAX_HOPS, MAX_SNAPSHOT_ELEMENTS, MAX_STEPS, RunReport, Session, ShotInfo, SnapshotElement,
    Step, StepError, StepResult,
};
pub use stream::{Frame, PageStream, StreamOptions};
pub use tab::{Area, Tab, TabControl, TabOptions};
pub use traffic::{Decision, FileKind, FileRequest, Later, Traffic};

pub use headless_chicken_dom::{
    Document, DomError, ElementData, Link, Metadata, NodeId, Table, Visit,
};
pub use headless_chicken_js::{
    ConsoleLine, Inspector, JsConfig, JsReport, Navigation, ScriptCache, Viewport, Wait, WaitUntil,
};
pub use headless_chicken_net::{
    Cookie, CookieJar, FetchConfig, FetchError, RawResponse, SameSite, Visit as PageVisit,
};
pub use headless_chicken_signature::{CacheHit, PlanCache, Signature};

/// Errors returned by the browser.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The URL could not be parsed.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// The URL as given.
        url: String,
        /// Parser message.
        reason: String,
    },
    /// Fetching the page failed.
    #[error(transparent)]
    Fetch(#[from] FetchError),
    /// A DOM query failed (for example, an invalid selector).
    #[error(transparent)]
    Dom(#[from] DomError),
    /// Rendering a screenshot failed.
    #[error(transparent)]
    Render(#[from] RenderError),
    /// A session could not be started.
    #[error("session failed: {0}")]
    Session(String),
    /// The request breaks a limit or makes no sense.
    #[error("{0}")]
    InvalidRequest(String),
}

impl Error {
    /// A stable, machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidUrl { .. } => "invalid_url",
            Self::Dom(DomError::InvalidSelector { .. }) => "invalid_selector",
            Self::Dom(DomError::TooLarge(_)) => "too_large",
            Self::Fetch(FetchError::UnsupportedScheme(_)) => "unsupported_scheme",
            Self::Fetch(FetchError::PrivateAddress) => "private_address",
            Self::Fetch(FetchError::BlockedPort(_)) => "blocked_port",
            Self::Fetch(FetchError::Tracker) => "tracker",
            Self::Fetch(FetchError::Timeout) => "timeout",
            Self::Fetch(FetchError::TooLarge { .. } | FetchError::OverBudget { .. }) => "too_large",
            Self::Fetch(FetchError::NotADocument(_)) => "not_a_document",
            Self::Fetch(FetchError::Http(_)) => "fetch_failed",
            Self::Fetch(FetchError::Tls(_)) => "tls_setup_failed",
            Self::Fetch(FetchError::Proxy(_)) => "invalid_proxy",
            Self::Render(RenderError::InvalidSize { .. }) => "invalid_size",
            Self::Render(RenderError::TooSlow) => "too_slow",
            Self::Render(RenderError::Encode(_) | RenderError::Crashed) => "render_failed",
            Self::Render(RenderError::Cancelled) => "cancelled",
            Self::Session(_) => "session_failed",
            Self::InvalidRequest(_) => "invalid_request",
        }
    }
}
