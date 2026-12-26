//! Pessimistic HTTP tests for public-mode session ownership and anti-oracle behavior.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderName, Request, StatusCode};
use headless_chicken::{Browser, BrowserConfig};
use headless_chicken_testkit::FixtureServer;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::shutdown::ShutdownCoordinator;
use crate::{ServerOptions, build_router, router_with};

fn new_browser() -> Browser {
    match Browser::new(BrowserConfig::default()) {
        Ok(browser) => browser,
        Err(browser_error) => panic!("failed to create browser: {browser_error}"),
    }
}

fn header_name(raw_name: &str) -> HeaderName {
    match raw_name.parse() {
        Ok(parsed) => parsed,
        Err(parse_error) => panic!("invalid header name `{raw_name}`: {parse_error}"),
    }
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let (builder, body) = match payload {
        Some(json_body) => (
            builder.header("content-type", "application/json"),
            Body::from(json_body.to_string()),
        ),
        None => (builder, Body::empty()),
    };
    let request = match builder.body(body) {
        Ok(built) => built,
        Err(build_error) => panic!("invalid test request: {build_error}"),
    };
    let response = match app.clone().oneshot(request).await {
        Ok(response) => response,
        Err(service_error) => panic!("router failed: {service_error}"),
    };
    let status = response.status();
    let raw_bytes = match to_bytes(response.into_body(), usize::MAX).await {
        Ok(bytes) => bytes,
        Err(body_error) => panic!("reading response body failed: {body_error}"),
    };
    let parsed = if raw_bytes.is_empty() {
        json!(null)
    } else {
        serde_json::from_slice(&raw_bytes).unwrap_or_default()
    };
    (status, parsed)
}

async fn assert_attacker_blocked(
    app: &Router,
    session_id: &str,
    attacker_headers: &[(&str, &str)],
    missing_body: &Value,
) {
    let step_path = format!("/v1/sessions/{session_id}/steps");
    let session_path = format!("/v1/sessions/{session_id}");
    let (step_status, step_body) = send_json(
        app,
        "POST",
        &step_path,
        attacker_headers,
        Some(json!({ "action": "type", "selector": "#new", "text": "pwned\n" })),
    )
    .await;
    assert_eq!(step_status, StatusCode::NOT_FOUND);
    assert_eq!(&step_body, missing_body);

    let (delete_status, delete_body) =
        send_json(app, "DELETE", &session_path, attacker_headers, None).await;
    assert_eq!(delete_status, StatusCode::NOT_FOUND);
    assert_eq!(&delete_body, missing_body);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_isolate_sessions_across_clients_and_spoofed_hops_in_public_mode() {
    let fixture = FixtureServer::start().await;
    let app = router_with(
        new_browser(),
        ServerOptions {
            rate_limit: Some(30),
            trust_proxy: true,
            ..Default::default()
        },
    );
    let owner = [("x-forwarded-for", "10.0.0.1")];
    let stranger = [("x-forwarded-for", "10.0.0.2")];
    let spoofed = [("x-forwarded-for", "10.0.0.1, 10.0.0.2")];

    let (status, created) = send_json(
        &app,
        "POST",
        "/v1/sessions",
        &owner,
        Some(json!({ "url": fixture.url("/app").as_str(), "wait_for": "#add" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = created["id"].as_str().unwrap_or_default().to_owned();

    let (missing_status, missing_body) = send_json(
        &app,
        "POST",
        "/v1/sessions/00000000000000000000000000000000/steps",
        &stranger,
        Some(json!({ "action": "scroll" })),
    )
    .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);

    assert_attacker_blocked(&app, &session_id, &stranger, &missing_body).await;
    assert_attacker_blocked(&app, &session_id, &spoofed, &missing_body).await;

    let (owner_status, extracted) = send_json(
        &app,
        "POST",
        &format!("/v1/sessions/{session_id}/steps"),
        &owner,
        Some(json!({ "action": "extract", "selectors": ["li.todo"] })),
    )
    .await;
    assert_eq!(owner_status, StatusCode::OK);
    let todo_count = extracted["matches"]["li.todo"]
        .as_array()
        .map_or(0, Vec::len);
    assert_eq!(todo_count, 1, "attacker step must not mutate owner session");

    let (delete_status, _) = send_json(
        &app,
        "DELETE",
        &format!("/v1/sessions/{session_id}"),
        &owner,
        None,
    )
    .await;
    assert_eq!(delete_status, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_isolate_sessions_across_ipv6_subnets_in_public_mode() {
    let app = router_with(
        new_browser(),
        ServerOptions {
            rate_limit: Some(30),
            client_ip_header: Some(header_name("x-client")),
            ..Default::default()
        },
    );
    let subnet_one = [("x-client", "2001:db8:1::1")];
    let subnet_two = [("x-client", "2001:db8:2::1")];

    let (status, created) =
        send_json(&app, "POST", "/v1/sessions", &subnet_one, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED);
    let session_path = format!(
        "/v1/sessions/{}",
        created["id"].as_str().unwrap_or_default()
    );

    let (foreign_delete, body) = send_json(&app, "DELETE", &session_path, &subnet_two, None).await;
    assert_eq!(foreign_delete, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "session_not_found");

    let (owner_delete, _) = send_json(&app, "DELETE", &session_path, &subnet_one, None).await;
    assert_eq!(owner_delete, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_allow_shared_session_access_when_rate_limit_is_disabled() {
    let app = router_with(
        new_browser(),
        ServerOptions {
            client_ip_header: Some(header_name("x-client")),
            ..Default::default()
        },
    );
    let (status, created) = send_json(
        &app,
        "POST",
        "/v1/sessions",
        &[("x-client", "10.0.0.1")],
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_path = format!(
        "/v1/sessions/{}",
        created["id"].as_str().unwrap_or_default()
    );

    let (delete_status, _) = send_json(
        &app,
        "DELETE",
        &session_path,
        &[("x-client", "10.0.0.2")],
        None,
    )
    .await;
    assert_eq!(delete_status, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_reject_new_sessions_and_streams_once_shutdown_is_triggered() {
    let coordinator = ShutdownCoordinator::new();
    coordinator.trigger();
    let app = build_router(
        new_browser(),
        ServerOptions::default(),
        Arc::default(),
        coordinator.signal(),
    );

    let (session_status, session_body) =
        send_json(&app, "POST", "/v1/sessions", &[], Some(json!({}))).await;
    assert_eq!(session_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(session_body["error"]["code"], "shutting_down");

    let (stream_status, stream_body) = send_json(
        &app,
        "POST",
        "/v1/stream",
        &[],
        Some(json!({ "url": "http://127.0.0.1:1/" })),
    )
    .await;
    assert_eq!(stream_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(stream_body["error"]["code"], "shutting_down");
}
