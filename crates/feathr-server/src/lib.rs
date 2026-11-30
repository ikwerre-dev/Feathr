//! The Feathr HTTP API.
//!
//! | Method | Path                   | Purpose                               |
//! |--------|------------------------|---------------------------------------|
//! | GET    | `/health`              | Liveness and version                  |
//! | POST   | `/v1/open`             | Open one page and extract data        |
//! | POST   | `/v1/batch`            | Open many pages concurrently          |
//! | POST   | `/v1/plans`            | Store a plan for a page signature     |
//! | GET    | `/v1/plans/{structure}`| Read a stored plan                    |
//! | POST   | `/v1/screenshot`       | Render a page to PNG                  |
//!
//! The server fetches arbitrary URLs on behalf of its callers, so it must
//! not be exposed to untrusted networks. It binds to localhost by default and
//! deliberately sends no CORS headers.

use std::net::SocketAddr;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use feathr::{Browser, Error, Extract, FetchError, PageReport, ScreenshotOptions, Signature};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Largest number of URLs accepted by one `/v1/batch` request.
pub const MAX_BATCH: usize = 1000;

/// Builds the API router around a browser.
pub fn router(browser: Browser) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/open", post(open))
        .route("/v1/batch", post(batch))
        .route("/v1/plans", post(store_plan))
        .route("/v1/plans/{structure}", get(load_plan))
        .route("/v1/screenshot", post(screenshot))
        .with_state(browser)
}

/// Serves the API until the process is stopped.
pub async fn serve(addr: SocketAddr, browser: Browser) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "feathr API listening");
    axum::serve(listener, router(browser)).await
}

/// Request body for `/v1/open`.
#[derive(Debug, Deserialize)]
pub struct OpenRequest {
    /// URL to open.
    pub url: String,
    /// What to extract.
    #[serde(flatten)]
    pub extract: Extract,
}

/// Request body for `/v1/batch`.
#[derive(Debug, Deserialize)]
pub struct BatchRequest {
    /// URLs to open.
    pub urls: Vec<String>,
    /// What to extract from each page.
    #[serde(flatten)]
    pub extract: Extract,
}

/// One entry of a batch response: a report or an error.
#[derive(Debug, Serialize)]
pub struct BatchItem {
    /// The URL this entry is for.
    pub url: String,
    /// The report, on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<PageReport>,
    /// The error, on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiErrorBody>,
}

/// Response body for `/v1/batch`.
#[derive(Debug, Serialize)]
pub struct BatchResponse {
    /// Per-URL results, in request order.
    pub results: Vec<BatchItem>,
    /// Number of successful pages.
    pub ok: usize,
    /// Number of failed pages.
    pub failed: usize,
    /// Wall-clock time for the whole batch.
    pub total_ms: f64,
}

/// Request body for `POST /v1/plans`.
#[derive(Debug, Deserialize)]
pub struct PlanRequest {
    /// Signature of the page the plan applies to.
    pub signature: Signature,
    /// Arbitrary JSON: selectors, steps, notes.
    pub plan: serde_json::Value,
}

/// Machine-readable error payload.
#[derive(Debug, Clone, Serialize)]
pub struct ApiErrorBody {
    /// Stable error code, e.g. `invalid_selector`.
    pub code: &'static str,
    /// Human-readable message.
    pub message: String,
}

struct ApiError {
    status: StatusCode,
    body: ApiErrorBody,
}

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        let status = match &err {
            Error::InvalidUrl { .. }
            | Error::Dom(_)
            | Error::Fetch(FetchError::UnsupportedScheme(_)) => StatusCode::BAD_REQUEST,
            Error::Fetch(FetchError::Timeout) => StatusCode::GATEWAY_TIMEOUT,
            Error::Render(feathr::RenderError::InvalidSize { .. }) => StatusCode::BAD_REQUEST,
            Error::Render(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Fetch(_) => StatusCode::BAD_GATEWAY,
            Error::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            Error::Session(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            body: ApiErrorBody {
                code: err.code(),
                message: err.to_string(),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.body }))).into_response()
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn open(
    State(browser): State<Browser>,
    Json(req): Json<OpenRequest>,
) -> Result<Json<PageReport>, ApiError> {
    Ok(Json(browser.report(&req.url, &req.extract).await?))
}

async fn batch(
    State(browser): State<Browser>,
    Json(req): Json<BatchRequest>,
) -> Result<Json<BatchResponse>, ApiError> {
    if req.urls.len() > MAX_BATCH {
        return Err(ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: ApiErrorBody {
                code: "batch_too_large",
                message: format!("at most {MAX_BATCH} URLs per batch"),
            },
        });
    }
    let started = Instant::now();
    let urls = req.urls.clone();
    let reports = browser.report_many(req.urls, req.extract).await;

    let results: Vec<BatchItem> = urls
        .into_iter()
        .zip(reports)
        .map(|(url, result)| match result {
            Ok(report) => BatchItem {
                url,
                report: Some(report),
                error: None,
            },
            Err(err) => BatchItem {
                url,
                report: None,
                error: Some(ApiError::from(err).body),
            },
        })
        .collect();
    let ok = results.iter().filter(|r| r.report.is_some()).count();
    Ok(Json(BatchResponse {
        failed: results.len() - ok,
        ok,
        results,
        total_ms: (started.elapsed().as_secs_f64() * 1e6).round() / 1e3,
    }))
}

