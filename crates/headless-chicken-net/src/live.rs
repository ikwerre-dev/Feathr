//! Connections that stay open: WebSockets and event streams.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::header::{ACCEPT, CACHE_CONTROL, COOKIE, ORIGIN, SEC_WEBSOCKET_PROTOCOL, USER_AGENT};
use http::{HeaderValue, Request};
use http_body_util::{BodyExt, Full};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite;
use tower_service::Service;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use url::Url;

use crate::{CookieJar, FetchError, Fetcher, error_chain, guard, trackers};

/// Largest message a page may receive.
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// What to connect to, for [`Fetcher::connect`].
#[derive(Debug, Clone)]
pub struct Connection {
    /// `ws`/`wss` for a WebSocket, `http`/`https` for an event stream.
    pub url: Url,
    /// The page that asks.
    pub page: Url,
    /// WebSocket subprotocols the page offers.
    pub protocols: Vec<String>,
    /// Cookies to send, if any.
    pub jar: Option<CookieJar>,
}

/// Something said over a [`Connection`], in either direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The connection is open; the text is the subprotocol or, for an event
    /// stream, the content type.
    Open(String),
    /// A text message, or a piece of an event stream.
    Text(String),
    /// A binary message.
    Bytes(Vec<u8>),
    /// The connection ended, or should.
    Closed {
        /// WebSocket close code; 1006 when it broke.
        code: u16,
        /// Why, if anybody said.
        reason: String,
    },
}

impl Said {
    fn broken(reason: impl Into<String>) -> Self {
        Self::Closed {
            code: 1006,
            reason: reason.into(),
        }
    }
}

impl Fetcher {
    /// Keeps a connection until either side closes it. What the server says
    /// goes to `hear`, ending with [`Said::Closed`]; what arrives on `say`
    /// is sent to the server.
    pub async fn connect(
        &self,
        connection: Connection,
        say: mpsc::Receiver<Said>,
        hear: mpsc::Sender<Said>,
    ) {
        let end = match self.converse(&connection, say, &hear).await {
            Ok(end) => end,
            Err(err) => Said::broken(err.to_string()),
        };
        // Nobody listens any more if this fails.
        let _ = hear.send(end).await;
    }

    async fn converse(
        &self,
        connection: &Connection,
        say: mpsc::Receiver<Said>,
        hear: &mpsc::Sender<Said>,
    ) -> Result<Said, FetchError> {
        let mut url = connection.url.clone();
        let socket = matches!(url.scheme(), "ws" | "wss");
        if socket {
            let plain = if url.scheme() == "ws" {
                "http"
            } else {
                "https"
            };
            url = Url::parse(&url.as_str().replacen(url.scheme(), plain, 1))
                .map_err(|err| FetchError::Http(err.to_string()))?;
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err(FetchError::UnsupportedScheme(url.scheme().to_owned()));
        }
        if let Some(port) = guard::bad_port(&url) {
            return Err(FetchError::BlockedPort(port));
        }
        if self.skip_trackers && trackers::is_tracker(&url) {
            return Err(FetchError::Tracker);
        }
        if self.config.block_private && guard::names_private_address(&url) {
            return Err(FetchError::PrivateAddress);
        }
        if socket {
            self.socket(&url, connection, say, hear).await
        } else {
            self.events(&url, connection, say, hear).await
        }
    }

