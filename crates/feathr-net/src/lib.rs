//! HTTP fetching for Feathr.
//!
//! [`Fetcher`] wraps a pooled HTTP/1.1 + HTTP/2 client and enforces the
//! limits a headless browser needs when pointed at untrusted pages: only
//! `http`/`https`, bounded redirects, a total timeout and a maximum body size
//! that is checked while streaming (an oversized body is never buffered).

use std::time::{Duration, Instant};

use url::Url;

/// Default `User-Agent` header.
pub const DEFAULT_USER_AGENT: &str = concat!("Feathr/", env!("CARGO_PKG_VERSION"));

/// Content types Feathr accepts as documents.
const DOCUMENT_TYPES: &[&str] = &["text/html", "application/xhtml+xml", "text/plain"];

/// Limits and identity used for every request.
#[derive(Debug, Clone)]
pub struct FetchConfig {
    /// `User-Agent` header sent with every request.
    pub user_agent: String,
    /// Total time allowed for one request, including the body.
    pub timeout: Duration,
    /// Time allowed to establish a connection.
    pub connect_timeout: Duration,
    /// Largest accepted response body, in bytes.
    pub max_body_bytes: usize,
    /// Largest number of redirects followed.
    pub max_redirects: usize,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_body_bytes: 10 * 1024 * 1024,
            max_redirects: 10,
        }
    }
}

/// Errors produced while fetching a document.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// Only `http` and `https` URLs can be fetched.
    #[error("unsupported URL scheme `{0}` (only http and https are allowed)")]
    UnsupportedScheme(String),
    /// The request did not finish within the configured timeout.
    #[error("request timed out")]
    Timeout,
    /// The body exceeded [`FetchConfig::max_body_bytes`].
    #[error("response body exceeds the {limit} byte limit")]
    TooLarge {
        /// The configured limit.
        limit: usize,
    },
    /// The response is not an HTML (or plain-text) document.
    #[error("response is not a document (content-type `{0}`)")]
    NotADocument(String),
    /// Connection, TLS, redirect or protocol failure.
    #[error("request failed: {0}")]
    Http(#[source] reqwest::Error),
}

impl From<reqwest::Error> for FetchError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            Self::Http(err)
        }
    }
}

/// A fetched document.
#[derive(Debug, Clone)]
pub struct Response {
    /// URL after redirects.
    pub url: Url,
    /// HTTP status code.
    pub status: u16,
    /// The `Content-Type` header, if any.
    pub content_type: Option<String>,
    /// Body decoded as UTF-8 (invalid sequences replaced).
    pub body: String,
    /// Body size in bytes as received (after content decoding).
    pub bytes: usize,
    /// Wall-clock time for the whole request.
    pub elapsed: Duration,
}

/// A reusable, connection-pooling HTTP client. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Fetcher {
    client: reqwest::Client,
    max_body_bytes: usize,
}

impl Fetcher {
    /// Builds a fetcher with the given limits.
    pub fn new(config: &FetchConfig) -> Result<Self, FetchError> {
        let client = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            .timeout(config.timeout)
            .connect_timeout(config.connect_timeout)
            .redirect(reqwest::redirect::Policy::limited(config.max_redirects))
            .build()?;
        Ok(Self {
            client,
            max_body_bytes: config.max_body_bytes,
        })
    }

    /// Fetches a document with `GET`.
    ///
    /// Non-2xx responses are returned (with their status) rather than treated
    /// as errors, like a browser would render an error page.
    pub async fn get(&self, url: &Url) -> Result<Response, FetchError> {
        self.fetch(url, true).await
    }

    /// Fetches a subresource (script, JSON, text) with `GET`. Same limits as
    /// [`Fetcher::get`], but any content type is accepted.
    pub async fn get_resource(&self, url: &Url) -> Result<Response, FetchError> {
        self.fetch(url, false).await
    }

