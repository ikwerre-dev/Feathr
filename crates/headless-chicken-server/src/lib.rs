//! The Headless Chicken HTTP API.
//!
//! | Method | Path                   | Purpose                               |
//! |--------|------------------------|---------------------------------------|
//! | GET    | `/health`              | Liveness and version                  |
//! | POST   | `/v1/open`             | Open one page and extract data        |
//! | POST   | `/v1/batch`            | Open many pages concurrently          |
//! | POST   | `/v1/plans`            | Store a plan for a page signature     |
//! | GET    | `/v1/plans/{structure}`| Read a stored plan                    |
//! | POST   | `/v1/screenshot`       | Render a page to PNG                  |
//! | POST   | `/v1/stream`           | Watch a page live, a PNG every tick   |
//! | POST   | `/v1/run`              | Open a page and run steps on it       |
//! | POST   | `/v1/sessions`         | Start a live session (optionally open a URL) |
//! | POST   | `/v1/sessions/{id}/steps` | Run one step in a session          |
//! | DELETE | `/v1/sessions/{id}`    | End a session                         |
//!
//! Steps are JSON objects tagged by `action` (`goto`, `click`, `type`,
//! `fill`, `select`, `check`, `press`, `submit`, `wait`, `eval`, `extract`,
//! `snapshot`, `screenshot`, `back`, …). Screenshots taken by steps come
//! back base64-encoded in `png_base64`.
//!
//! The server fetches arbitrary URLs on behalf of its callers, so it must
//! not be exposed to untrusted networks. It binds to localhost by default and
//! deliberately sends no CORS headers.

mod guard;
mod limit;
mod plans;
mod progress;
mod slow;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{FromRef, Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use base64::Engine;
use headless_chicken::{
    Browser, Error, Extract, FetchError, PageReport, PdfRequest, ScreenshotOptions, Session,
    Signature, Step, StepResult, StreamOptions, Wait,
};
use http_body_util::channel::Channel;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;
use tower_http::services::ServeDir;

pub use limit::ServerOptions;
use limit::{ClientAddr, Limiter};
use plans::{ClientPlans, MAX_PLAN_BYTES};

/// Largest number of URLs accepted by one `/v1/batch` request.
pub const MAX_BATCH: usize = 1000;

/// Most live sessions at once.
pub const MAX_SESSIONS: usize = 16;
/// Most live sessions one client may have on a server with a rate limit.
pub const SESSIONS_PER_CLIENT: usize = 3;
/// Most live views at once.
pub const MAX_STREAMS: usize = 8;
/// Sessions unused for this long are ended.
pub const SESSION_IDLE: Duration = Duration::from_secs(600);

#[derive(Clone)]
struct AppState {
    browser: Browser,
    sessions: Arc<Sessions>,
    streams: Arc<Semaphore>,
    /// Places for `/v1/run`, which works like a short session.
    runs: Arc<Semaphore>,
    plans: Arc<ClientPlans>,
    limiter: Arc<Limiter>,
}

impl FromRef<AppState> for Browser {
    fn from_ref(state: &AppState) -> Self {
        state.browser.clone()
    }
}

/// Live sessions by id. Idle ones are dropped whenever the map is used,
/// which ends their threads.
#[derive(Default)]
struct Sessions(Mutex<HashMap<String, OpenSession>>);

struct OpenSession {
    session: Session,
    used: Instant,
    owner: ClientAddr,
}

impl Sessions {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, OpenSession>> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.retain(|_, s| s.used.elapsed() < SESSION_IDLE);
        map
    }

    /// Adds a session, of which each client may have `most`.
    fn insert(&self, session: Session, owner: ClientAddr, most: usize) -> Result<String, ApiError> {
        let id = session_id()?;
        let mut map = self.map();
        if map.values().filter(|s| s.owner == owner).count() >= most {
            return Err(ApiError {
                retry_after: None,
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorBody {
                    code: "too_many_sessions",
                    message: format!("at most {most} sessions each; end one first"),
                },
            });
        }
        if map.len() >= MAX_SESSIONS {
            return Err(ApiError {
                retry_after: None,
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiErrorBody {
                    code: "too_many_sessions",
                    message: format!("at most {MAX_SESSIONS} sessions; end one first"),
                },
            });
        }
        let open = OpenSession {
            session,
            used: Instant::now(),
            owner,
        };
        map.insert(id.clone(), open);
        Ok(id)
    }

