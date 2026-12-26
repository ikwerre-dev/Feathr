//! Pessimistic TCP integration tests for graceful shutdown, live stream
//! termination, stalled clients, and background session reaping.

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use headless_chicken::{Browser, BrowserConfig};
use headless_chicken_testkit::FixtureServer;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::sessions::Sessions;
use crate::{ServerOptions, serve_listener};

struct RunningServer {
    addr: SocketAddr,
    sessions: Arc<Sessions>,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

fn new_browser() -> Browser {
    match Browser::new(BrowserConfig::default()) {
        Ok(browser) => browser,
        Err(browser_error) => panic!("failed to create browser: {browser_error}"),
    }
}

async fn bind_ephemeral() -> (TcpListener, SocketAddr) {
    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(bound) => bound,
        Err(bind_error) => panic!("bind failed: {bind_error}"),
    };
    let addr = match listener.local_addr() {
        Ok(local) => local,
        Err(addr_error) => panic!("local_addr failed: {addr_error}"),
    };
    (listener, addr)
}

async fn start_server(idle_timeout: Duration, reap_interval: Duration) -> RunningServer {
    let (listener, addr) = bind_ephemeral().await;
    let sessions = Arc::new(Sessions::new(idle_timeout));
    let (shutdown, receiver) = oneshot::channel::<()>();
    let task = tokio::spawn(serve_listener(
        listener,
        new_browser(),
        ServerOptions::default(),
        Arc::clone(&sessions),
        reap_interval,
        async move {
            let _ = receiver.await;
        },
    ));
    RunningServer {
        addr,
        sessions,
        shutdown,
        task,
    }
}

async fn connect_tcp(addr: SocketAddr) -> TcpStream {
    match TcpStream::connect(addr).await {
        Ok(connected) => connected,
        Err(connect_error) => panic!("connect failed: {connect_error}"),
    }
}

async fn write_all_raw(stream: &TcpStream, payload: &[u8]) {
    let mut written = 0;
    while written < payload.len() {
        if let Err(io_error) = stream.writable().await {
            panic!("socket writable failed: {io_error}");
        }
        match stream.try_write(&payload[written..]) {
            Ok(0) => panic!("socket closed while writing"),
            Ok(count) => written += count,
            Err(io_error) if io_error.kind() == ErrorKind::WouldBlock => {}
            Err(io_error) => panic!("socket write failed: {io_error}"),
        }
    }
}

async fn read_until_contains(
    stream: &TcpStream,
    buffer: &mut Vec<u8>,
    needle: &[u8],
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    let mut scratch = [0u8; 4096];
    while !buffer.windows(needle.len()).any(|window| window == needle) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for expected bytes");
        assert!(
            tokio::time::timeout(remaining, stream.readable())
                .await
                .is_ok()
        );
        match stream.try_read(&mut scratch) {
            Ok(0) => panic!("socket hit EOF before expected bytes arrived"),
            Ok(count) => buffer.extend_from_slice(&scratch[..count]),
            Err(io_error) if io_error.kind() == ErrorKind::WouldBlock => {}
            Err(io_error) => panic!("socket read failed: {io_error}"),
        }
    }
}

async fn read_to_eof(stream: &TcpStream, buffer: &mut Vec<u8>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut scratch = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for stream EOF");
        assert!(
            tokio::time::timeout(remaining, stream.readable())
                .await
                .is_ok()
        );
        match stream.try_read(&mut scratch) {
            Ok(0) => return,
            Ok(count) => buffer.extend_from_slice(&scratch[..count]),
            Err(io_error) if io_error.kind() == ErrorKind::WouldBlock => {}
            Err(io_error) => panic!("socket read failed: {io_error}"),
        }
    }
}

fn format_http_post(addr: SocketAddr, path: &str, body: &str) -> Vec<u8> {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        addr.port(),
        body.len()
    )
    .into_bytes()
}

fn stream_payload(fixture: &FixtureServer) -> String {
    json!({
        "url": fixture.url("/ticker").as_str(),
        "interval_ms": 200,
        "duration_ms": 60_000,
        "width": 200,
        "height": 100,
    })
    .to_string()
}

