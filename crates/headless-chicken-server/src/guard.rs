//! Refuses requests that a web page made behind its visitor's back, and adds
//! security headers to responses.

use std::net::IpAddr;

use axum::extract::Request;
use axum::http::header::{
    CACHE_CONTROL, HOST, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::{ApiError, ApiErrorBody};

fn refuse(code: &'static str, message: &str) -> Response {
    ApiError {
        retry_after: None,
        status: StatusCode::FORBIDDEN,
        body: ApiErrorBody {
            code,
            message: message.into(),
        },
    }
    .into_response()
}

/// Middleware: refuses what browsers mark as sent by another website. Without
/// CORS headers such a site cannot read the answer, but it could still make
/// this server open pages.
pub(crate) async fn same_site(request: Request, next: Next) -> Response {
    let site = request.headers().get("sec-fetch-site");
    if site.is_some_and(|s| s == "cross-site" || s == "same-site") {
        return refuse("cross_site", "other websites may not use this API");
    }
    next.run(request).await
}

/// Middleware for servers only this machine can reach: refuses requests for
/// any other host. A website can point its own name at 127.0.0.1, and would
/// then count as the same site.
pub(crate) async fn local_host(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| request.uri().authority().map(|a| a.as_str()));
    if host.is_some_and(|host| !is_local(host)) {
        return refuse(
            "wrong_host",
            "this server only answers to localhost; behind a proxy, use --trust-proxy",
        );
    }
    next.run(request).await
}

fn is_local(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    match name.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
    }
}

/// Middleware: headers that keep browsers from guessing content types,
/// framing the site and telling others where a visitor came from. Files under
/// `/assets/` have a hash in their name, so they can be kept for good.
pub(crate) async fn headers(request: Request, next: Next) -> Response {
    let hashed = request.uri().path().starts_with("/assets/");
    let mut response = next.run(request).await;
    let found = response.status() == StatusCode::OK;
    let headers = response.headers_mut();
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    set(X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(X_FRAME_OPTIONS, "DENY");
    set(REFERRER_POLICY, "strict-origin-when-cross-origin");
    if hashed && found {
        set(CACHE_CONTROL, "public, max-age=31536000, immutable");
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_of_this_machine_are_local() {
        for host in [
            "localhost",
            "LOCALHOST:7070",
            "app.localhost.",
            "127.0.0.1:7070",
            "127.9.9.9",
            "[::1]:7070",
        ] {
            assert!(is_local(host), "{host}");
        }
        for host in [
            "evil.test",
            "localhost.evil.test:7070",
            "127.0.0.1.evil.test",
            "10.0.0.1",
            "[::2]",
            "",
        ] {
            assert!(!is_local(host), "{host}");
        }
    }
}
