//! A local HTTP server with deterministic fixture pages for tests.
//!
//! Tests must never touch the public internet; start a [`FixtureServer`] and
//! point the code under test at [`FixtureServer::url`].

#![allow(clippy::expect_used, missing_docs)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::{any, get, post};
use tokio::task::JoinHandle;
use url::Url;

/// A running fixture server. Shuts down when dropped.
pub struct FixtureServer {
    addr: SocketAddr,
    handle: JoinHandle<()>,
    hits: Arc<Hits>,
}

/// Request counters for the `/cache/*` routes.
#[derive(Default)]
struct Hits(Mutex<HashMap<&'static str, usize>>);

impl Hits {
    fn bump(&self, name: &'static str) {
        if let Ok(mut map) = self.0.lock() {
            *map.entry(name).or_default() += 1;
        }
    }
}

impl FixtureServer {
    /// Binds to an ephemeral localhost port and starts serving.
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture server");
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(Hits::default());
        let server_hits = Arc::clone(&hits);
        let handle = tokio::spawn(async move {
            axum::serve(
                listener,
                routes()
                    .merge(talking_routes())
                    .merge(cache_routes(server_hits)),
            )
            .await
            .expect("fixture server");
        });
        Self { addr, handle, hits }
    }

    /// Absolute URL for a path on this server, e.g. `url("/article")`.
    pub fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{}", self.addr, path)).expect("fixture url")
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl FixtureServer {
    /// How many times a `/cache/*` route was requested: `fresh`, `etag`,
    /// `etag-304` (revalidations answered with 304) or `no-store`.
    pub fn hits(&self, name: &str) -> usize {
        self.hits
            .0
            .lock()
            .map(|m| m.get(name).copied().unwrap_or(0))
            .unwrap_or(0)
    }
}

fn cache_routes(hits: Arc<Hits>) -> Router {
    Router::new()
        .route(
            "/cache/fresh",
            get(|State(h): State<Arc<Hits>>| async move {
                h.bump("fresh");
                (
                    [
                        (header::CONTENT_TYPE, "text/html"),
                        (header::CACHE_CONTROL, "max-age=60"),
                    ],
                    "<title>fresh</title><p>fresh fixture</p>",
                )
            }),
        )
        .route(
            "/cache/etag",
            get(
                |State(h): State<Arc<Hits>>, headers: HeaderMap| async move {
                    h.bump("etag");
                    if headers
                        .get(header::IF_NONE_MATCH)
                        .and_then(|v| v.to_str().ok())
                        == Some("\"v1\"")
                    {
                        h.bump("etag-304");
                        return (StatusCode::NOT_MODIFIED, [(header::ETAG, "\"v1\"")])
                            .into_response();
                    }
                    (
                        [
                            (header::CONTENT_TYPE, "text/html"),
                            (header::ETAG, "\"v1\""),
                            (header::CACHE_CONTROL, "no-cache"),
                        ],
                        "<title>etag</title><p>etag fixture</p>",
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/cache/no-store",
            get(|State(h): State<Arc<Hits>>| async move {
                h.bump("no-store");
                (
                    [
                        (header::CONTENT_TYPE, "text/html"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    "<p>secret</p>",
                )
            }),
        )
        .with_state(hits)
}

fn routes() -> Router {
    Router::new()
        .merge(interactive_routes())
        .route("/article", get(|| async { html(article_html()) }))
        .route(
            "/listing/{n}",
            get(|Path(n): Path<usize>| async move { html(listing_html(n)) }),
        )
        .route(
            "/redirect",
            get(|| async { Redirect::temporary("/article") }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                html("<p>slow</p>".into())
            }),
        )
        .route(
            "/busy",
            get(|| async { html("<script>for (;;) {}</script>".to_owned()) }),
        )
        .route(
            "/slow-files",
            get(|| async {
                html("<title>Slow files</title><script src=/slow></script><img src=/slow>\
                    <script>document.title += ' shown'</script>".to_owned())
            }),
        )
        .route(
            "/big",
            get(|| async { html("<p>".to_owned() + &"x".repeat(3 * 1024 * 1024)) }),
        )
        .route(
            "/status/{code}",
            get(|Path(code): Path<u16>| async move {
                let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
                (status, html(format!("<title>{code}</title>")))
            }),
        )
        .route(
            "/gzip",
            get(|| async { encoded("gzip", gzip(COMPRESSED_HTML.as_bytes())) }),
        )
        .route(
            "/brotli",
            get(|| async { encoded("br", brotli_bytes(COMPRESSED_HTML.as_bytes())) }),
        )
        .route(
            "/gzip-bomb",
            get(|| async { encoded("gzip", gzip(&vec![b' '; 8 * 1024 * 1024])) }),
        )
        .route(
            "/inline-js",
            get(|| async {
                html(r#"<title>Inline</title><ul id=out></ul><script>
                  for (const n of ["one", "two"]) {
                    const li = document.createElement("li"); li.className = "item"; li.textContent = n;
                    document.getElementById("out").appendChild(li);
                  }</script>"#.to_owned())
            }),
        )
        .route("/spa", get(|| async { html(SPA_HTML.to_owned()) }))
        .route(
            "/screen",
            get(|headers: axum::http::HeaderMap| async move {
                let agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
                let site = if agent.is_some_and(|a| a.contains("Mobile")) {
                    "mobile"
                } else {
                    "desktop"
                };
                (
                    [(header::CACHE_CONTROL, "max-age=60")],
                    html(format!("<script>const touch = 'ontouchstart' in window; \
                        document.title = `${{innerWidth}}x${{innerHeight}}@${{devicePixelRatio}} ${{touch ? 'touch' : 'mouse'}} {site}`</script>")),
                )
            }),
        )
        .route("/ticker", get(|| async { html(TICKER_HTML.to_owned()) }))
        .route(
            "/library/{page}",
            get(|Path(page): Path<String>| async move {
                html(format!(
                    "<title></title><p>{page}</p><script src='/library.js'></script>\
                     <script>document.title = greet({page:?})</script>"
                ))
            }),
        )
        .route(
            "/library.js",
            get(|| async {
                let filler = "x".repeat(8000);
                let script = format!("function greet(name) {{ return `Hi ${{name}}` }} // {filler}");
                ([(header::CONTENT_TYPE, "application/javascript")], script)
            }),
        )
        .route(
            "/spa.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript")], SPA_JS) }),
        )
        .route(
            "/api/items.json",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"items":["Alpha","Beta","Gamma"]}"#,
                )
            }),
        )
        .route(
            "/image.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    vec![0x89u8, b'P', b'N', b'G'],
                )
            }),
        )
}

