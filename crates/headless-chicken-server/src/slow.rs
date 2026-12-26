//! Hangs up on clients that take forever to send a request. Each would
//! otherwise hold a connection, and memory, for as long as it likes.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, Request, connect_info::Connected};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::IncomingStream;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Sleep;

use crate::{ApiError, ApiErrorBody};

/// Time for the headers of a connection's first request, and again for the
/// body of each.
const PATIENCE: Duration = Duration::from_secs(10);
/// Largest request body, in bytes.
const MAX_BODY: usize = 2 * 1024 * 1024;

/// Middleware: receives the whole body before anything else happens.
pub(crate) async fn whole_body(request: Request, next: Next) -> Response {
    let refuse = |status, code, message: &str| {
        let body = ApiErrorBody {
            code,
            message: message.into(),
        };
        ApiError {
            retry_after: None,
            status,
            body,
        }
        .into_response()
    };
    let (parts, body) = request.into_parts();
    match tokio::time::timeout(PATIENCE, to_bytes(body, MAX_BODY)).await {
        Ok(Ok(body)) => next.run(Request::from_parts(parts, Body::from(body))).await,
        Ok(Err(_)) => refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            "the request is incomplete or larger than 2 MB",
        ),
        Err(_) => refuse(
            StatusCode::REQUEST_TIMEOUT,
            "slow_request",
            "the request took too long to arrive",
        ),
    }
}

/// A TCP listener whose connections must send a request in time.
pub(crate) struct Listener(pub(crate) TcpListener);

impl axum::serve::Listener for Listener {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Connection, SocketAddr) {
        let (stream, addr) = axum::serve::Listener::accept(&mut self.0).await;
        let connection = Connection {
            stream,
            deadline: Some(Box::pin(tokio::time::sleep(PATIENCE))),
            line_is_empty: false,
        };
        (connection, addr)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// The address of a client.
#[derive(Clone, Copy)]
pub(crate) struct Peer(SocketAddr);

impl Connected<IncomingStream<'_, Listener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Listener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// Middleware: stores the client's address the way axum does for a plain
/// listener, which is where the rate limiter looks.
pub(crate) async fn peer(mut request: Request, next: Next) -> Response {
    let extensions = request.extensions_mut();
    if let Some(ConnectInfo(Peer(addr))) = extensions.get::<ConnectInfo<Peer>>().copied() {
        extensions.insert(ConnectInfo(addr));
    }
    next.run(request).await
}

/// A connection that fails unless its first headers arrive by the deadline.
pub(crate) struct Connection {
    stream: TcpStream,
    /// Gone once the headers are in.
    deadline: Option<Pin<Box<Sleep>>>,
    /// Whether nothing followed the last line break yet: another one then
    /// ends the headers.
    line_is_empty: bool,
}

impl Connection {
    fn look_for_end(&mut self, received: &[u8]) {
        for byte in received {
            match byte {
                b'\n' if self.line_is_empty => {
                    self.deadline = None;
                    return;
                }
                b'\n' => self.line_is_empty = true,
                b'\r' => {}
                _ => self.line_is_empty = false,
            }
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(deadline) = &mut this.deadline
            && deadline.as_mut().poll(cx).is_ready()
        {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        let before = buf.filled().len();
        let result = Pin::new(&mut this.stream).poll_read(cx, buf);
        if this.deadline.is_some() {
            this.look_for_end(&buf.filled()[before..]);
        }
        result
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use axum::serve::Listener as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn headers_must_arrive_in_time() {
        let mut listener = Listener(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).await.unwrap();
        let (mut server, _) = listener.accept().await;
        let mut buf = [0; 64];

        client
            .write_all(b"GET / HTTP/1.1\r\nhost: a\r\n")
            .await
            .unwrap();
        assert!(server.read(&mut buf).await.unwrap() > 0);
        tokio::time::pause();
        let err = server.read(&mut buf).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn complete_headers_lift_the_deadline() {
        let mut listener = Listener(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).await.unwrap();
        let (mut server, _) = listener.accept().await;
        client
            .write_all(b"GET / HTTP/1.1\r\nhost: a\r\n\r")
            .await
            .unwrap();
        client.write_all(b"\n").await.unwrap();
        let mut buf = [0; 28];
        server.read_exact(&mut buf[..27]).await.unwrap();
        assert!(server.deadline.is_none());
    }
}
