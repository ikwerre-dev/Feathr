#![cfg(unix)]
//! Subprocess integration tests for real `SIGINT`/`SIGTERM` handling in
//! `headless-chicken serve` with an unfinished HTTP request open.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn should_stop_immediately_on_second_sigterm_when_request_is_unfinished() {
    assert_second_signal_stops_immediately("-TERM", "-TERM");
}

#[test]
fn should_stop_immediately_on_sigint_after_sigterm_when_request_is_unfinished() {
    assert_second_signal_stops_immediately("-TERM", "-INT");
}

fn assert_second_signal_stops_immediately(first_signal: &str, second_signal: &str) {
    let (mut server, stderr_lines) = ChildGuard::spawn_serve();
    let listen_line = wait_for_log(
        &stderr_lines,
        "headless-chicken API listening",
        Duration::from_secs(15),
    );
    let addr = parse_bound_addr(&listen_line);

    let unfinished = open_unfinished_request(addr);
    let created = post_session(addr);
    assert!(created.starts_with("HTTP/1.1 201"), "{created}");
    thread::sleep(Duration::from_millis(50));

    server.send_signal(first_signal);
    wait_for_log(
        &stderr_lines,
        "starting graceful shutdown",
        Duration::from_secs(5),
    );
    thread::sleep(Duration::from_millis(100));
    assert!(
        matches!(server.child.try_wait(), Ok(None)),
        "process exited before timeout or second signal despite unfinished request"
    );

    let forced_at = Instant::now();
    server.send_signal(second_signal);
    let status = server.wait_exit(Duration::from_secs(5));
    assert!(status.success(), "expected clean exit, got {status}");
    assert!(forced_at.elapsed() < Duration::from_secs(5));

    let stopped_line = wait_for_log(
        &stderr_lines,
        "headless-chicken API stopped",
        Duration::from_secs(2),
    );
    assert!(
        stopped_line.contains("drained_sessions=1"),
        "expected session to be drained: {stopped_line}"
    );
    drop(unfinished);
}

struct ChildGuard {
    child: Child,
}

impl ChildGuard {
    fn spawn_serve() -> (Self, Receiver<String>) {
        let mut child = match Command::new(env!("CARGO_BIN_EXE_headless-chicken"))
            .args(["serve", "--addr", "127.0.0.1:0"])
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(spawned) => spawned,
            Err(spawn_error) => panic!("failed to spawn headless-chicken serve: {spawn_error}"),
        };
        let Some(stderr) = child.stderr.take() else {
            panic!("missing piped stderr on child");
        };
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        (Self { child }, receiver)
    }

    fn send_signal(&self, signal_flag: &str) {
        let status = match Command::new("kill")
            .args([signal_flag, &self.child.id().to_string()])
            .status()
        {
            Ok(exit_status) => exit_status,
            Err(kill_error) => panic!("failed to send {signal_flag}: {kill_error}"),
        };
        assert!(status.success(), "kill {signal_flag} failed: {status}");
    }

    fn wait_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status,
                Ok(None) => {
                    assert!(
                        Instant::now() < deadline,
                        "headless-chicken serve did not exit within {timeout:?}"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                Err(wait_error) => panic!("try_wait failed: {wait_error}"),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn open_unfinished_request(addr: SocketAddr) -> TcpStream {
    let mut socket = match TcpStream::connect(addr) {
        Ok(connected) => connected,
        Err(connect_error) => panic!("connect failed: {connect_error}"),
    };
    let partial_post = format!(
        "POST /v1/open HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n{{",
        addr.port()
    );
    if let Err(write_error) = socket.write_all(partial_post.as_bytes()) {
        panic!("write failed: {write_error}");
    }
    socket
}

fn post_session(addr: SocketAddr) -> String {
    let mut socket = match TcpStream::connect(addr) {
        Ok(connected) => connected,
        Err(connect_error) => panic!("connect failed: {connect_error}"),
    };
    let request = format!(
        "POST /v1/sessions HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        addr.port()
    );
    if let Err(write_error) = socket.write_all(request.as_bytes()) {
        panic!("write failed: {write_error}");
    }
    let mut response = String::new();
    if let Err(read_error) = socket.read_to_string(&mut response) {
        panic!("read failed: {read_error}");
    }
    response
}

fn wait_for_log(lines: &Receiver<String>, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for `{needle}` in stderr; saw:\n{}",
            seen.join("\n")
        );
        match lines.recv_timeout(remaining) {
            Ok(line) => {
                if line.contains(needle) {
                    return line;
                }
                seen.push(line);
            }
            Err(_) => panic!(
                "stderr closed before `{needle}` appeared; saw:\n{}",
                seen.join("\n")
            ),
        }
    }
}

fn parse_bound_addr(log_line: &str) -> SocketAddr {
    let Some(tail) = log_line.split("addr=").nth(1) else {
        panic!("missing addr= in log line: {log_line}");
    };
    let token = tail.split_whitespace().next().unwrap_or(tail);
    match token.parse() {
        Ok(addr) => addr,
        Err(parse_error) => panic!("invalid bound addr `{token}`: {parse_error}"),
    }
}