/// Pages for automation tests: a login that sets a cookie, an account page
/// that needs it, an app built from ES modules and a page that renders late.
fn interactive_routes() -> Router {
    Router::new()
        .route("/login", get(|| async { html(LOGIN_HTML.to_owned()) }))
        .route(
            "/session",
            post(|body: String| async move {
                if body == "user=ada&pass=secret" {
                    (
                        StatusCode::SEE_OTHER,
                        [
                            (header::LOCATION, "/account"),
                            (header::SET_COOKIE, "sid=ok; Path=/; HttpOnly"),
                        ],
                    )
                        .into_response()
                } else {
                    html(format!(
                        "<title>Login failed</title><p id=error>Wrong password for {body}</p>"
                    ))
                    .into_response()
                }
            }),
        )
        .route(
            "/account",
            get(|headers: HeaderMap| async move {
                let signed_in = headers
                    .get(header::COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|c| c.split("; ").any(|p| p == "sid=ok"));
                if signed_in {
                    html(
                        "<title>Account</title><h1>Welcome, Ada</h1><a href=/logout>Log out</a>"
                            .to_owned(),
                    )
                    .into_response()
                } else {
                    Redirect::to("/login").into_response()
                }
            }),
        )
        .route("/app", get(|| async { html(APP_HTML.to_owned()) }))
        .route("/tracked", get(|| async { html(TRACKED_HTML.to_owned()) }))
        .route(
            "/app/main.js",
            get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], APP_MAIN_JS) }),
        )
        .route(
            "/app/render.js",
            get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], APP_RENDER_JS) }),
        )
}

