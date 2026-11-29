//! A local HTTP server with deterministic fixture pages for tests.
//!
//! Tests must never touch the public internet; start a [`FixtureServer`] and
//! point the code under test at [`FixtureServer::url`].

#![allow(clippy::expect_used, missing_docs)]

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use tokio::task::JoinHandle;
use url::Url;

/// A running fixture server. Shuts down when dropped.
pub struct FixtureServer {
    addr: SocketAddr,
    handle: JoinHandle<()>,
}

impl FixtureServer {
    /// Binds to an ephemeral localhost port and starts serving.
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture server");
        let addr = listener.local_addr().expect("local addr");
        let handle = tokio::spawn(async move {
            axum::serve(listener, routes())
                .await
                .expect("fixture server");
        });
        Self { addr, handle }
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

fn routes() -> Router {
    Router::new()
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
        .route("/spa", get(|| async { html(SPA_HTML.to_owned()) }))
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

const COMPRESSED_HTML: &str = "<!doctype html><title>Compressed</title><p>compressed fixture</p>";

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
    <main id="content"><h1>Feathr fixture</h1><p class="lead">Light as a feather.</p>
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