/// Request body for `/v1/screenshot`.
#[derive(Debug, Deserialize)]
pub struct ScreenshotRequest {
    /// URL to render.
    pub url: String,
    /// Size, scale, full page and JavaScript settings.
    #[serde(flatten)]
    pub options: ScreenshotOptions,
}

/// Responds with `image/png`; metadata and timings are in an
/// `x-feathr-screenshot` header as JSON.
async fn screenshot(
    State(browser): State<Browser>,
    Json(req): Json<ScreenshotRequest>,
) -> Result<Response, ApiError> {
    let shot = browser.screenshot(&req.url, &req.options).await?;
    let meta = serde_json::to_string(&shot).unwrap_or_default();
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "image/png")],
        shot.png,
    )
        .into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(&meta) {
        response.headers_mut().insert("x-feathr-screenshot", value);
    }
    Ok(response)
}

async fn store_plan(State(browser): State<Browser>, Json(req): Json<PlanRequest>) -> StatusCode {
    browser.plans().insert(&req.signature, req.plan);
    StatusCode::NO_CONTENT
}

async fn load_plan(
    State(browser): State<Browser>,
    Path(structure): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    browser.plans().get(&structure).map(Json).ok_or(ApiError {
        status: StatusCode::NOT_FOUND,
        body: ApiErrorBody {
            code: "plan_not_found",
            message: "no plan for that structure".into(),
        },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use feathr::BrowserConfig;
    use feathr_testkit::FixtureServer;
    use tower::ServiceExt;

    fn app() -> Router {
        router(Browser::new(BrowserConfig::default()).unwrap())
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(if method == "GET" {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = if bytes.is_empty() {
            json!(null)
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, json)
    }

    #[tokio::test]
    async fn health_reports_version() {
        let (status, body) = call(&app(), "GET", "/health", json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");
    }

    #[tokio::test]
    async fn open_returns_report() {
        let server = FixtureServer::start().await;
        let (status, body) = call(
            &app(),
            "POST",
            "/v1/open",
            json!({ "url": server.url("/article").as_str(), "selectors": ["h1"], "links": true }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["title"], "Fixture Article");
        assert_eq!(body["matches"]["h1"][0]["text"], "Feathr fixture");
        assert_eq!(body["links"].as_array().unwrap().len(), 2);
        assert!(body.get("text").is_none());
    }

    #[tokio::test]
    async fn bad_input_is_a_400_with_code() {
        let (status, body) = call(&app(), "POST", "/v1/open", json!({ "url": "nope" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "invalid_url");
    }

    #[tokio::test]
    async fn batch_mixes_successes_and_failures() {
        let server = FixtureServer::start().await;
        let (status, body) = call(
            &app(),
            "POST",
            "/v1/batch",
            json!({ "urls": [server.url("/listing/2").as_str(), "file:///etc/hosts"], "selectors": ["li.item"] }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], 1);
        assert_eq!(body["failed"], 1);
        assert_eq!(
            body["results"][0]["report"]["matches"]["li.item"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(body["results"][1]["error"]["code"], "unsupported_scheme");
    }

    #[tokio::test]
    async fn batch_size_is_limited() {
        let urls: Vec<_> = (0..=MAX_BATCH)
            .map(|i| format!("http://127.0.0.1/{i}"))
            .collect();
        let (status, body) = call(&app(), "POST", "/v1/batch", json!({ "urls": urls })).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(body["error"]["code"], "batch_too_large");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screenshot_returns_png_with_metadata() {
        let server = FixtureServer::start().await;
        let request = Request::builder()
            .method("POST")
            .uri("/v1/screenshot")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "url": server.url("/article").as_str(), "width": 300, "height": 200 })
                    .to_string(),
            ))
            .unwrap();
        let response = app().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/png");
        let meta: serde_json::Value =
            serde_json::from_str(response.headers()["x-feathr-screenshot"].to_str().unwrap())
                .unwrap();
        assert_eq!(meta["width"], 300);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
    }

    #[tokio::test]
    async fn plans_round_trip_and_are_reported() {
        let server = FixtureServer::start().await;
        let app = app();
        let (_, first) = call(
            &app,
            "POST",
            "/v1/open",
            json!({ "url": server.url("/listing/5").as_str() }),
        )
        .await;
        let signature = first["signature"].clone();

        let (status, _) = call(
            &app,
            "POST",
            "/v1/plans",
            json!({ "signature": signature, "plan": { "items": "li.item" } }),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let uri = format!("/v1/plans/{}", signature["structure"].as_str().unwrap());
        let (status, plan) = call(&app, "GET", &uri, json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(plan["items"], "li.item");

        let (_, again) = call(
            &app,
            "POST",
            "/v1/open",
            json!({ "url": server.url("/listing/5").as_str() }),
        )
        .await;
        assert_eq!(again["plan"]["exact"], true);

        let (status, _) = call(&app, "GET", "/v1/plans/unknown", json!(null)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