/// Routes that answer with what they were sent, for page scripts.
fn talking_routes() -> Router {
    Router::new()
        // Any method; the answer describes the request.
        .route("/echo", any(echo))
        // The same, for pages of other origins that ask first.
        .route(
            "/shared-echo",
            any(
                |method: Method, headers: HeaderMap, body: String| async move {
                    let allowed = [
                        (
                            header::ACCESS_CONTROL_ALLOW_ORIGIN,
                            headers
                                .get(header::ORIGIN)
                                .cloned()
                                .unwrap_or(HeaderValue::from_static("null")),
                        ),
                        (
                            header::ACCESS_CONTROL_ALLOW_METHODS,
                            HeaderValue::from_static("PUT"),
                        ),
                        (
                            header::ACCESS_CONTROL_ALLOW_HEADERS,
                            HeaderValue::from_static("x-asked"),
                        ),
                    ];
                    (allowed, echo(method, headers, body).await)
                },
            ),
        )
        .route(
            "/bytes",
            post(|body: axum::body::Bytes| async move {
                let turned: Vec<u8> = body.iter().rev().copied().collect();
                ([(header::CONTENT_TYPE, "application/x-turned")], turned)
            }),
        )
        // Sends back every message in upper case or reversed, and closes
        // with 4001 when told "bye".
        .route(
            "/socket",
            get(|upgrade: WebSocketUpgrade| async move {
                upgrade
                    .protocols(["loud"])
                    .on_upgrade(|mut socket| async move {
                        while let Some(Ok(message)) = socket.recv().await {
                            let answer = match message {
                                Message::Text(text) if text.as_str() == "bye" => {
                                    Message::Close(Some(axum::extract::ws::CloseFrame {
                                        code: 4001,
                                        reason: "see you".into(),
                                    }))
                                }
                                Message::Text(text) => Message::Text(text.to_uppercase().into()),
                                Message::Binary(bytes) => {
                                    Message::Binary(bytes.iter().rev().copied().collect())
                                }
                                _ => continue,
                            };
                            if socket.send(answer).await.is_err() {
                                break;
                            }
                        }
                    })
            }),
        )
        .route(
            "/events",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    "data: one\n\nevent: news\nid: 7\ndata: two\ndata: lines\n\n",
                )
            }),
        )
}

async fn echo(method: Method, headers: HeaderMap, body: String) -> impl IntoResponse {
    let get = |name: &str| {
        let value = headers.get(name).and_then(|v| v.to_str().ok());
        value.unwrap_or("-").to_owned()
    };
    let text = format!(
        "{method} {} cookie={} asked={} {body}",
        get("content-type"),
        get("cookie"),
        get("x-asked")
    );
    let cookies = [
        (header::SET_COOKIE, "seen=1; Path=/"),
        (header::SET_COOKIE, "hidden=1; Path=/; HttpOnly"),
    ];
    (
        StatusCode::CREATED,
        axum::response::AppendHeaders(cookies),
        [("x-kind", "echo")],
        text,
    )
}

const LOGIN_HTML: &str = r#"<!doctype html><title>Sign in</title>
<form method="post" action="/session"><label>User <input name="user"></label>
<label>Password <input type="password" name="pass"></label><button>Sign in</button></form>"#;

/// Loads a tag manager, then says whether it got one.
const TRACKED_HTML: &str = r#"<!doctype html><p id="o">static</p>
<script src="https://www.googletagmanager.com/gtag/js"></script>
<script>document.getElementById("o").textContent = typeof gtag</script>"#;