async fn post_session_over_tcp(addr: SocketAddr) -> String {
    let socket = connect_tcp(addr).await;
    write_all_raw(&socket, &format_http_post(addr, "/v1/sessions", "{}")).await;
    let mut response = Vec::new();
    read_to_eof(&socket, &mut response, Duration::from_secs(5)).await;
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn should_close_active_stream_and_drain_sessions_on_graceful_shutdown() {
    let fixture = FixtureServer::start().await;
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;

    let created = post_session_over_tcp(server.addr).await;
    assert!(created.starts_with("HTTP/1.1 201"), "{created}");
    assert_eq!(server.sessions.len(), 1);

    let stream_socket = connect_tcp(server.addr).await;
    let payload = stream_payload(&fixture);
    write_all_raw(
        &stream_socket,
        &format_http_post(server.addr, "/v1/stream", &payload),
    )
    .await;

    let mut received = Vec::new();
    read_until_contains(
        &stream_socket,
        &mut received,
        b"\x89PNG",
        Duration::from_secs(5),
    )
    .await;

    let shutdown_started = Instant::now();
    let _ = server.shutdown.send(());

    read_to_eof(&stream_socket, &mut received, Duration::from_secs(5)).await;
    let has_closing_boundary = received
        .windows(b"--frame--\r\n".len())
        .any(|chunk| chunk == b"--frame--\r\n");
    assert!(
        has_closing_boundary,
        "graceful shutdown must emit closing boundary"
    );

    let finished = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    assert!(finished.is_ok(), "server hung waiting for 60s stream");
    assert!(shutdown_started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        server.sessions.len(),
        0,
        "stored sessions must be drained on shutdown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_not_hang_shutdown_when_stream_client_stalls_reading() {
    let fixture = FixtureServer::start().await;
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;

    let stalled_socket = connect_tcp(server.addr).await;
    let payload = stream_payload(&fixture);
    write_all_raw(
        &stalled_socket,
        &format_http_post(server.addr, "/v1/stream", &payload),
    )
    .await;

    let mut header_bytes = Vec::new();
    read_until_contains(
        &stalled_socket,
        &mut header_bytes,
        b"\r\n\r\n",
        Duration::from_secs(5),
    )
    .await;
    assert!(String::from_utf8_lossy(&header_bytes).starts_with("HTTP/1.1 200"));

    let _ = server.shutdown.send(());
    let finished = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    drop(stalled_socket);
    assert!(
        finished.is_ok(),
        "stalled stream reader must not deadlock shutdown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_shut_down_cleanly_after_stream_client_disconnects_mid_stream() {
    let fixture = FixtureServer::start().await;
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;

    let socket = connect_tcp(server.addr).await;
    let payload = stream_payload(&fixture);
    write_all_raw(
        &socket,
        &format_http_post(server.addr, "/v1/stream", &payload),
    )
    .await;
    let mut received = Vec::new();
    read_until_contains(&socket, &mut received, b"\x89PNG", Duration::from_secs(5)).await;

    // Abruptly disconnect client before shutdown begins.
    drop(socket);
    tokio::time::sleep(Duration::from_millis(250)).await;

    let _ = server.shutdown.send(());
    let finished = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    assert!(matches!(finished, Ok(Ok(Ok(())))));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_reap_idle_sessions_automatically_while_server_is_idle() {
    let server = start_server(Duration::from_millis(80), Duration::from_millis(20)).await;

    let created = post_session_over_tcp(server.addr).await;
    assert!(created.starts_with("HTTP/1.1 201"), "{created}");
    assert_eq!(server.sessions.len(), 1);

    // Wait with zero additional HTTP traffic; the background reaper must evict it.
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert_eq!(server.sessions.len(), 0);

    let _ = server.shutdown.send(());
    let finished = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    assert!(finished.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_exit_cleanly_when_shutdown_is_already_ready_at_startup() {
    let (listener, _) = bind_ephemeral().await;
    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        serve_listener(
            listener,
            new_browser(),
            ServerOptions::default(),
            Arc::default(),
            Duration::from_secs(30),
            std::future::ready(()),
        ),
    )
    .await;
    assert!(matches!(outcome, Ok(Ok(()))));
}