    fn get(&self, id: &str) -> Result<Session, ApiError> {
        let mut map = self.map();
        let open = map.get_mut(id).ok_or_else(session_not_found)?;
        open.used = Instant::now();
        Ok(open.session.clone())
    }

    fn remove(&self, id: &str) -> bool {
        self.map().remove(id).is_some()
    }
}

/// 128 random bits from the operating system. Whoever knows the id controls
/// the session.
fn session_id() -> Result<String, ApiError> {
    let mut bits = [0u8; 16];
    getrandom::fill(&mut bits).map_err(|e| Error::Session(e.to_string()))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bits)))
}

fn session_not_found() -> ApiError {
    ApiError {
        retry_after: None,
        status: StatusCode::NOT_FOUND,
        body: ApiErrorBody {
            code: "session_not_found",
            message: "no such session (it may have expired)".into(),
        },
    }
}

/// Builds the API router around a browser, without a rate limit.
pub fn router(browser: Browser) -> Router {
    router_with(browser, ServerOptions::default())
}

/// Builds the API router with server settings. Rate limits tell clients
/// apart by address, so serve it with connection info, as [`serve`] does.
pub fn router_with(browser: Browser, options: ServerOptions) -> Router {
    let web_dir = options.web_dir.clone();
    let token: Option<Arc<str>> = options.token.as_deref().map(Arc::from);
    let limiter = Arc::new(Limiter::new(options));
    let state = AppState {
        browser,
        sessions: Arc::default(),
        streams: Arc::new(Semaphore::new(MAX_STREAMS)),
        runs: Arc::new(Semaphore::new(MAX_SESSIONS)),
        plans: Arc::default(),
        limiter: Arc::clone(&limiter),
    };
    let api = Router::new()
        .route("/v1/open", post(open))
        .route("/v1/batch", post(batch))
        .route("/v1/plans", post(store_plan))
        .route("/v1/plans/{structure}", get(load_plan))
        .route("/v1/screenshot", post(screenshot))
        .route("/v1/pdf", post(pdf))
        .route("/v1/stream", post(stream))
        .route("/v1/run", post(run))
        .route("/v1/sessions", post(start_session))
        .route("/v1/sessions/{id}/steps", post(session_step))
        .route("/v1/sessions/{id}", delete(end_session))
        .layer(from_fn(slow::whole_body))
        .layer(axum::middleware::from_fn_with_state(limiter, limit::count))
        .layer(axum::middleware::from_fn_with_state(token, guard::token))
        .layer(from_fn(guard::same_site))
        .route("/health", get(health))
        .with_state(state);
    let app = match web_dir {
        Some(dir) => api
            .clone()
            .nest("/api", api)
            .fallback_service(ServeDir::new(dir)),
        None => api,
    };
    app.layer(from_fn(guard::headers))
}

/// Serves the API until the process is stopped.
///
/// On a loopback address it only answers requests for `localhost` or the
/// address itself, unless the options say that a proxy is in front.
pub async fn serve(
    addr: SocketAddr,
    browser: Browser,
    options: ServerOptions,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "headless-chicken API listening");
    let proxied = options.trust_proxy || options.client_ip_header.is_some();
    let caches = browser.clone();
    let mut app = router_with(browser, options);
    if listener.local_addr()?.ip().is_loopback() && !proxied {
        app = app.layer(from_fn(guard::local_host));
    }
    let app = app.layer(from_fn(slow::peer));
    let server = axum::serve(
        slow::Listener(listener),
        app.into_make_service_with_connect_info::<slow::Peer>(),
    );
    tokio::select! {
        result = async { server.await } => result,
        () = tidy(&caches) => Ok(()),
    }
}

/// How long cached pages are kept after their last use.
const CACHE_AGE: Duration = Duration::from_secs(10 * 60);

