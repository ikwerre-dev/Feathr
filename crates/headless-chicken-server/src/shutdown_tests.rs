//! Pessimistic TCP integration tests for graceful shutdown, live stream
//! termination, stalled clients, unfinished requests, and background reaping.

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
use crate::shutdown::{SingleShutdown, TwoStageShutdown};
use crate::{SHUTDOWN_TIMEOUT, ServerOptions, serve_listener};

#[tokio::test(flavor = "multi_thread")]
async fn should_close_active_stream_and_drain_sessions_on_graceful_shutdown() {
    let fixture = FixtureServer::start().await;
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;
    create_session(&server).await;

    let (stream_socket, mut received) = open_live_stream(server.addr, &fixture).await;
    let shutdown_started = Instant::now();
    let _ = server.shutdown.send(());

    read_to_eof(&stream_socket, &mut received, Duration::from_secs(5)).await;
    assert!(contains_bytes(&received, b"--frame--\r\n"));

    let finished = tokio::time::timeout(Duration::from_secs(5), server.task).await;
    assert!(finished.is_ok(), "server hung waiting for 60s stream");
    assert!(shutdown_started.elapsed() < Duration::from_secs(5));
    assert_eq!(server.sessions.len(), 0);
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
        "stalled stream reader deadlocked shutdown"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_shut_down_cleanly_after_stream_client_disconnects_mid_stream() {
    let fixture = FixtureServer::start().await;
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;

    let (socket, _) = open_live_stream(server.addr, &fixture).await;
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
    create_session(&server).await;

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
            SHUTDOWN_TIMEOUT,
            SingleShutdown::new(std::future::ready(())),
        ),
    )
    .await;
    assert!(matches!(outcome, Ok(Ok(()))));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_stop_after_shutdown_timeout_and_clear_sessions_with_unfinished_request() {
    let grace_timeout = Duration::from_millis(250);
    let server = start_server_with_timeout(
        Duration::from_secs(60),
        Duration::from_secs(30),
        grace_timeout,
    )
    .await;

    let unfinished_socket = open_unfinished_open_post(server.addr).await;
    create_session(&server).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let shutdown_started = Instant::now();
    let _ = server.shutdown.send(());

    let finished = tokio::time::timeout(Duration::from_secs(3), server.task).await;
    let elapsed = shutdown_started.elapsed();
    assert!(matches!(finished, Ok(Ok(Ok(())))), "{finished:?}");
    assert!(elapsed >= Duration::from_millis(200), "early: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "hung: {elapsed:?}");
    assert_eq!(server.sessions.len(), 0);
    assert!(TcpStream::connect(server.addr).await.is_err());
    drop(unfinished_socket);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_stop_immediately_on_second_signal_and_clear_sessions_with_unfinished_request() {
    let server = start_server(Duration::from_secs(60), Duration::from_secs(30)).await;

    let unfinished_socket = open_unfinished_open_post(server.addr).await;
    create_session(&server).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let _ = server.shutdown.send(());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !server.task.is_finished(),
        "unfinished request should hold graceful drain open until timeout or second signal"
    );

    let forced_at = Instant::now();
    let _ = server.force_shutdown.send(());

    let finished = tokio::time::timeout(Duration::from_secs(2), server.task).await;
    assert!(matches!(finished, Ok(Ok(Ok(())))), "{finished:?}");
    assert!(forced_at.elapsed() < Duration::from_secs(1));
    assert_eq!(server.sessions.len(), 0);
    drop(unfinished_socket);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_close_stream_and_timeout_stalled_request_together() {
    let fixture = FixtureServer::start().await;
    let server = start_server_with_timeout(
        Duration::from_secs(60),
        Duration::from_secs(30),
        Duration::from_millis(350),
    )
    .await;

    let unfinished_socket = open_unfinished_open_post(server.addr).await;
    let (stream_socket, mut received) = open_live_stream(server.addr, &fixture).await;
    create_session(&server).await;

    let _ = server.shutdown.send(());
    read_to_eof(&stream_socket, &mut received, Duration::from_secs(5)).await;
    assert!(contains_bytes(&received, b"--frame--\r\n"));

    let finished = tokio::time::timeout(Duration::from_secs(3), server.task).await;
    assert!(matches!(finished, Ok(Ok(Ok(())))), "{finished:?}");
    assert_eq!(server.sessions.len(), 0);
    drop(unfinished_socket);
}

struct RunningServer {
    addr: SocketAddr,
    sessions: Arc<Sessions>,
    shutdown: oneshot::Sender<()>,
    force_shutdown: oneshot::Sender<()>,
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
    start_server_with_timeout(idle_timeout, reap_interval, SHUTDOWN_TIMEOUT).await
}

async fn start_server_with_timeout(
    idle_timeout: Duration,
    reap_interval: Duration,
    shutdown_timeout: Duration,
) -> RunningServer {
    let (listener, addr) = bind_ephemeral().await;
    let sessions = Arc::new(Sessions::new(idle_timeout));
    let (shutdown, graceful_rx) = oneshot::channel::<()>();
    let (force_shutdown, force_rx) = oneshot::channel::<()>();
    let trigger = TwoStageShutdown::new(
        async move {
            let _ = graceful_rx.await;
        },
        async move {
            let _ = force_rx.await;
        },
    );
    let task = tokio::spawn(serve_listener(
        listener,
        new_browser(),
        ServerOptions::default(),
        Arc::clone(&sessions),
        reap_interval,
        shutdown_timeout,
        trigger,
    ));
    RunningServer {
        addr,
        sessions,
        shutdown,
        force_shutdown,
        task,
    }
}

async fn connect_tcp(addr: SocketAddr) -> TcpStream {
    match TcpStream::connect(addr).await {
        Ok(connected) => connected,
        Err(connect_error) => panic!("connect failed: {connect_error}"),
    }
}

async fn create_session(server: &RunningServer) {
    let socket = connect_tcp(server.addr).await;
    write_all_raw(
        &socket,
        &format_http_post(server.addr, "/v1/sessions", "{}"),
    )
    .await;
    let mut response = Vec::new();
    read_to_eof(&socket, &mut response, Duration::from_secs(5)).await;
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    assert_eq!(server.sessions.len(), 1);
}

async fn open_unfinished_open_post(addr: SocketAddr) -> TcpStream {
    let socket = connect_tcp(addr).await;
    let partial_post = format!(
        "POST /v1/open HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n{{",
        addr.port()
    );
    write_all_raw(&socket, partial_post.as_bytes()).await;
    socket
}

async fn open_live_stream(addr: SocketAddr, fixture: &FixtureServer) -> (TcpStream, Vec<u8>) {
    let socket = connect_tcp(addr).await;
    let payload = stream_payload(fixture);
    write_all_raw(&socket, &format_http_post(addr, "/v1/stream", &payload)).await;
    let mut received = Vec::new();
    read_until_contains(&socket, &mut received, b"\x89PNG", Duration::from_secs(5)).await;
    (socket, received)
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
    while !contains_bytes(buffer, needle) {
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

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|chunk| chunk == needle)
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