/// An app whose markup only exists after its ES modules run. Clicking "Load
/// more" adds a row after a 15 s (virtual) delay, past the default horizon.
pub const APP_HTML: &str = r#"<!doctype html><html><head><title>App</title>
<script type="module" src="/app/main.js"></script></head><body><div id="app"></div></body></html>"#;

const APP_MAIN_JS: &str = r#"import { render } from "./render.js";
const state = { todos: ["Write tests"], more: 0 };
const app = document.getElementById("app");
function update() { app.innerHTML = render(state); }
app.addEventListener("click", (e) => {
  if (e.target.id === "add") {
    const input = document.getElementById("new");
    if (input.value) state.todos.push(input.value);
    update();
  }
  if (e.target.id === "more") setTimeout(() => { state.more += 1; update(); }, 15000);
});
app.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && e.target.id === "new") document.getElementById("add").click();
});
document.title = "App ready";
update();"#;

const APP_RENDER_JS: &str = r#"export function render(state) {
  const items = state.todos.map((t) => `<li class="todo">${t}</li>`).join("");
  const more = Array.from({ length: state.more }, (_, i) => `<p class="more">More ${i + 1}</p>`).join("");
  return `<h1>Todos</h1><ul>${items}</ul><input id="new" placeholder="New todo">
    <button id="add">Add</button><button id="more">Load more</button>${more}`;
}"#;

const COMPRESSED_HTML: &str = "<!doctype html><title>Compressed</title><p>compressed fixture</p>";

/// Changes twice, 100 ms apart, then stays the same.
const TICKER_HTML: &str = r#"<title>Tick 0</title><h1>0</h1><script>
let n = 0;
const id = setInterval(() => {
  document.title = "Tick " + ++n;
  document.querySelector("h1").textContent = "x".repeat(n * 3);
  if (n === 2) clearInterval(id);
}, 150);
</script>"#;

fn encoded(encoding: &'static str, body: Vec<u8>) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_ENCODING, encoding),
        ],
        body,
    )
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).expect("gzip");
    enc.finish().expect("gzip")
}

fn brotli_bytes(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
        w.write_all(data).expect("brotli");
    }
    out
}

fn html(body: String) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body)
}

/// A single-page app shell: the content only exists after JavaScript runs.
pub const SPA_HTML: &str = r#"<!doctype html><html><head><title>Loading…</title></head>
<body><div id="root"></div><script src="/spa.js"></script></body></html>"#;

/// Script for [`SPA_HTML`]: fetches JSON and renders a list after a timer.
pub const SPA_JS: &str = r#"
fetch("/api/items.json").then(r => r.json()).then(data => {
  setTimeout(() => {
    const ul = document.createElement("ul");
    ul.id = "items";
    for (const name of data.items) {
      const li = document.createElement("li");
      li.className = "item";
      li.textContent = name;
      ul.appendChild(li);
    }
    document.getElementById("root").appendChild(ul);
    document.title = "SPA ready";
  }, 250);
});
"#;

/// A small article page with a title, headings, links and hidden script text.
pub fn article_html() -> String {
    r#"<!doctype html><html><head><title>Fixture Article</title>
    <script>window.secret = "hidden";</script></head>
    <body><header><nav role="navigation"><a href="/">Home</a><a href="/listing/3">Shop</a></nav></header>
    <main id="content"><h1>Headless Chicken fixture</h1><p class="lead">Light as a feather.</p>
    <p>Second paragraph.</p></main><footer>fixture</footer></body></html>"#
        .to_owned()
}

/// A product listing with `n` items, all rendered from the same template.
pub fn listing_html(n: usize) -> String {
    let items: String = (0..n)
        .map(|i| format!(r#"<li class="item"><a href="/p/{i}">Item {i}</a><span class="price">${i}.00</span></li>"#))
        .collect();
    format!(
        r#"<!doctype html><html><head><title>Listing {n}</title></head><body>
        <header><nav role="navigation"><a href="/">Home</a></nav></header>
        <main><h1>Products</h1><ul id="items">{items}</ul></main></body></html>"#
    )
}