/// Empties the caches of a quiet server bit by bit. Never ends.
async fn tidy(browser: &Browser) {
    let mut minute = tokio::time::interval(Duration::from_secs(60));
    loop {
        minute.tick().await;
        browser.forget_unused(CACHE_AGE);
    }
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
    /// Seconds until the request may succeed, for `Retry-After`.
    retry_after: Option<u64>,
    status: StatusCode,
    body: ApiErrorBody,
}

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        let status = match &err {
            Error::InvalidUrl { .. }
            | Error::Dom(_)
            | Error::Fetch(FetchError::UnsupportedScheme(_) | FetchError::BlockedPort(_)) => {
                StatusCode::BAD_REQUEST
            }
            Error::Fetch(FetchError::PrivateAddress) => StatusCode::FORBIDDEN,
            Error::Fetch(FetchError::Timeout) => StatusCode::GATEWAY_TIMEOUT,
            Error::Render(headless_chicken::RenderError::InvalidSize { .. }) => {
                StatusCode::BAD_REQUEST
            }
            Error::Render(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Fetch(_) => StatusCode::BAD_GATEWAY,
            Error::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            Error::Session(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            retry_after: None,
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
        let mut response = (self.status, Json(json!({ "error": self.body }))).into_response();
        if let Some(seconds) = self.retry_after {
            response.headers_mut().insert(RETRY_AFTER, seconds.into());
        }
        response
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

impl AppState {
    /// On a public server, a report only carries plans of the same client.
    fn own_plan(&self, client: ClientAddr, mut report: PageReport) -> PageReport {
        if self.limiter.is_public() {
            report.plan = self.plans.find(client, &report.signature);
        }
        report
    }
}

async fn open(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    headers: HeaderMap,
    Json(req): Json<OpenRequest>,
) -> Result<Response, ApiError> {
    let browser = state.browser.clone();
    let work = async move |browser: Browser| {
        let report = browser.report(&req.url, &req.extract).await?;
        Ok(state.own_plan(client, report))
    };
    if progress::wanted(&headers) {
        return Ok(progress::respond(&browser, work));
    }
    Ok(Json(work(browser).await?).into_response())
}

async fn batch(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    Json(req): Json<BatchRequest>,
) -> Result<Json<BatchResponse>, ApiError> {
    if req.urls.len() > MAX_BATCH {
        return Err(ApiError {
            retry_after: None,
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: ApiErrorBody {
                code: "batch_too_large",
                message: format!("at most {MAX_BATCH} URLs per batch"),
            },
        });
    }
    // The request itself already counted as one.
    let extra = req.urls.len().saturating_sub(1);
    state.limiter.charge(client, 1, extra)?;
    let started = Instant::now();
    let urls = req.urls.clone();
    let reports = state.browser.report_many(req.urls, req.extract).await;

    let results: Vec<BatchItem> = urls
        .into_iter()
        .zip(reports)
        .map(|(url, result)| match result {
            Ok(report) => BatchItem {
                url,
                report: Some(state.own_plan(client, report)),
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

/// Responds with the picture; metadata and timings are in an
/// `x-headless-chicken-screenshot` header as JSON.
async fn screenshot(
    State(browser): State<Browser>,
    headers: HeaderMap,
    Json(req): Json<ScreenshotRequest>,
) -> Result<Response, ApiError> {
    if progress::wanted(&headers) {
        return Ok(progress::respond(&browser, async move |browser| {
            let shot = browser.screenshot(&req.url, &req.options).await?;
            let png = base64::engine::general_purpose::STANDARD.encode(&shot.png);
            Ok(json!({ "screenshot": shot, "png_base64": png }))
        }));
    }
    let shot = browser.screenshot(&req.url, &req.options).await?;
    let about = serde_json::to_string(&shot).unwrap_or_default();
    let kind = req.options.render.format.media_type();
    Ok(file(
        kind,
        shot.png,
        "x-headless-chicken-screenshot",
        &about,
    ))
}

/// A response with a file in it, and what there is to say about it in a
/// header.
fn file(kind: &'static str, body: Vec<u8>, header: &'static str, about: &str) -> Response {
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, kind)],
        body,
    )
        .into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(about) {
        response.headers_mut().insert(header, value);
    }
    response
}

/// Request body for `/v1/pdf`.
#[derive(Debug, Deserialize)]
pub struct PdfBody {
    /// URL to save.
    pub url: String,
    /// Paper, margins, layout width and JavaScript settings.
    #[serde(flatten)]
    pub options: PdfRequest,
}

/// Responds with `application/pdf`; metadata is in an `x-headless-chicken-pdf`
/// header as JSON.
async fn pdf(
    State(browser): State<Browser>,
    Json(req): Json<PdfBody>,
) -> Result<Response, ApiError> {
    let made = browser.pdf(&req.url, &req.options).await?;
    let about = serde_json::to_string(&made).unwrap_or_default();
    Ok(file(
        "application/pdf",
        made.pdf,
        "x-headless-chicken-pdf",
        &about,
    ))
}

/// Request body for `/v1/stream`.
#[derive(Debug, Deserialize)]
pub struct StreamRequest {
    /// URL to watch.
    pub url: String,
    /// Interval, duration, size and scale.
    #[serde(flatten)]
    pub options: StreamOptions,
}

/// Responds with `multipart/x-mixed-replace`: one PNG per tick, described
/// by an `x-headless-chicken-frame` part header. Ends after `duration_ms`,
/// or when the client goes away.
///
/// A `POST` like the rest of the API, although browsers could show a `GET`
/// in an `<img>`: then so could any website, making this server open pages.
async fn stream(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    Json(req): Json<StreamRequest>,
) -> Result<Response, ApiError> {
    let permit = Arc::clone(&state.streams)
        .try_acquire_owned()
        .map_err(|_| ApiError {
            retry_after: None,
            status: StatusCode::TOO_MANY_REQUESTS,
            body: ApiErrorBody {
                code: "too_many_streams",
                message: format!("at most {MAX_STREAMS} streams; end one first"),
            },
        })?;
    let slot = state.limiter.start_stream(client)?;
    let mut frames = state.browser.stream(&req.url, &req.options).await?;
    let (mut sender, body) = Channel::<Bytes, std::convert::Infallible>::new(1);
    let live_left = slot.watch(Duration::ZERO);
    tokio::spawn(async move {
        let _permit = permit;
        let mut last: Option<Instant> = None;
        while let Some(Ok(frame)) = frames.next().await {
            // Time counts from the first picture, not while the page opens.
            let now = Instant::now();
            let watched = last.replace(now).map_or(Duration::ZERO, |t| now - t);
            let used_up = slot.watch(watched) == Some(Duration::ZERO);
            let info = serde_json::to_string(&frame).unwrap_or_default();
            // Header values are ASCII; titles may not be.
            let info: String = info
                .chars()
                .map(|c| if c.is_ascii() { c } else { '?' })
                .collect();
            let mut part = format!(
                "--frame\r\ncontent-type: image/png\r\ncontent-length: {}\r\nx-headless-chicken-frame: {info}\r\n\r\n",
                frame.png.len()
            )
            .into_bytes();
            part.extend_from_slice(&frame.png);
            part.extend_from_slice(b"\r\n");
            if sender.send_data(part.into()).await.is_err() {
                return; // The client went away.
            }
            if used_up {
                break;
            }
        }
        // Nothing to do if the client left before the end.
        let _ = sender.send_data(Bytes::from_static(b"--frame--\r\n")).await;
    });
    let headers = [
        (CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame"),
        (CACHE_CONTROL, "no-store"),
    ];
    let mut response = (headers, axum::body::Body::new(body)).into_response();
    if let Some(left) = live_left {
        let left = left.as_secs().into();
        response.headers_mut().insert("x-live-remaining", left);
    }
    Ok(response)
}

/// Request body for `/v1/run`.
#[derive(Debug, Deserialize)]
pub struct RunRequest {
    /// URL to open first.
    pub url: String,
    /// Steps to run after it loads.
    #[serde(default)]
    pub steps: Vec<Step>,
    /// How long to let the first page run.
    #[serde(flatten)]
    pub wait: Wait,
}

/// A step result as JSON, with any screenshot inlined as base64.
fn step_json(mut result: StepResult) -> serde_json::Value {
    let png = result.png.take();
    let mut json = serde_json::to_value(&result).unwrap_or_default();
    if let Some(png) = png {
        json["png_base64"] = base64::engine::general_purpose::STANDARD.encode(png).into();
    }
    json
}

async fn run(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    Json(req): Json<RunRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.limiter.charge(client, 1, req.steps.len() / 10)?;
    // Closed only if the semaphore is dropped, which `state` prevents.
    let _place = state.runs.acquire().await.ok();
    let report = state.browser.run(&req.url, &req.wait, req.steps).await?;
    Ok(Json(json!({
        "ok": report.ok,
        "url": report.url,
        "title": report.title,
        "steps": report.steps.into_iter().map(step_json).collect::<Vec<_>>(),
        "total_ms": report.total_ms,
    })))
}

/// Request body for `POST /v1/sessions`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SessionRequest {
    /// URL to open right away.
    pub url: Option<String>,
    /// How long to let it run.
    #[serde(flatten)]
    pub wait: Wait,
}

async fn start_session(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    body: Option<Json<SessionRequest>>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let session = state.browser.session()?;
    let most = if state.limiter.is_public() {
        SESSIONS_PER_CLIENT
    } else {
        MAX_SESSIONS
    };
    let id = state.sessions.insert(session.clone(), client, most)?;
    let opened = match req.url {
        Some(url) => Some(step_json(
            session
                .step(Step::Goto {
                    url,
                    wait: req.wait,
                })
                .await,
        )),
        None => None,
    };
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "step": opened })),
    ))
}