    async fn fetch(&self, url: &Url, document_only: bool) -> Result<Response, FetchError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(FetchError::UnsupportedScheme(url.scheme().to_owned()));
        }
        let started = Instant::now();
        let mut response = self.client.get(url.clone()).send().await?;

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if document_only && let Some(ct) = &content_type {
            let mime = ct
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !DOCUMENT_TYPES.contains(&mime.as_str()) {
                return Err(FetchError::NotADocument(ct.clone()));
            }
        }
        if response
            .content_length()
            .is_some_and(|len| len as usize > self.max_body_bytes)
        {
            return Err(FetchError::TooLarge {
                limit: self.max_body_bytes,
            });
        }

        let status = response.status().as_u16();
        let final_url = response.url().clone();
        let mut body = Vec::with_capacity(
            response
                .content_length()
                .map_or(64 * 1024, |l| l as usize)
                .min(self.max_body_bytes),
        );
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > self.max_body_bytes {
                return Err(FetchError::TooLarge {
                    limit: self.max_body_bytes,
                });
            }
            body.extend_from_slice(&chunk);
        }

        let bytes = body.len();
        let body = match String::from_utf8(body) {
            Ok(text) => text,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        };
        Ok(Response {
            url: final_url,
            status,
            content_type,
            body,
            bytes,
            elapsed: started.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use feathr_testkit::FixtureServer;

    fn fetcher() -> Fetcher {
        Fetcher::new(&FetchConfig::default()).unwrap()
    }

    #[tokio::test]
    async fn fetches_html() {
        let server = FixtureServer::start().await;
        let res = fetcher().get(&server.url("/article")).await.unwrap();
        assert_eq!(res.status, 200);
        assert!(res.body.contains("Feathr fixture"));
        assert_eq!(res.bytes, res.body.len());
        assert!(res.content_type.unwrap().starts_with("text/html"));
    }

    #[tokio::test]
    async fn follows_redirects() {
        let server = FixtureServer::start().await;
        let res = fetcher().get(&server.url("/redirect")).await.unwrap();
        assert_eq!(res.url.path(), "/article");
    }

    #[tokio::test]
    async fn error_statuses_are_returned_not_raised() {
        let server = FixtureServer::start().await;
        let res = fetcher().get(&server.url("/status/404")).await.unwrap();
        assert_eq!(res.status, 404);
    }

    #[tokio::test]
    async fn rejects_non_http_schemes() {
        let err = fetcher()
            .get(&Url::parse("file:///etc/passwd").unwrap())
            .await
            .unwrap_err();
        assert!(matches!(err, FetchError::UnsupportedScheme(s) if s == "file"));
    }

    #[tokio::test]
    async fn rejects_non_documents() {
        let server = FixtureServer::start().await;
        let err = fetcher().get(&server.url("/image.png")).await.unwrap_err();
        assert!(matches!(err, FetchError::NotADocument(_)));
    }

    #[tokio::test]
    async fn resources_accept_any_content_type() {
        let server = FixtureServer::start().await;
        let res = fetcher()
            .get_resource(&server.url("/image.png"))
            .await
            .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.bytes, 4);
    }

    #[tokio::test]
    async fn enforces_body_limit() {
        let server = FixtureServer::start().await;
        let small = Fetcher::new(&FetchConfig {
            max_body_bytes: 1024,
            ..Default::default()
        })
        .unwrap();
        let err = small.get(&server.url("/big")).await.unwrap_err();
        assert!(matches!(err, FetchError::TooLarge { limit: 1024 }));
    }

    #[tokio::test]
    async fn enforces_timeout() {
        let server = FixtureServer::start().await;
        let quick = Fetcher::new(&FetchConfig {
            timeout: Duration::from_millis(200),
            ..Default::default()
        })
        .unwrap();
        let err = quick.get(&server.url("/slow")).await.unwrap_err();
        assert!(matches!(err, FetchError::Timeout), "got {err:?}");
    }
}
