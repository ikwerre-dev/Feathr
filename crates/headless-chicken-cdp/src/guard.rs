//! Keeps web pages in someone's own browser away from the server.

use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::hub::Hub;

pub(crate) async fn check(State(hub): State<Arc<Hub>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let refusal = if !local_name(headers) {
        // A name an attacker owns can be pointed at this machine, which
        // makes their page "same origin" (DNS rebinding).
        Some((
            StatusCode::FORBIDDEN,
            "Host header is specified and is not an IP address or localhost.",
        ))
    } else if !welcome(headers, &hub.options.allow_origins) {
        Some((
            StatusCode::FORBIDDEN,
            "Requests of web pages are refused. Use --allow-origin to allow an origin.",
        ))
    } else if !known(headers, request.uri().query(), hub.options.token.as_deref()) {
        Some((StatusCode::UNAUTHORIZED, "A valid token is required."))
    } else {
        None
    };
    match refusal {
        Some(refusal) => refusal.into_response(),
        None => next.run(request).await,
    }
}

/// Whether the client asked for an address or this machine, not a name.
fn local_name(headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(HOST).iter();
    let (Some(host), None) = (hosts.next().and_then(|h| h.to_str().ok()), hosts.next()) else {
        return false;
    };
    let name = if let Some(rest) = host.strip_prefix('[') {
        let Some((name, port)) = rest.split_once(']') else {
            return false;
        };
        if !port.is_empty() && !port.starts_with(':') {
            return false;
        }
        name
    } else {
        host.split_once(':').map_or(host, |(name, _)| name)
    };
    let name = name.to_ascii_lowercase();
    name.parse::<IpAddr>().is_ok() || name == "localhost" || name.ends_with(".localhost")
}

/// Whether no web page sent this, or one that is allowed to.
fn welcome(headers: &HeaderMap, allowed: &[String]) -> bool {
    if let Some(origin) = headers.get(ORIGIN) {
        return allowed
            .iter()
            .any(|a| a == "*" || a.trim_end_matches('/').as_bytes() == origin.as_bytes());
    }
    // Browsers leave the origin out of plain requests, such as for pictures,
    // but say that another site made them.
    match headers.get("sec-fetch-site").map(|v| v.as_bytes()) {
        None | Some(b"none" | b"same-origin") => true,
        Some(_) => allowed.iter().any(|a| a == "*"),
    }
}

fn known(headers: &HeaderMap, query: Option<&str>, token: Option<&str>) -> bool {
    let Some(token) = token else { return true };
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(bearer) = bearer {
        return same(bearer.trim(), token);
    }
    let query = query.unwrap_or_default().as_bytes();
    url::form_urlencoded::parse(query).any(|(name, value)| name == "token" && same(&value, token))
}

/// Compares without telling by the time it takes how much was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |all, (x, y)| all | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in list {
            headers.append(*name, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn only_addresses_and_this_machine_are_hosts() {
        for host in [
            "localhost",
            "LOCALHOST:9222",
            "a.localhost",
            "127.0.0.1:9222",
            "[::1]:9222",
            "10.0.0.2",
        ] {
            assert!(local_name(&headers(&[("host", host)])), "{host}");
        }
        for host in [
            "evil.example",
            "localhost.evil.example:9222",
            "127.0.0.1.evil.example",
            "[::1]evil",
            "[::1",
            "",
        ] {
            assert!(!local_name(&headers(&[("host", host)])), "{host}");
        }
        assert!(!local_name(&headers(&[])));
        assert!(!local_name(&headers(&[
            ("host", "localhost"),
            ("host", "evil.example")
        ])));
    }

    #[test]
    fn web_pages_need_an_allowed_origin() {
        let page = headers(&[("origin", "https://a.example")]);
        assert!(!welcome(&page, &[]));
        assert!(!welcome(&page, &["https://b.example".to_owned()]));
        assert!(welcome(&page, &["https://a.example/".to_owned()]));
        assert!(!welcome(&headers(&[("origin", "null")]), &[]));
        assert!(!welcome(&headers(&[("sec-fetch-site", "cross-site")]), &[]));
        assert!(welcome(&headers(&[("sec-fetch-site", "none")]), &[]));
        assert!(welcome(&headers(&[]), &[]));
    }

    #[test]
    fn a_token_comes_in_the_query_or_a_header() {
        let none = headers(&[]);
        assert!(known(&none, None, None));
        assert!(!known(&none, None, Some("s e")));
        assert!(!known(&none, Some("token=s"), Some("s e")));
        assert!(known(&none, Some("a=b&token=s%20e"), Some("s e")));
        assert!(known(
            &headers(&[("authorization", "Bearer s e")]),
            None,
            Some("s e")
        ));
        assert!(!known(
            &headers(&[("authorization", "Bearer x")]),
            None,
            Some("s e")
        ));
    }
}