async fn session_step(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(step): Json<Step>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let session = state.sessions.get(&id)?;
    Ok(Json(step_json(session.step(step).await)))
}

async fn end_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if state.sessions.remove(&id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(session_not_found())
    }
}

async fn store_plan(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    Json(req): Json<PlanRequest>,
) -> Result<StatusCode, ApiError> {
    let Signature {
        structure,
        content,
        simhash,
    } = &req.signature;
    // Real signatures are hashes of a few dozen characters.
    let hashes = [structure, content, simhash].iter().all(|s| s.len() <= 128);
    if !hashes || req.plan.to_string().len() > MAX_PLAN_BYTES {
        return Err(ApiError {
            retry_after: None,
            status: StatusCode::PAYLOAD_TOO_LARGE,
            body: ApiErrorBody {
                code: "plan_too_large",
                message: format!("plans are limited to {MAX_PLAN_BYTES} bytes of JSON"),
            },
        });
    }
    if state.limiter.is_public() {
        state.plans.insert(client, req.signature, req.plan);
    } else {
        state.browser.plans().insert(&req.signature, req.plan);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn load_plan(
    State(state): State<AppState>,
    Extension(client): Extension<ClientAddr>,
    Path(structure): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let plan = if state.limiter.is_public() {
        state.plans.get(client, &structure)
    } else {
        state.browser.plans().get(&structure)
    };
    plan.map(Json).ok_or(ApiError {
        retry_after: None,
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
    use headless_chicken::BrowserConfig;
    use headless_chicken_testkit::FixtureServer;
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

    #[tokio::test(flavor = "multi_thread")]
    async fn run_logs_in_and_returns_screenshots() {
        let server = FixtureServer::start().await;
        let (status, body) = call(
            &app(),
            "POST",
            "/v1/run",
            json!({
                "url": server.url("/login").as_str(),
                "steps": [
                    { "action": "fill", "selector": "[name=user]", "text": "ada" },
                    { "action": "fill", "selector": "[name=pass]", "text": "secret" },
                    { "action": "click", "selector": "text=Sign in" },
                    { "action": "screenshot", "width": 320, "height": 200 },
                ],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true, "{body:#}");
        assert_eq!(body["title"], "Account");
        let shot = &body["steps"][4];
        assert_eq!(shot["screenshot"]["width"], 320);
        assert!(
            shot["png_base64"]
                .as_str()
                .unwrap()
                .starts_with("iVBORw0KGgo")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sessions_keep_a_page_alive_between_steps() {
        let server = FixtureServer::start().await;
        let app = app();
        let (status, body) = call(
            &app,
            "POST",
            "/v1/sessions",
            json!({ "url": server.url("/app").as_str(), "wait_for": "#add" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["step"]["title"], "App ready");
        let id = body["id"].as_str().unwrap().to_owned();
        let steps = format!("/v1/sessions/{id}/steps");

        let (_, typed) = call(
            &app,
            "POST",
            &steps,
            json!({ "action": "type", "selector": "#new", "text": "Ship it\n" }),
        )
        .await;
        assert_eq!(typed["ok"], true, "{typed:#}");
        let (_, todos) = call(
            &app,
            "POST",
            &steps,
            json!({ "action": "extract", "selectors": ["li.todo"] }),
        )
        .await;
        assert_eq!(todos["matches"]["li.todo"][1]["text"], "Ship it");

        let (_, failed) = call(
            &app,
            "POST",
            &steps,
            json!({ "action": "click", "selector": "#nope" }),
        )
        .await;
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["error"]["code"], "element_not_found");

        let (status, _) = call(&app, "DELETE", &format!("/v1/sessions/{id}"), json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, body) = call(&app, "POST", &steps, json!({ "action": "scroll" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "session_not_found");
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
        assert_eq!(body["matches"]["h1"][0]["text"], "Headless Chicken fixture");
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
        let meta: serde_json::Value = serde_json::from_str(
            response.headers()["x-headless-chicken-screenshot"]
                .to_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(meta["width"], 300);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stream_sends_png_parts_and_ends() {
        let server = FixtureServer::start().await;
        let request = |body: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri("/v1/stream")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let app = app();
        let response = app
            .clone()
            .oneshot(request(json!({
                "url": server.url("/ticker").as_str(), "interval_ms": 200, "duration_ms": 900,
                "width": 200, "height": 100,
            })))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let count = |needle: &[u8]| bytes.windows(needle.len()).filter(|w| *w == needle).count();
        assert!(count(b"--frame\r\n") >= 2);
        assert_eq!(count(b"--frame\r\n"), count(b"\x89PNG"));
        assert!(bytes.ends_with(b"--frame--\r\n"));

        let bad = json!({ "url": server.url("/ticker").as_str(), "interval_ms": 1 });
        let response = app.oneshot(request(bad)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn progress_is_reported_line_by_line() {
        let server = FixtureServer::start().await;
        let app = app();
        let lines = async |uri: &str, url: &str| {
            let request = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .header("accept", "application/x-ndjson")
                .body(Body::from(json!({ "url": url }).to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.headers()["content-type"], "application/x-ndjson");
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(text.ends_with('\n'));
            text.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<serde_json::Value>>()
        };
        let page = server.url("/app");
        let open = lines("/v1/open", page.as_str()).await;
        assert_eq!(
            open[..2],
            [json!({"stage": "loading"}), json!({"stage": "running"})]
        );
        assert_eq!(open[2]["result"]["title"], "App ready");
        assert_eq!(open.len(), 3);

        let shot = lines("/v1/screenshot", page.as_str()).await;
        assert_eq!(shot[2], json!({"stage": "drawing"}));
        let result = &shot[3]["result"];
        assert_eq!(result["screenshot"]["width"], 1280);
        assert!(
            result["png_base64"]
                .as_str()
                .unwrap()
                .starts_with("iVBORw0KGgo")
        );

        let failed = lines("/v1/open", "nope").await;
        assert_eq!(failed[0]["error"]["code"], "invalid_url");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn answers_only_with_the_token() {
        let server = FixtureServer::start().await;
        let options = ServerOptions {
            token: Some("open sesame".to_owned()),
            ..Default::default()
        };
        let app = router_with(Browser::new(BrowserConfig::default()).unwrap(), options);
        let ask = async |uri: &str, authorization: &str| {
            let body = json!({ "url": server.url("/article").as_str(), "paper": "a5" });
            let request = Request::builder()
                .method(if uri == "/health" { "GET" } else { "POST" })
                .uri(uri)
                .header("content-type", "application/json")
                .header("authorization", authorization)
                .body(Body::from(body.to_string()))
                .unwrap();
            app.clone().oneshot(request).await.unwrap()
        };
        assert_eq!(ask("/health", "").await.status(), StatusCode::OK);
        for wrong in ["", "open sesame", "Basic open sesame", "Bearer open"] {
            let refused = ask("/v1/pdf", wrong).await;
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED, "{wrong}");
            assert_eq!(refused.headers()["www-authenticate"], "Bearer");
        }
        let response = ask("/v1/pdf", "bearer open sesame").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/pdf");
        let about = response.headers()["x-headless-chicken-pdf"]
            .to_str()
            .unwrap();
        assert!(about.contains("\"pages\":1"), "{about}");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[tokio::test]
    async fn clients_over_the_rate_limit_are_told_when_to_retry() {
        let options = ServerOptions {
            rate_limit: Some(6),
            trust_proxy: true,
            ..Default::default()
        };
        let app = router_with(Browser::new(BrowserConfig::default()).unwrap(), options);
        let send = async |uri: &str, from: &str, body: serde_json::Value| {
            let request = Request::builder()
                .method(if uri == "/health" { "GET" } else { "POST" })
                .uri(uri)
                .header("content-type", "application/json")
                .header("x-forwarded-for", from)
                .body(Body::from(body.to_string()))
                .unwrap();
            app.clone().oneshot(request).await.unwrap()
        };
        let bad = || json!({ "url": "nope" });
        let four = json!({ "urls": ["nope", "nope", "nope", "nope"] });
        let first = send("/v1/batch", "9.9.9.9, 10.0.0.1", four).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()["x-ratelimit-remaining"], "2");
        for _ in 0..2 {
            let response = send("/v1/open", "10.0.0.1", bad()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        // The client cannot escape by making up earlier hops.
        let refused = send("/v1/open", "8.8.8.8, 10.0.0.1", bad()).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        let wait: u64 = refused.headers()["retry-after"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=10).contains(&wait), "{wait}");

        let other = send("/v1/open", "10.0.0.2", bad()).await;
        assert_eq!(other.status(), StatusCode::BAD_REQUEST);
        let health = send("/health", "10.0.0.1", json!(null)).await;
        assert_eq!(health.status(), StatusCode::OK);
        let many = json!({ "urls": vec!["nope"; 7] });
        let huge = send("/v1/batch", "10.0.0.3", many).await;
        assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn the_named_header_tells_clients_apart() {
        let options = ServerOptions {
            rate_limit: Some(1),
            trust_proxy: true,
            client_ip_header: Some("x-client".parse().unwrap()),
            ..Default::default()
        };
        let app = router_with(Browser::new(BrowserConfig::default()).unwrap(), options);
        let send = async |ip: &str| {
            let request = Request::post("/v1/open")
                .header("content-type", "application/json")
                .header("x-client", ip)
                .header("x-forwarded-for", "9.9.9.9")
                .body(Body::from(r#"{"url":"nope"}"#))
                .unwrap();
            app.clone().oneshot(request).await.unwrap().status()
        };
        assert_eq!(send("10.0.0.1").await, StatusCode::BAD_REQUEST);
        assert_eq!(send("10.0.0.2").await, StatusCode::BAD_REQUEST);
        assert_eq!(send("10.0.0.1").await, StatusCode::TOO_MANY_REQUESTS);

        // If a client spoofs an earlier header and the proxy appends the real
        // one, the last value wins.
        let spoofed = Request::post("/v1/open")
            .header("content-type", "application/json")
            .header("x-client", "10.0.0.99")
            .header("x-client", "10.0.0.1")
            .body(Body::from(r#"{"url":"nope"}"#))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(spoofed).await.unwrap().status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn web_dir_is_served_next_to_the_api() {
        let options = ServerOptions {
            // Any directory with a known file will do.
            web_dir: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/src").into()),
            ..Default::default()
        };
        let app = router_with(Browser::new(BrowserConfig::default()).unwrap(), options);
        for (path, status) in [
            ("/lib.rs", StatusCode::OK),
            ("/health", StatusCode::OK),
            ("/api/health", StatusCode::OK),
            ("/missing", StatusCode::NOT_FOUND),
            ("/../Cargo.toml", StatusCode::NOT_FOUND),
            ("/%2e%2e/Cargo.toml", StatusCode::NOT_FOUND),
        ] {
            let request = Request::get(path).body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{path}");
        }
        let request = Request::post("/api/v1/open")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"url":"nope"}"#))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_view_stops_when_the_daily_time_is_used() {
        let server = FixtureServer::start().await;
        let options = ServerOptions {
            live_per_day: Some(1),
            trust_proxy: true,
            ..Default::default()
        };
        let app = router_with(Browser::new(BrowserConfig::default()).unwrap(), options);
        let send = async |from: &str, duration_ms: u64| {
            let body = json!({
                "url": server.url("/ticker").as_str(), "interval_ms": 300,
                "duration_ms": duration_ms, "width": 200, "height": 100,
            });
            let request = Request::builder()
                .method("POST")
                .uri("/v1/stream")
                .header("content-type", "application/json")
                .header("x-forwarded-for", from)
                .body(Body::from(body.to_string()))
                .unwrap();
            app.clone().oneshot(request).await.unwrap()
        };
        let started = Instant::now();
        let first = send("10.0.0.1", 60_000).await;
        assert_eq!(first.headers()["x-live-remaining"], "1");
        to_bytes(first.into_body(), usize::MAX).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(20), "cut short");

        let refused = send("10.0.0.1", 1000).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(refused.headers().contains_key("retry-after"));
        let bytes = to_bytes(refused.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("daily_limit"));
        assert_eq!(send("10.0.0.2", 500).await.status(), StatusCode::OK);
    }

    /// Every way in must refuse: the page itself, and what it loads.
    #[tokio::test(flavor = "multi_thread")]
    async fn private_addresses_are_refused_on_every_endpoint() {
        let server = FixtureServer::start().await;
        let mut config = BrowserConfig::default();
        config.fetch.block_private = true;
        let app = router(Browser::new(config).unwrap());
        let url = server.url("/article");
        for path in ["/v1/open", "/v1/screenshot", "/v1/stream"] {
            let (status, body) = call(&app, "POST", path, json!({ "url": url.as_str() })).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
            assert_eq!(body["error"]["code"], "private_address", "{path}");
        }
        let (_, body) = call(&app, "POST", "/v1/batch", json!({ "urls": [url.as_str()] })).await;
        assert_eq!(body["results"][0]["error"]["code"], "private_address");
        let (_, body) = call(&app, "POST", "/v1/sessions", json!({ "url": url.as_str() })).await;
        assert_eq!(body["step"]["error"]["code"], "private_address");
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

    #[tokio::test(flavor = "multi_thread")]
    async fn strangers_cannot_see_or_use_up_what_others_have() {
        let server = FixtureServer::start().await;
        let app = router_with(
            Browser::new(BrowserConfig::default()).unwrap(),
            ServerOptions {
                rate_limit: Some(30),
                client_ip_header: Some("x-client".parse().unwrap()),
                ..Default::default()
            },
        );
        let send = async |ip: &str, uri: &str, body: serde_json::Value| {
            let request = Request::post(uri)
                .header("content-type", "application/json")
                .header("x-client", ip)
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            (status, json)
        };
        let page = json!({ "url": server.url("/article").as_str() });
        let (_, report) = send("10.0.0.1", "/v1/open", page.clone()).await;
        let plan = json!({ "signature": report["signature"], "plan": "mine" });
        let (stored, _) = send("10.0.0.1", "/v1/plans", plan).await;
        assert_eq!(stored, StatusCode::NO_CONTENT);
        let (_, own) = send("10.0.0.1", "/v1/open", page.clone()).await;
        assert_eq!(own["plan"]["plan"], "mine");
        assert_eq!(own["plan"]["exact"], true);
        let (_, other) = send("10.0.0.2", "/v1/open", page).await;
        assert!(other["plan"].is_null(), "{other:#}");

        let huge = json!({ "signature": report["signature"], "plan": "x".repeat(20_000) });
        let (status, _) = send("10.0.0.1", "/v1/plans", huge).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

        for _ in 0..SESSIONS_PER_CLIENT {
            let (status, body) = send("10.0.0.1", "/v1/sessions", json!({})).await;
            assert_eq!(status, StatusCode::CREATED);
            assert_eq!(body["id"].as_str().unwrap().len(), 32);
        }
        let (status, _) = send("10.0.0.1", "/v1/sessions", json!({})).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status, _) = send("10.0.0.2", "/v1/sessions", json!({})).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn other_websites_are_refused() {
        let app = app().layer(from_fn(guard::local_host));
        let status = async |host: &str, site: Option<&str>| {
            let mut request = Request::post("/v1/sessions").header("host", host);
            if let Some(site) = site {
                request = request.header("sec-fetch-site", site);
            }
            let request = request.body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.headers()["x-content-type-options"], "nosniff");
            response.status()
        };
        assert_eq!(status("127.0.0.1:7070", None).await, StatusCode::CREATED);
        let own = status("localhost:7070", Some("same-origin")).await;
        assert_eq!(own, StatusCode::CREATED);
        for site in ["cross-site", "same-site"] {
            let refused = status("localhost:7070", Some(site)).await;
            assert_eq!(refused, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn rebound_names_are_refused() {
        let app = app().layer(from_fn(guard::local_host));
        let request = Request::get("/health").header("host", "evil.test:7070");
        let response = app.oneshot(request.body(Body::empty()).unwrap()).await;
        assert_eq!(response.unwrap().status(), StatusCode::FORBIDDEN);
    }
}
