//! Chrome DevTools Protocol server for Headless Chicken.
//!
//! Puppeteer (`puppeteer.connect`) and Playwright
//! (`chromium.connectOverCDP`) drive the browser through it as they would
//! drive Chrome. See `docs/CDP.md` for what works.
//!
//! Whoever reaches the server controls a browser on this machine, so it
//! refuses what a web page in someone's own browser could send: requests
//! with an `Origin`, from another site, or for a host name that is not local.

mod cookies;
mod guard;
mod hub;
mod net;
mod page;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, put};
use futures_util::{SinkExt, StreamExt};
use headless_chicken::Browser;
use serde_json::{Value, json};

use hub::{Hub, New, Outbox};

/// How often a quiet client is asked whether it is still there.
const PING_EVERY: Duration = Duration::from_secs(30);

/// Settings of the server.
#[derive(Debug, Clone)]
pub struct CdpOptions {
    /// Clients must send this, as `?token=` or `Authorization: Bearer`.
    pub token: Option<String>,
    /// Web pages of these origins may connect (`*` for any). By default no
    /// request with an `Origin` is served.
    pub allow_origins: Vec<String>,
    /// Lets clients choose files of this machine for uploads. [`serve`] turns
    /// it on when only this machine can connect.
    pub allow_files: bool,
    /// Most WebSocket connections at once.
    pub max_connections: usize,
    /// Most pages open at once.
    pub max_pages: usize,
    /// Most browser contexts at once.
    pub max_contexts: usize,
    /// Largest message a client may send, in bytes.
    pub max_message_bytes: usize,
    /// How long pages stay after the client that opened them left.
    pub keep: Duration,
}

impl Default for CdpOptions {
    fn default() -> Self {
        Self {
            token: None,
            allow_origins: Vec::new(),
            allow_files: false,
            max_connections: 64,
            max_pages: 64,
            max_contexts: 128,
            max_message_bytes: 64 * 1024 * 1024,
            keep: Duration::from_secs(60),
        }
    }
}

/// Why a command of a client failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CdpError {
    /// The message is not a JSON command.
    #[error("Message must be a valid JSON")]
    Parse,
    /// There is no such command.
    #[error("'{0}' wasn't found")]
    UnknownMethod(String),
    /// Parameters are missing or of the wrong type.
    #[error("Invalid parameters: {0}")]
    InvalidParams(String),
    /// The session does not exist or has ended.
    #[error("Session with given id not found.")]
    NoSession,
    /// Too many pages, contexts, sessions or commands at once.
    #[error("Too many {0}")]
    Limit(&'static str),
    /// The command exists but this browser cannot do it.
    #[error("{0} is not supported by Headless Chicken")]
    Unsupported(&'static str),
    /// Anything else, in words clients of Chrome know.
    #[error("{0}")]
    Failed(String),
}

impl CdpError {
    /// A stable name for programs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Parse => "parse",
            Self::UnknownMethod(_) => "unknown_method",
            Self::InvalidParams(_) => "invalid_params",
            Self::NoSession => "no_session",
            Self::Limit(_) => "limit",
            Self::Unsupported(_) => "unsupported",
            Self::Failed(_) => "failed",
        }
    }

    /// The number the protocol uses.
    pub fn number(&self) -> i32 {
        match self {
            Self::Parse => -32700,
            Self::UnknownMethod(_) => -32601,
            Self::InvalidParams(_) => -32602,
            Self::NoSession => -32001,
            Self::Limit(_) | Self::Unsupported(_) | Self::Failed(_) => -32000,
        }
    }

    pub(crate) fn failed(text: impl ToString) -> Self {
        Self::Failed(text.to_string())
    }
}

/// Listens on `addr` until the process ends.
pub async fn serve(
    addr: SocketAddr,
    browser: Browser,
    mut options: CdpOptions,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let addr = listener.local_addr()?;
    if addr.ip().is_loopback() {
        options.allow_files = true;
    } else if options.token.is_none() {
        tracing::warn!("anyone who can reach {addr} controls this browser; set a token");
    }
    let app = router(browser, options);
    tracing::info!("DevTools listening on http://{addr}");
    axum::serve(listener, app).await
}

/// The routes of the server, for serving them some other way. Must be called
/// within a Tokio runtime.
pub fn router(browser: Browser, options: CdpOptions) -> axum::Router {
    let hub = Arc::new(Hub::new(browser, options));
    axum::Router::new()
        .route("/json/version", get(version))
        .route("/json/version/", get(version))
        .route("/json", get(list))
        .route("/json/", get(list))
        .route("/json/list", get(list))
        .route("/json/list/", get(list))
        .route("/json/new", put(open).fallback(use_put))
        .route("/json/activate/{id}", get(activate))
        .route("/json/close/{id}", get(close))
        .route("/devtools/browser", any(connect_browser))
        .route("/devtools/browser/{id}", any(connect_browser))
        .route("/devtools/page/{id}", any(connect_page))
        .layer(axum::Extension(Arc::new(Keeper(Arc::clone(&hub)))))
        .layer(from_fn_with_state(Arc::clone(&hub), guard::check))
        .with_state(hub)
}

/// Closes every page when the last copy of the routes is gone. Pages keep the
/// hub alive, so it cannot tell by itself.
struct Keeper(Arc<Hub>);

impl Drop for Keeper {
    fn drop(&mut self) {
        self.0.close_all();
    }
}