    async fn socket(
        &self,
        url: &Url,
        connection: &Connection,
        mut say: mpsc::Receiver<Said>,
        hear: &mpsc::Sender<Said>,
    ) -> Result<Said, FetchError> {
        let bad = |err: &dyn std::fmt::Display| FetchError::Http(err.to_string());
        let mut request = connection
            .url
            .as_str()
            .into_client_request()
            .map_err(|err| bad(&err))?;
        let headers = request.headers_mut();
        headers.insert(USER_AGENT, self.user_agent.clone());
        let origin = connection.page.origin().ascii_serialization();
        headers.insert(ORIGIN, HeaderValue::from_str(&origin).map_err(|e| bad(&e))?);
        if !connection.protocols.is_empty() {
            let offered = HeaderValue::from_str(&connection.protocols.join(", "));
            headers.insert(SEC_WEBSOCKET_PROTOCOL, offered.map_err(|e| bad(&e))?);
        }
        let jar = connection.jar.as_ref();
        if let Some(cookie) =
            jar.and_then(|jar| jar.header_for_navigation(url, Some(&connection.page), true))
        {
            headers.insert(COOKIE, HeaderValue::from_str(&cookie).map_err(|e| bad(&e))?);
        }

        let address = url.as_str().parse().map_err(|err| bad(&err))?;
        let mut connector = self.connector.clone();
        let open = async {
            let stream = connector.call(address).await.map_err(|err| {
                if guard::was_blocked(&*err) {
                    FetchError::PrivateAddress
                } else {
                    FetchError::Http(error_chain(&*err))
                }
            })?;
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE_BYTES))
                .max_frame_size(Some(MAX_MESSAGE_BYTES));
            let stream = hyper_util::rt::TokioIo::new(stream);
            tokio_tungstenite::client_async_with_config(request, stream, Some(config))
                .await
                .map_err(|err| bad(&err))
        };
        let (mut stream, response) = tokio::time::timeout(self.config.timeout, open)
            .await
            .map_err(|_| FetchError::Timeout)??;
        let protocol = response
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if hear.send(Said::Open(protocol.to_owned())).await.is_err() {
            return Ok(Said::broken(""));
        }

        loop {
            tokio::select! {
                message = say.recv() => {
                    let message = match message {
                        Some(Said::Text(text)) => tungstenite::Message::text(text),
                        Some(Said::Bytes(bytes)) => tungstenite::Message::binary(bytes),
                        Some(Said::Closed { code, reason }) => {
                            let frame = tungstenite::protocol::CloseFrame {
                                code: code.into(),
                                reason: reason.into(),
                            };
                            tungstenite::Message::Close(Some(frame))
                        }
                        Some(Said::Open(_)) => continue,
                        // The page is gone.
                        None => return Ok(Said::broken("")),
                    };
                    stream.send(message).await.map_err(|err| bad(&err))?;
                }
                message = stream.next() => {
                    let heard = match message {
                        Some(Ok(tungstenite::Message::Text(text))) => {
                            Said::Text(text.as_str().to_owned())
                        }
                        Some(Ok(tungstenite::Message::Binary(bytes))) => Said::Bytes(bytes.to_vec()),
                        Some(Ok(tungstenite::Message::Close(frame))) => {
                            // Lets the library answer before the connection goes.
                            let _ = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
                            return Ok(match frame {
                                Some(f) => Said::Closed {
                                    code: f.code.into(),
                                    reason: f.reason.as_str().to_owned(),
                                },
                                None => Said::Closed { code: 1005, reason: String::new() },
                            });
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(err)) => return Err(bad(&err)),
                        None => return Ok(Said::broken("")),
                    };
                    self.receive(heard, hear).await?;
                }
            }
        }
    }

    /// Hands a message to the page, counting it as a download.
    async fn receive(&self, heard: Said, hear: &mpsc::Sender<Said>) -> Result<(), FetchError> {
        self.spend(match &heard {
            Said::Text(text) => text.len(),
            Said::Bytes(bytes) => bytes.len(),
            Said::Open(_) | Said::Closed { .. } => 0,
        })?;
        hear.send(heard)
            .await
            .map_err(|_| FetchError::Http("the page is gone".into()))
    }

    async fn events(
        &self,
        url: &Url,
        connection: &Connection,
        mut say: mpsc::Receiver<Said>,
        hear: &mpsc::Sender<Said>,
    ) -> Result<Said, FetchError> {
        let mut request = Request::get(url.as_str())
            .header(USER_AGENT, self.user_agent.clone())
            .header(ACCEPT, "text/event-stream")
            .header(CACHE_CONTROL, "no-cache");
        if connection.page.origin() != url.origin() {
            let origin = connection.page.origin().ascii_serialization();
            request = request.header(ORIGIN, origin);
        }
        let jar = connection.jar.as_ref();
        if let Some(cookie) =
            jar.and_then(|jar| jar.header_for_navigation(url, Some(&connection.page), true))
        {
            request = request.header(COOKIE, cookie);
        }
        let request = request
            .body(Full::new(Bytes::new()))
            .map_err(|err| FetchError::Http(err.to_string()))?;
        let response = tokio::time::timeout(self.config.timeout, self.send(request))
            .await
            .map_err(|_| FetchError::Timeout)?
            .map_err(|err| {
                if guard::was_blocked(&err) {
                    FetchError::PrivateAddress
                } else {
                    FetchError::Http(error_chain(&err))
                }
            })?;
        let kind = response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if response.status() != http::StatusCode::OK || !kind.starts_with("text/event-stream") {
            return Err(FetchError::Http("not an event stream".into()));
        }
        self.receive(Said::Open(kind), hear).await?;
        let mut body = response.into_body();
        // A character can be split between two pieces.
        let mut rest: Vec<u8> = Vec::new();
        loop {
            let frame = tokio::select! {
                frame = body.frame() => frame,
                _ = say.recv() => return Ok(Said::broken("")),
            };
            let Some(frame) = frame else {
                return Ok(Said::broken(""));
            };
            let frame = frame.map_err(|err| FetchError::Http(error_chain(&err)))?;
            if let Ok(data) = frame.into_data() {
                rest.extend_from_slice(&data);
                let whole = match std::str::from_utf8(&rest) {
                    Err(err) if err.error_len().is_none() => err.valid_up_to(),
                    _ => rest.len(),
                };
                let text = String::from_utf8_lossy(&rest[..whole]).into_owned();
                rest.drain(..whole);
                self.receive(Said::Text(text), hear).await?;
            }
        }
    }
}