/// Where a WebSocket is reached: at the host the client asked.
fn socket_url(hub: &Hub, headers: &HeaderMap, path: &str) -> String {
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    let mut url = format!("ws://{}{path}", host.unwrap_or("localhost"));
    // The client knows it already, or it would not be here.
    if let Some(token) = &hub.options.token {
        let token: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
        url.push_str("?token=");
        url.push_str(&token);
    }
    url
}

async fn version(State(hub): State<Arc<Hub>>, headers: HeaderMap) -> Json<Value> {
    let mut version = hub.version();
    let url = socket_url(&hub, &headers, &format!("/devtools/browser/{}", hub.id));
    if let Some(fields) = version.as_object_mut() {
        fields.insert("webSocketDebuggerUrl".to_owned(), url.into());
    }
    Json(version)
}

fn page_entry(hub: &Hub, headers: &HeaderMap, info: &Value) -> Value {
    let id = info["targetId"].as_str().unwrap_or_default();
    json!({
        "description": "",
        "id": id,
        "title": info["title"],
        "type": "page",
        "url": info["url"],
        "webSocketDebuggerUrl": socket_url(hub, headers, &format!("/devtools/page/{id}")),
    })
}

async fn list(State(hub): State<Arc<Hub>>, headers: HeaderMap) -> Json<Value> {
    let pages = hub.pages();
    Json(
        pages
            .iter()
            .map(|p| page_entry(&hub, &headers, p))
            .collect(),
    )
}

async fn use_put() -> Response {
    let text =
        "Using unsafe HTTP verb GET to invoke /json/new. This action supports only PUT verb.";
    (StatusCode::METHOD_NOT_ALLOWED, text).into_response()
}

/// Opens the page given as the whole query, as in `/json/new?https://…`.
async fn open(
    State(hub): State<Arc<Hub>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let query = query.unwrap_or_default();
    let url = query
        .split('&')
        .find(|part| !part.is_empty() && !part.starts_with("token="))
        .map(|part| part.replace('+', "%2B"))
        .and_then(|part| {
            url::form_urlencoded::parse(part.as_bytes())
                .next()
                .map(|(k, v)| {
                    if v.is_empty() {
                        k.into_owned()
                    } else {
                        format!("{k}={v}")
                    }
                })
        })
        .unwrap_or_default();
    let made = hub.create(New {
        url,
        ..New::default()
    });
    match made.map(|id| hub.page_info(&id)) {
        Ok(Some(info)) => Json(page_entry(&hub, &headers, &info)).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(err) => (StatusCode::SERVICE_UNAVAILABLE, err.to_string()).into_response(),
    }
}

async fn activate(State(hub): State<Arc<Hub>>, Path(id): Path<String>) -> Response {
    match hub.page_info(&id) {
        Some(_) => "Target activated".into_response(),
        None => no_such_page(&id),
    }
}

async fn close(State(hub): State<Arc<Hub>>, Path(id): Path<String>) -> Response {
    if hub.close(&id) {
        "Target is closing".into_response()
    } else {
        no_such_page(&id)
    }
}

fn no_such_page(id: &str) -> Response {
    // The id is the client's own text, sent back as plain text.
    (StatusCode::NOT_FOUND, format!("No such target id: {id}")).into_response()
}

async fn connect_browser(State(hub): State<Arc<Hub>>, upgrade: WebSocketUpgrade) -> Response {
    upgraded(hub, upgrade, None)
}

async fn connect_page(
    State(hub): State<Arc<Hub>>,
    Path(id): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    if hub.page_info(&id).is_none() {
        return no_such_page(&id);
    }
    upgraded(hub, upgrade, Some(id))
}

fn upgraded(hub: Arc<Hub>, upgrade: WebSocketUpgrade, page: Option<String>) -> Response {
    let Some(seat) = hub.seat() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Too many connections").into_response();
    };
    let most = hub.options.max_message_bytes;
    upgrade
        .max_message_size(most)
        .max_frame_size(most)
        .on_upgrade(move |socket| async move {
            talk(&hub, socket, page).await;
            drop(seat);
        })
}

/// Serves one client until it leaves, falls silent or cannot keep up.
async fn talk(hub: &Arc<Hub>, socket: WebSocket, page: Option<String>) {
    let (out, mut messages) = Outbox::new();
    let Some(connection) = hub.connect(out.clone(), page.as_deref()) else {
        return;
    };
    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = tokio::time::interval(PING_EVERY);
        loop {
            let message = tokio::select! {
                message = messages.recv() => message.flatten(),
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() {
                        break;
                    }
                    continue;
                }
            };
            let Some(text) = message else {
                // Best effort: the client may be gone already.
                let _ = sink.close().await;
                break;
            };
            let bytes = text.len();
            let sent = sink.send(Message::Text(text.into())).await;
            out.sent(bytes);
            if sent.is_err() {
                break;
            }
        }
    };
    let read = async {
        // Answers to pings count, so only a client that is gone is silent.
        while let Ok(Some(Ok(message))) = tokio::time::timeout(PING_EVERY * 4, stream.next()).await
        {
            match message {
                Message::Text(text) => hub.message(connection, &text),
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    tokio::select! {
        () = write => {}
        () = read => {}
        () = out.overflown() => tracing::warn!("a DevTools client reads too slowly, disconnecting it"),
    }
    hub.disconnect(connection);
}
