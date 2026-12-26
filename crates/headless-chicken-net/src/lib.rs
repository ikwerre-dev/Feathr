//! HTTP fetching for Headless Chicken.
//!
//! [`Fetcher`] is a pooled HTTP/1.1 + HTTP/2 client built directly on hyper
//! and rustls. It enforces the limits a headless browser needs when pointed
//! at untrusted pages: only `http`/`https`, bounded redirects, connect and
//! total timeouts, and a maximum body size that is checked while streaming
//! and again while decompressing (so compression bombs are rejected).
//!
//! TLS uses the `aws-lc-rs` provider with Mozilla's bundled root certificates.
//! Not touching the OS trust store keeps process start fast (no system
//! security frameworks are loaded) and behaviour identical everywhere.

mod cache;
mod cookies;
mod dial;
mod gate;
mod guard;
mod live;
mod trackers;

pub use live::{Connection, Said};

pub use cookies::{Cookie, CookieJar, MAX_COOKIE_BYTES, MAX_COOKIES, SameSite};

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{
    ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, COOKIE,
    IF_MODIFIED_SINCE, IF_NONE_MATCH, LOCATION, ORIGIN, PROXY_AUTHORIZATION, REFERER, SET_COOKIE,
    USER_AGENT,
};
use http::{HeaderValue, Method, Request, StatusCode, Version};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{HttpConnector, capture_connection};
use hyper_util::rt::{TokioExecutor, TokioTimer};
use url::Url;

use dial::{Dial, Proxy};

/// Default `User-Agent` header.
pub const DEFAULT_USER_AGENT: &str = concat!("HeadlessChicken/", env!("CARGO_PKG_VERSION"));

/// The default user agent of [`Fetcher::mobile`]. Sites that have a separate
/// phone version look for `Mobile` or `Android`.
pub const MOBILE_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Linux; Android 14; Mobile) HeadlessChicken/",
    env!("CARGO_PKG_VERSION")
);

/// Content types Headless Chicken accepts as documents.
const DOCUMENT_TYPES: &[&str] = &["text/html", "application/xhtml+xml", "text/plain"];

const DOCUMENT_ACCEPT: &str = "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8";

/// Limits and identity used for every request.
#[derive(Debug, Clone)]
pub struct FetchConfig {
    /// `User-Agent` header sent with every request.
    pub user_agent: String,
    /// Total time allowed for one request, including redirects and the body.
    pub timeout: Duration,
    /// Time allowed to establish a connection.
    pub connect_timeout: Duration,
    /// Largest accepted response body in bytes, before and after decompression.
    pub max_body_bytes: usize,
    /// Largest number of redirects followed.
    pub max_redirects: usize,
    /// In-memory HTTP cache budget in bytes; 0 disables caching.
    pub cache_bytes: usize,
    /// Refuse to connect to private, loopback, link-local and other
    /// non-public addresses, by name, by number or through a redirect. For
    /// servers that open URLs for people outside the network. Cannot be
    /// combined with [`FetchConfig::proxy`], which looks up names itself.
    pub block_private: bool,
    /// Send requests through this proxy: `http://`, `https://` or
    /// `socks5://`, with `name:password@` if it asks for one. Requests to
    /// this computer stay direct.
    pub proxy: Option<String>,
    /// Hosts, with their subdomains, that are reached without the proxy,
    /// separated by commas.
    pub no_proxy: String,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_body_bytes: 10 * 1024 * 1024,
            max_redirects: 10,
            cache_bytes: 32 * 1024 * 1024,
            block_private: false,
            proxy: None,
            no_proxy: String::new(),
        }
    }
}

/// Errors produced while fetching a document.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// Only `http` and `https` URLs can be fetched.
    #[error("unsupported URL scheme `{0}` (only http and https are allowed)")]
    UnsupportedScheme(String),
    /// The address is not on the public internet and
    /// [`FetchConfig::block_private`] is set.
    #[error("this address is on a private network, which is off limits here")]
    PrivateAddress,
    /// The port belongs to another kind of service, such as email.
    #[error("port {0} is not used by websites and is off limits, as in any browser")]
    BlockedPort(u16),
    /// The host only serves ads or watches visitors, and this client was
    /// told to skip those.
    #[error("skipped, as this host serves ads or tracks visitors")]
    Tracker,
    /// The request did not finish within the configured timeout.
    #[error("request timed out")]
    Timeout,
    /// The body exceeded [`FetchConfig::max_body_bytes`].
    #[error("response body exceeds the {limit} byte limit")]
    TooLarge {
        /// The configured limit.
        limit: usize,
    },
    /// The page's downloads together exceeded [`Fetcher::with_budget`].
    #[error("the page downloads more than {limit} bytes in total")]
    OverBudget {
        /// The page's allowance.
        limit: usize,
    },
    /// The response is not an HTML (or plain-text) document.
    #[error("response is not a document (content-type `{0}`)")]
    NotADocument(String),
    /// The proxy cannot be used.
    #[error("invalid proxy: {0}")]
    Proxy(String),
    /// The TLS configuration could not be built.
    #[error("TLS setup failed: {0}")]
    Tls(String),
    /// Connection, TLS, redirect, decoding or protocol failure.
    #[error("request failed: {0}")]
    Http(String),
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
    /// Body size in bytes after content decoding.
    pub bytes: usize,
    /// Wall-clock time for the whole request.
    pub elapsed: Duration,
    /// True when served from the HTTP cache (fresh or revalidated with a 304).
    pub from_cache: bool,
}

/// A fetched resource as raw bytes (images, fonts, binary data).
#[derive(Debug, Clone)]
pub struct RawResponse {
    /// URL after redirects.
    pub url: Url,
    /// HTTP status code.
    pub status: u16,
    /// The `Content-Type` header, if any.
    pub content_type: Option<String>,
    /// Every header the server sent, with lower-case names. Empty when the
    /// response came from the HTTP cache.
    pub headers: Vec<(String, String)>,
    /// Body after content decoding.
    pub body: Vec<u8>,
    /// Wall-clock time for the whole request.
    pub elapsed: Duration,
    /// True when served from the HTTP cache (fresh or revalidated with a 304).
    pub from_cache: bool,
}

impl RawResponse {
    /// Decodes the body as UTF-8, replacing invalid sequences.
    pub fn into_text(self) -> Response {
        let bytes = self.body.len();
        let body = match String::from_utf8(self.body) {
            Ok(text) => text,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        };
        Response {
            url: self.url,
            status: self.status,
            content_type: self.content_type,
            body,
            bytes,
            elapsed: self.elapsed,
            from_cache: self.from_cache,
        }
    }
}

/// A reusable, connection-pooling HTTP client. Cheap to clone.
#[derive(Clone)]
pub struct Fetcher {
    client: Client<HttpsConnector<Dial>, Full<Bytes>>,
    /// For WebSockets, which need HTTP/1.1.
    connector: HttpsConnector<Dial>,
    proxy: Option<Arc<Proxy>>,
    user_agent: HeaderValue,
    config: Arc<FetchConfig>,
    cache: Option<Arc<cache::HttpCache>>,
    gate: Arc<gate::Gate>,
    mobile: bool,
    /// Headers sent with everything; see [`Fetcher::with_headers`].
    always: Arc<http::HeaderMap>,
    skip_trackers: bool,
    /// Bytes this client and its clones may still receive; see
    /// [`Fetcher::with_budget`].
    budget: Option<Arc<Budget>>,
}

/// A download allowance shared by the requests of one page.
struct Budget {
    limit: usize,
    left: AtomicUsize,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn tls_config() -> Result<rustls::ClientConfig, FetchError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| FetchError::Tls(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// How often HTTP/2 connections in use are checked, and how long the answer
/// may take. A connection can die without a word, for example when a network
/// drops it; requests would then wait for their whole timeout.
const PING: Duration = Duration::from_secs(3);

/// Whether an error means that the connection stopped answering.
fn went_silent(err: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(err), |e| e.source()).any(|e| {
        e.downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_timeout)
    })
}

impl Fetcher {
    /// Builds a fetcher with the given limits.
    pub fn new(config: &FetchConfig) -> Result<Self, FetchError> {
        Self::with_tls(config, tls_config()?, PING)
    }

    fn with_tls(
        config: &FetchConfig,
        tls: rustls::ClientConfig,
        ping: Duration,
    ) -> Result<Self, FetchError> {
        let mut http = HttpConnector::new_with_resolver(guard::Resolver::new(config.block_private));
        http.enforce_http(false);
        http.set_nodelay(true);
        http.set_connect_timeout(Some(config.connect_timeout));
        let proxy = match &config.proxy {
            Some(_) if config.block_private => {
                return Err(FetchError::Proxy(
                    "private addresses cannot be blocked behind a proxy".into(),
                ));
            }
            Some(url) => Some(Arc::new(Proxy::new(url, &config.no_proxy)?)),
            None => None,
        };
        let reach = || {
            let reach = hyper_rustls::HttpsConnectorBuilder::new()
                .with_tls_config(tls.clone())
                .https_or_http()
                .enable_http1()
                .wrap_connector(http.clone());
            proxy.clone().map(|proxy| (proxy, reach))
        };
        let connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls.clone())
            .https_or_http()
            .enable_http1()
            .wrap_connector(Dial::new(http.clone(), reach(), true));
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls.clone())
            .https_or_http()
            .enable_http1()
            .enable_http2()
            .wrap_connector(Dial::new(http.clone(), reach(), false));
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .timer(TokioTimer::new())
            .http2_keep_alive_interval(ping)
            .http2_keep_alive_timeout(ping)
            .build(https);
        let user_agent = HeaderValue::from_str(&config.user_agent)
            .map_err(|_| FetchError::Http("user agent contains invalid characters".into()))?;
        Ok(Self {
            client,
            connector,
            proxy,
            user_agent,
            config: Arc::new(config.clone()),
            cache: (config.cache_bytes > 0)
                .then(|| Arc::new(cache::HttpCache::new(config.cache_bytes))),
            gate: Arc::default(),
            mobile: false,
            always: Arc::default(),
            skip_trackers: false,
            budget: None,
        })
    }

    /// The same client with an allowance of `limit` bytes for everything it
    /// and its clones receive from now on, counted after decompression.
    /// Requests that would exceed it fail with [`FetchError::OverBudget`].
    #[must_use]
    pub fn with_budget(&self, limit: usize) -> Self {
        let mut limited = self.clone();
        limited.budget = Some(Arc::new(Budget {
            limit,
            left: AtomicUsize::new(limit),
        }));
        limited
    }

    fn spend(&self, bytes: usize) -> Result<(), FetchError> {
        let Some(budget) = &self.budget else {
            return Ok(());
        };
        let mut left = budget.left.load(Ordering::Relaxed);
        while let Some(rest) = left.checked_sub(bytes) {
            match budget.left.compare_exchange_weak(
                left,
                rest,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(()),
                Err(now) => left = now,
            }
        }
        Err(FetchError::OverBudget {
            limit: budget.limit,
        })
    }

    /// The same client refusing well-known hosts that only serve ads or
    /// watch visitors, with [`FetchError::Tracker`].
    #[must_use]
    pub fn without_trackers(&self) -> Self {
        let mut quiet = self.clone();
        quiet.skip_trackers = true;
        quiet
    }

    /// The same client introducing itself as a phone, unless the
    /// configuration sets a user agent of its own.
    #[must_use]
    pub fn mobile(&self) -> Self {
        let mut phone = self.clone();
        if self.config.user_agent == DEFAULT_USER_AGENT {
            phone.user_agent = HeaderValue::from_static(MOBILE_USER_AGENT);
            phone.mobile = true;
        }
        phone
    }

    /// The same client sending `headers` with every request, wherever it
    /// goes. They come on top of those set before, and replace its own of the
    /// same name. Fails if a name or value is not allowed in a header.
    /// Answers may depend on these headers, so this client does not use the
    /// HTTP cache.
    pub fn with_headers(&self, headers: &[(String, String)]) -> Result<Self, FetchError> {
        let mut client = self.clone();
        if headers.is_empty() {
            return Ok(client);
        }
        let bad = |name: &str| FetchError::Http(format!("header `{name}` is not valid"));
        let mut always = http::HeaderMap::clone(&self.always);
        for (name, value) in headers {
            let key = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad(name))?;
            // These describe the connection and the body, not the request.
            if matches!(
                key.as_str(),
                "host" | "content-length" | "connection" | "transfer-encoding" | "upgrade"
            ) {
                continue;
            }
            always.insert(key, HeaderValue::from_str(value).map_err(|_| bad(name))?);
        }
        client.always = Arc::new(always);
        client.cache = None;
        Ok(client)
    }

    /// The `User-Agent` this client sends.
    pub fn user_agent(&self) -> &str {
        let set = self.always.get(USER_AGENT).and_then(|v| v.to_str().ok());
        if let Some(set) = set {
            set
        } else if self.mobile {
            MOBILE_USER_AGENT
        } else {
            &self.config.user_agent
        }
    }

    /// Fetches a document with `GET`.
    ///
    /// Non-2xx responses are returned (with their status) rather than treated
    /// as errors, like a browser would render an error page.
    pub async fn get(&self, url: &Url) -> Result<Response, FetchError> {
        self.fetch(url, true, None)
            .await
            .map(RawResponse::into_text)
    }

    /// Fetches a subresource (script, JSON, text) with `GET`. Same limits as
    /// [`Fetcher::get`], but any content type is accepted.
    pub async fn get_resource(&self, url: &Url) -> Result<Response, FetchError> {
        self.fetch(url, false, None)
            .await
            .map(RawResponse::into_text)
    }

    /// Fetches any resource and returns its body as bytes, unmodified.
    pub async fn get_bytes(&self, url: &Url) -> Result<RawResponse, FetchError> {
        self.fetch(url, false, None).await
    }

    /// Like [`Fetcher::get_resource`], sending `headers` too. Responses can
    /// depend on those, so requests with any bypass the HTTP cache. They are
    /// dropped when a redirect leaves the origin.
    pub async fn get_with_headers(
        &self,
        url: &Url,
        headers: &[(String, String)],
    ) -> Result<Response, FetchError> {
        if headers.is_empty() {
            return self.get_resource(url).await;
        }
        let request = Navigation {
            headers,
            ..Navigation::default()
        };
        let raw = self.uncached(url, false, &request).await?;
        Ok(raw.into_text())
    }

    /// Loads a document the way a user's navigation does: `form` (an
    /// `application/x-www-form-urlencoded` body) makes it a `POST`, and
    /// `jar` sends and stores cookies on every hop, redirects included.
    /// `referrer` is the page the navigation started from; it is sent the
    /// way browsers do by default (`strict-origin-when-cross-origin`), and
    /// a form post also sends its `Origin`. CSRF checks rely on both.
    ///
    /// Navigations bypass the HTTP cache in both directions: they carry
    /// cookies and form data, so their responses may be personal.
    pub async fn navigate(
        &self,
        url: &Url,
        form: Option<&str>,
        jar: Option<&CookieJar>,
        referrer: Option<&Url>,
    ) -> Result<Response, FetchError> {
        let request = Navigation {
            method: if form.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            body: form.map(|f| Bytes::copy_from_slice(f.as_bytes())),
            jar,
            referrer,
            ..Navigation::default()
        };
        let raw = self.uncached(url, true, &request).await?;
        Ok(raw.into_text())
    }

    /// Makes one request of a navigation, for callers that show each step:
    /// a redirect is returned as it is, without its body, and any type of
    /// content is accepted. Otherwise like [`Fetcher::navigate`].
    pub async fn visit(&self, visit: Visit<'_>) -> Result<RawResponse, FetchError> {
        let method = Method::from_bytes(visit.method.as_bytes())
            .ok()
            .filter(|m| !matches!(*m, Method::CONNECT | Method::TRACE))
            .ok_or_else(|| FetchError::Http(format!("method `{}` not allowed", visit.method)))?;
        let request = Navigation {
            method,
            body: visit.body.map(Bytes::from),
            jar: visit.jar,
            referrer: visit.referrer,
            headers: visit.headers,
            one_step: true,
            ..Navigation::default()
        };
        self.uncached(visit.url, false, &request).await
    }

    /// Makes a request for a script, as `fetch` and `XMLHttpRequest` do.
    ///
    /// Anything another origin would not get from a plain link or form is
    /// only sent after that origin agreed to it (a CORS preflight), and
    /// cookies of another origin are only used if it allows that.
    pub async fn call(&self, call: Call<'_>) -> Result<RawResponse, FetchError> {
        let method = Method::from_bytes(call.method.as_bytes())
            .ok()
            .filter(|m| !matches!(*m, Method::CONNECT | Method::TRACE))
            .ok_or_else(|| FetchError::Http(format!("method `{}` not allowed", call.method)))?;
        let foreign = call.is_foreign();
        let jar = call.jar.filter(|_| match call.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !foreign,
            Credentials::Include => true,
        });
        let personal = jar.is_some_and(|jar| jar.header_for(call.url).is_some());
        let plain = method == Method::GET && call.headers.is_empty() && !personal;
        if plain && !(foreign && jar.is_some()) {
            return self.fetch(call.url, false, jar).await;
        }
        let unusual = call.unusual_headers();
        let simple = matches!(method, Method::GET | Method::HEAD | Method::POST);
        if foreign && !(simple && unusual.is_empty()) {
            self.preflight(&call, &method, &unusual).await?;
        }
        let request = Navigation {
            method,
            body: call.body.map(Bytes::from),
            jar,
            referrer: None,
            page: Some(call.page),
            headers: call.headers,
            one_step: false,
        };
        let raw = self.uncached(call.url, false, &request).await?;
        if foreign && jar.is_some() {
            let origin = call.page.origin().ascii_serialization();
            let allowed = header(&raw.headers, "access-control-allow-origin") == origin
                && header(&raw.headers, "access-control-allow-credentials") == "true";
            if !allowed {
                return Err(refused("sending cookies"));
            }
        }
        Ok(raw)
    }

    async fn preflight(
        &self,
        call: &Call<'_>,
        method: &Method,
        unusual: &[String],
    ) -> Result<(), FetchError> {
        let mut headers = vec![(
            "access-control-request-method".to_owned(),
            method.to_string(),
        )];
        if !unusual.is_empty() {
            headers.push((
                "access-control-request-headers".to_owned(),
                unusual.join(","),
            ));
        }
        let request = Navigation {
            method: Method::OPTIONS,
            page: Some(call.page),
            headers: &headers,
            ..Navigation::default()
        };
        let answer = self.uncached(call.url, false, &request).await?;
        let get = |name| header(&answer.headers, name);
        let origin = call.page.origin().ascii_serialization();
        if !(200..300).contains(&answer.status)
            || !lists(get("access-control-allow-origin"), &origin)
        {
            return Err(refused("this request"));
        }
        let simple = matches!(*method, Method::GET | Method::HEAD | Method::POST);
        if !simple && !lists(get("access-control-allow-methods"), method.as_str()) {
            return Err(refused(method.as_str()));
        }
        let allowed = get("access-control-allow-headers");
        match unusual.iter().find(|name| !lists(allowed, name)) {
            Some(name) => Err(refused(name)),
            None => Ok(()),
        }
    }

    async fn uncached(
        &self,
        url: &Url,
        document_only: bool,
        request: &Navigation<'_>,
    ) -> Result<RawResponse, FetchError> {
        let started = Instant::now();
        match tokio::time::timeout(
            self.config.timeout,
            self.fetch_inner(url, document_only, None, request),
        )
        .await
        {
            Ok(Ok(Fetched::Full(mut raw, _))) => {
                raw.elapsed = started.elapsed();
                Ok(raw)
            }
            Ok(Ok(Fetched::NotModified(_))) => {
                Err(FetchError::Http("unexpected 304 Not Modified".into()))
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(FetchError::Timeout),
        }
    }

    /// Number of responses currently held in the HTTP cache.
    pub fn cached_responses(&self) -> usize {
        self.cache.as_ref().map_or(0, |c| c.len())
    }

    /// Drops responses from the HTTP cache that were not used for `age`.
    pub fn forget_unused(&self, age: Duration) {
        if let Some(cache) = &self.cache {
            cache.forget_unused(age);
        }
    }

    async fn fetch(
        &self,
        url: &Url,
        document_only: bool,
        jar: Option<&CookieJar>,
    ) -> Result<RawResponse, FetchError> {
        if self.skip_trackers && trackers::is_tracker(url) {
            return Err(FetchError::Tracker);
        }
        let started = Instant::now();
        // Sites may answer phones differently.
        let phone_key = self.mobile.then(|| format!("mobile {url}"));
        let key = phone_key.as_deref().unwrap_or(url.as_str());
        let cached = self.cache.as_ref().and_then(|c| c.get(key));

        if let Some(entry) = cached.as_ref().filter(|e| e.is_fresh()) {
            check_document(document_only, entry.content_type.as_deref())?;
            self.spend(entry.body.len())?;
            return Ok(from_entry(entry, started));
        }
        let validators = cached
            .as_ref()
            .map(|e| (e.etag.clone(), e.last_modified.clone()));

        let result = match tokio::time::timeout(
            self.config.timeout,
            self.fetch_inner(
                url,
                document_only,
                validators,
                &Navigation {
                    jar,
                    ..Navigation::default()
                },
            ),
        )
        .await
        {
            Ok(result) => result?,
            Err(_) => return Err(FetchError::Timeout),
        };
        match result {
            Fetched::NotModified(meta) => match (&self.cache, cached) {
                (Some(cache), Some(entry)) => {
                    cache.revalidated(key, &meta);
                    check_document(document_only, entry.content_type.as_deref())?;
                    self.spend(entry.body.len())?;
                    Ok(from_entry(&entry, started))
                }
                // A 304 without a cached copy: the server ignored our (absent)
                // validators. Treat as an empty response.
                _ => Err(FetchError::Http("unexpected 304 Not Modified".into())),
            },
            Fetched::Full(mut raw, meta) => {
                if raw.status == 200
                    && let Some(cache) = &self.cache
                {
                    cache.store(key, &raw.url, raw.content_type.clone(), &raw.body, &meta);
                }
                raw.elapsed = started.elapsed();
                Ok(raw)
            }
        }
    }

    /// Sends a request; those to one HTTP/2 host share a connection.
    async fn send(
        &self,
        mut request: Request<Full<Bytes>>,
    ) -> Result<hyper::Response<Incoming>, hyper_util::client::legacy::Error> {
        let Some(turn) = self.gate.turn(request.uri()).await else {
            let uri = request.uri().clone();
            let response = self.client.request(request).await?;
            if response.version() == Version::HTTP_2 {
                self.gate.shared(&uri);
            }
            return Ok(response);
        };
        let mut connection = capture_connection(&mut request);
        let response = self.client.request(request);
        tokio::pin!(response);
        let early = tokio::select! {
            biased;
            shared = async {
                let info = connection.wait_for_connection_metadata().await;
                info.as_ref().is_some_and(|c| c.is_negotiated_h2())
            } => {
                turn.connected(shared);
                None
            }
            // Before a connection was reported: usually an error. Others
            // should not queue up to find out the same.
            result = &mut response => {
                turn.connected(false);
                Some(result)
            }
        };
        match early {
            Some(result) => result,
            None => response.await,
        }
    }

    async fn fetch_inner(
        &self,
        url: &Url,
        document_only: bool,
        validators: Option<(Option<String>, Option<String>)>,
        navigation: &Navigation<'_>,
    ) -> Result<Fetched, FetchError> {
        let limit = self.config.max_body_bytes;
        let mut current = url.clone();
        let mut redirects = 0usize;
        // One more try on a new connection, for requests safe to repeat.
        let mut method = navigation.method.clone();
        let mut retry = matches!(method, Method::GET | Method::HEAD);
        let mut payload = navigation.body.clone();
        let site = navigation.page.or(navigation.referrer);
        'request: loop {
            if !matches!(current.scheme(), "http" | "https") {
                return Err(FetchError::UnsupportedScheme(current.scheme().to_owned()));
            }
            if let Some(port) = guard::bad_port(&current) {
                return Err(FetchError::BlockedPort(port));
            }
            if self.skip_trackers && trackers::is_tracker(&current) {
                return Err(FetchError::Tracker);
            }
            if self.config.block_private && guard::names_private_address(&current) {
                return Err(FetchError::PrivateAddress);
            }
            let mut builder = Request::builder()
                .method(method.clone())
                .uri(current.as_str());
            if let Some(pass) = self.proxy.as_ref().and_then(|p| p.authorization(&current)) {
                builder = builder.header(PROXY_AUTHORIZATION, pass);
            }
            if let Some(body) = &payload {
                // An explicit length: over HTTP/2 some servers read an
                // empty body without one.
                builder = builder.header(CONTENT_LENGTH, body.len());
            }
            let typed = |(name, _): &(String, String)| name.eq_ignore_ascii_case("content-type");
            if navigation.page.is_none()
                && payload.is_some()
                && !navigation.headers.iter().any(typed)
            {
                builder = builder.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
            }
            // Other websites get fewer cookies, and the least when it is
            // not the user who goes there.
            let strict = navigation.page.is_some() || payload.is_some();
            if let Some(cookie) = navigation
                .jar
                .and_then(|jar| jar.header_for_navigation(&current, site, strict))
            {
                builder = builder.header(COOKIE, cookie);
            }
            if let Some(from) = site {
                if let Some(referer) = referer_for(from, &current) {
                    builder = builder.header(REFERER, referer);
                }
                let foreign = navigation.page.is_some() && from.origin() != current.origin();
                if foreign || !matches!(method, Method::GET | Method::HEAD) {
                    builder = builder.header(ORIGIN, from.origin().ascii_serialization());
                }
            }
            if redirects == 0
                && let Some((etag, modified)) = &validators
            {
                if let Some(etag) = etag {
                    builder = builder.header(IF_NONE_MATCH, etag.as_str());
                }
                if let Some(modified) = modified {
                    builder = builder.header(IF_MODIFIED_SINCE, modified.as_str());
                }
            }
            let mut accept = if document_only || navigation.one_step {
                DOCUMENT_ACCEPT
            } else {
                "*/*"
            };
            if current.origin() == url.origin() {
                for (name, value) in navigation.headers {
                    if name.eq_ignore_ascii_case("accept") {
                        accept = value;
                    } else {
                        builder = builder.header(name, value);
                    }
                }
            }
            let mut request = builder
                .header(USER_AGENT, self.user_agent.clone())
                .header(ACCEPT, accept)
                .header(ACCEPT_ENCODING, "gzip, deflate, br")
                .body(Full::new(payload.clone().unwrap_or_default()))
                .map_err(|e| FetchError::Http(e.to_string()))?;
            for (name, value) in self.always.iter() {
                request.headers_mut().insert(name.clone(), value.clone());
            }
            let response = match self.send(request).await {
                Ok(response) => response,
                Err(e) if retry && went_silent(&e) => {
                    retry = false;
                    continue;
                }
                Err(e) if guard::was_blocked(&e) => return Err(FetchError::PrivateAddress),
                Err(e) => return Err(FetchError::Http(error_chain(&e))),
            };
            let status = response.status();
            if let Some(jar) = navigation.jar {
                for value in response.headers().get_all(SET_COOKIE) {
                    if let Ok(value) = value.to_str() {
                        jar.store(&current, value);
                    }
                }
            }
            if status == StatusCode::NOT_MODIFIED {
                return Ok(Fetched::NotModified(cache::CacheMeta::from_headers(
                    response.headers(),
                )));
            }

            if navigation.one_step
                && status.is_redirection()
                && response.headers().contains_key(LOCATION)
            {
                let meta = cache::CacheMeta::from_headers(response.headers());
                let raw = RawResponse {
                    url: current,
                    status: status.as_u16(),
                    content_type: None,
                    headers: readable(response.headers()),
                    body: Vec::new(),
                    elapsed: Duration::ZERO,
                    from_cache: false,
                };
                return Ok(Fetched::Full(raw, meta));
            }

            if status.is_redirection()
                && status != StatusCode::NOT_MODIFIED
                && let Some(location) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
            {
                if redirects >= self.config.max_redirects {
                    return Err(FetchError::Http(format!(
                        "too many redirects (limit {})",
                        self.config.max_redirects
                    )));
                }
                redirects += 1;
                // 307 and 308 repeat the request; the others turn a POST
                // into a GET, as browsers do.
                if !matches!(
                    status,
                    StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT
                ) {
                    payload = None;
                    if method != Method::HEAD {
                        method = Method::GET;
                    }
                }
                current = current
                    .join(location)
                    .map_err(|e| FetchError::Http(format!("bad redirect: {e}")))?;
                continue;
            }

            let headers = response.headers();
            let meta = cache::CacheMeta::from_headers(headers);
            let content_type = headers
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            check_document(document_only, content_type.as_deref())?;
            let declared = headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<usize>().ok());
            if declared.is_some_and(|len| len > limit) {
                return Err(FetchError::TooLarge { limit });
            }
            let all = readable(headers);
            let encoding = headers
                .get(CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().to_ascii_lowercase());

            let mut raw = Vec::with_capacity(declared.unwrap_or(64 * 1024).min(1024 * 1024));
            let mut body = response.into_body();
            while let Some(frame) = body.frame().await {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(e) if retry && went_silent(&e) => {
                        retry = false;
                        continue 'request;
                    }
                    Err(e) => return Err(FetchError::Http(error_chain(&e))),
                };
                if let Ok(data) = frame.into_data() {
                    if raw.len() + data.len() > limit {
                        return Err(FetchError::TooLarge { limit });
                    }
                    self.spend(data.len())?;
                    raw.extend_from_slice(&data);
                }
            }

            let received = raw.len();
            let body = decode(raw, encoding.as_deref(), limit)?;
            self.spend(body.len().saturating_sub(received))?;
            return Ok(Fetched::Full(
                RawResponse {
                    url: current,
                    status: status.as_u16(),
                    content_type,
                    headers: all,
                    body,
                    elapsed: Duration::ZERO,
                    from_cache: false,
                },
                meta,
            ));
        }
    }
}

/// What makes a request a user navigation rather than a plain `GET`.
#[derive(Default)]
struct Navigation<'a> {
    method: Method,
    /// A form, or whatever a script sends.
    body: Option<Bytes>,
    jar: Option<&'a CookieJar>,
    referrer: Option<&'a Url>,
    /// The page whose script makes this request.
    page: Option<&'a Url>,
    headers: &'a [(String, String)],
    /// Stop at a redirect.
    one_step: bool,
}

/// One request of a navigation, for [`Fetcher::visit`].
#[derive(Debug)]
pub struct Visit<'a> {
    /// Where to go.
    pub url: &'a Url,
    /// The method, in upper case.
    pub method: &'a str,
    /// Headers for this request only.
    pub headers: &'a [(String, String)],
    /// What to send; a form unless `headers` has a content type.
    pub body: Option<Vec<u8>>,
    /// Where cookies come from and go to.
    pub jar: Option<&'a CookieJar>,
    /// The page the navigation started from.
    pub referrer: Option<&'a Url>,
}

/// Which requests of a script carry cookies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Credentials {
    /// None.
    Omit,
    /// Those to the page's own origin.
    #[default]
    SameOrigin,
    /// All of them. Another origin has to allow it.
    Include,
}

/// A request made by a script on a page, for [`Fetcher::call`].
#[derive(Debug)]
pub struct Call<'a> {
    /// The page the script runs on.
    pub page: &'a Url,
    /// Where the request goes.
    pub url: &'a Url,
    /// The method, in upper case.
    pub method: &'a str,
    /// Headers the script set.
    pub headers: &'a [(String, String)],
    /// What to send.
    pub body: Option<Vec<u8>>,
    /// Which cookies to send.
    pub credentials: Credentials,
    /// Where cookies come from and go to.
    pub jar: Option<&'a CookieJar>,
}

impl Call<'_> {
    fn is_foreign(&self) -> bool {
        self.page.origin() != self.url.origin()
    }

    /// The headers another origin has to agree to first.
    fn unusual_headers(&self) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(name, value)| !is_simple_header(name, value))
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect()
    }
}

/// Headers pages may send anywhere without asking (Fetch standard).
fn is_simple_header(name: &str, value: &str) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" => value.len() <= 128,
        "content-type" => {
            let kind = value.split(';').next().unwrap_or("").trim();
            [
                "application/x-www-form-urlencoded",
                "multipart/form-data",
                "text/plain",
            ]
            .iter()
            .any(|simple| kind.eq_ignore_ascii_case(simple))
        }
        _ => false,
    }
}

/// The headers whose values are text.
fn readable(headers: &http::HeaderMap) -> Vec<(String, String)> {
    let text = |(name, value): (&http::HeaderName, &HeaderValue)| {
        Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
    };
    headers.iter().filter_map(text).collect()
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map_or("", |(_, value)| value.trim())
}

/// Whether a comma-separated header contains `wanted` or `*`.
fn lists(value: &str, wanted: &str) -> bool {
    value
        .split(',')
        .map(str::trim)
        .any(|item| item == "*" || item.eq_ignore_ascii_case(wanted))
}

/// The `Referer` browsers send by default: the full URL (without
/// credentials or fragment) within an origin, only the origin across
/// origins, and nothing from HTTPS to HTTP.
fn referer_for(from: &Url, to: &Url) -> Option<String> {
    if from.scheme() == "https" && to.scheme() != "https" {
        return None;
    }
    if from.origin() == to.origin() {
        let mut url = from.clone();
        url.set_fragment(None);
        // Only fails for URLs that cannot have credentials, which then
        // have none to strip.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        Some(url.into())
    } else {
        Some(format!("{}/", from.origin().ascii_serialization()))
    }
}

fn refused(what: &str) -> FetchError {
    FetchError::Http(format!("the other website does not allow {what} (CORS)"))
}

enum Fetched {
    Full(RawResponse, cache::CacheMeta),
    NotModified(cache::CacheMeta),
}

fn check_document(document_only: bool, content_type: Option<&str>) -> Result<(), FetchError> {
    if document_only && let Some(ct) = content_type {
        let mime = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !DOCUMENT_TYPES.contains(&mime.as_str()) {
            return Err(FetchError::NotADocument(ct.to_owned()));
        }
    }
    Ok(())
}

fn from_entry(entry: &cache::Entry, started: Instant) -> RawResponse {
    RawResponse {
        url: entry.url.clone(),
        status: 200,
        content_type: entry.content_type.clone(),
        headers: Vec::new(),
        body: entry.body.as_ref().clone(),
        elapsed: started.elapsed(),
        from_cache: true,
    }
}

/// Decompresses a body, refusing output larger than `limit`.
fn decode(raw: Vec<u8>, encoding: Option<&str>, limit: usize) -> Result<Vec<u8>, FetchError> {
    let reader: Box<dyn Read + '_> = match encoding {
        None | Some("identity") | Some("") => return Ok(raw),
        Some("gzip") | Some("x-gzip") => Box::new(flate2::read::MultiGzDecoder::new(&raw[..])),
        Some("deflate") => Box::new(flate2::read::ZlibDecoder::new(&raw[..])),
        Some("br") => Box::new(brotli_decompressor::Decompressor::new(&raw[..], 8192)),
        Some(other) => {
            return Err(FetchError::Http(format!(
                "unsupported content-encoding `{other}`"
            )));
        }
    };
    let mut out = Vec::with_capacity(raw.len().saturating_mul(4).min(limit));
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| FetchError::Http(format!("decoding body: {e}")))?;
    if out.len() > limit {
        return Err(FetchError::TooLarge { limit });
    }
    Ok(out)
}

fn error_chain(err: &dyn std::error::Error) -> String {
    let mut message = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use headless_chicken_testkit::FixtureServer;

    fn fetcher() -> Fetcher {
        Fetcher::new(&FetchConfig::default()).unwrap()
    }

    #[tokio::test]
    async fn a_visit_shows_redirects_and_takes_any_content() {
        let server = FixtureServer::start().await;
        let (redirect, items) = (server.url("/redirect"), server.url("/api/items.json"));
        fn visit(url: &Url) -> Visit<'_> {
            Visit {
                url,
                method: "GET",
                headers: &[],
                body: None,
                jar: None,
                referrer: None,
            }
        }
        let step = fetcher().visit(visit(&redirect)).await.unwrap();
        assert_eq!(step.status, 307);
        assert_eq!(header(&step.headers, "location"), "/article");
        let data = fetcher().visit(visit(&items)).await.unwrap();
        assert_eq!(data.status, 200);
    }

    #[tokio::test]
    async fn headers_can_be_sent_with_every_request() {
        let server = FixtureServer::start().await;
        let set = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
        let named = fetcher().with_headers(&set("User-Agent", "Me/1")).unwrap();
        assert_eq!(named.user_agent(), "Me/1");
        let asking = fetcher().with_headers(&set("X-Asked", "always")).unwrap();
        let echoed = asking.get_resource(&server.url("/echo")).await.unwrap();
        assert!(echoed.body.contains("asked=always"), "{}", echoed.body);
        assert!(fetcher().with_headers(&set("a b", "c")).is_err());
        assert!(fetcher().with_headers(&set("a", "c\r\nd: e")).is_err());
    }

    #[tokio::test]
    async fn private_addresses_are_refused_by_name_and_by_number() {
        let server = FixtureServer::start().await;
        let port = server.url("/").port().unwrap();
        let guarded = Fetcher::new(&FetchConfig {
            block_private: true,
            ..Default::default()
        })
        .unwrap();
        for host in [
            "127.0.0.1",
            "localhost",
            "2130706433",
            "0x7f.1",
            "[::ffff:127.0.0.1]",
        ] {
            let url = Url::parse(&format!("http://{host}:{port}/article")).unwrap();
            let err = guarded.get(&url).await.unwrap_err();
            assert!(matches!(err, FetchError::PrivateAddress), "{host}: {err}");
        }
        assert!(fetcher().get(&server.url("/article")).await.is_ok());
    }

    #[tokio::test]
    async fn ports_of_other_services_are_refused() {
        for port in [22, 25, 6667] {
            let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            let err = fetcher().get(&url).await.unwrap_err();
            assert!(matches!(err, FetchError::BlockedPort(p) if p == port));
        }
    }

    #[tokio::test]
    async fn form_posts_follow_303_as_get_and_keep_cookies() {
        let server = FixtureServer::start().await;
        let f = fetcher();
        let jar = CookieJar::new();
        let page = f
            .navigate(
                &server.url("/session"),
                Some("user=ada&pass=secret"),
                Some(&jar),
                None,
            )
            .await
            .unwrap();
        assert_eq!(page.url.path(), "/account");
        assert!(page.body.contains("Welcome, Ada"), "{}", page.body);
        assert_eq!(jar.len(), 1);

        let again = f
            .navigate(&server.url("/account"), None, Some(&jar), None)
            .await
            .unwrap();
        assert!(again.body.contains("Welcome, Ada"));
        let anonymous = f
            .navigate(&server.url("/account"), None, None, None)
            .await
            .unwrap();
        assert_eq!(anonymous.url.path(), "/login");
    }

    #[test]
    fn referers_follow_the_default_policy() {
        let page = Url::parse("https://user:pw@shop.test/cart?id=3#top").unwrap();
        let same = Url::parse("https://shop.test/checkout").unwrap();
        let other = Url::parse("https://pay.test/").unwrap();
        let insecure = Url::parse("http://shop.test/").unwrap();
        assert_eq!(
            referer_for(&page, &same).as_deref(),
            Some("https://shop.test/cart?id=3")
        );
        assert_eq!(
            referer_for(&page, &other).as_deref(),
            Some("https://shop.test/")
        );
        assert_eq!(referer_for(&page, &insecure), None);
    }

    #[tokio::test]
    async fn fetches_html() {
        let server = FixtureServer::start().await;
        let res = fetcher().get(&server.url("/article")).await.unwrap();
        assert_eq!(res.status, 200);
        assert!(res.body.contains("Headless Chicken fixture"));
        assert_eq!(res.bytes, res.body.len());
        assert!(res.content_type.unwrap().starts_with("text/html"));
    }

    #[tokio::test]
    async fn a_budget_covers_everything_a_page_downloads() {
        let server = FixtureServer::start().await;
        let url = server.url("/article");
        let size = fetcher().get_bytes(&url).await.unwrap().body.len();
        let page = fetcher().with_budget(size * 2 + 1);
        for _ in 0..2 {
            page.clone().get_bytes(&url).await.unwrap();
        }
        let err = page.get_bytes(&url).await.unwrap_err();
        assert!(matches!(err, FetchError::OverBudget { .. }), "{err}");
        // Files from the cache count too.
        let cached = server.url("/cache/fresh");
        let size = fetcher().get_bytes(&cached).await.unwrap().body.len();
        let page = fetcher().with_budget(size);
        page.get_bytes(&cached).await.unwrap();
        assert!(page.get_bytes(&cached).await.is_err());
        assert!(page.with_budget(size).get_bytes(&cached).await.is_ok());
    }

    #[tokio::test]
    async fn follows_redirects() {
        let server = FixtureServer::start().await;
        let res = fetcher().get(&server.url("/redirect")).await.unwrap();
        assert_eq!(res.url.path(), "/article");
    }

    #[tokio::test]
    async fn limits_redirects() {
        let server = FixtureServer::start().await;
        let strict = Fetcher::new(&FetchConfig {
            max_redirects: 0,
            ..Default::default()
        })
        .unwrap();
        let err = strict.get(&server.url("/redirect")).await.unwrap_err();
        assert!(err.to_string().contains("too many redirects"), "{err}");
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
    async fn fresh_responses_are_served_from_cache() {
        let server = FixtureServer::start().await;
        let f = fetcher();
        let first = f.get(&server.url("/cache/fresh")).await.unwrap();
        let second = f.get(&server.url("/cache/fresh")).await.unwrap();
        assert!(!first.from_cache);
        assert!(second.from_cache);
        assert_eq!(first.body, second.body);
        assert_eq!(server.hits("fresh"), 1);
    }

    #[tokio::test]
    async fn stale_responses_are_revalidated_with_etag() {
        let server = FixtureServer::start().await;
        let f = fetcher();
        f.get(&server.url("/cache/etag")).await.unwrap();
        let again = f.get(&server.url("/cache/etag")).await.unwrap();
        assert!(again.from_cache, "a 304 reuses the stored body");
        assert!(again.body.contains("etag fixture"));
        assert_eq!(server.hits("etag"), 2);
        assert_eq!(server.hits("etag-304"), 1);
    }

    #[tokio::test]
    async fn no_store_is_never_cached() {
        let server = FixtureServer::start().await;
        let f = fetcher();
        f.get(&server.url("/cache/no-store")).await.unwrap();
        let again = f.get(&server.url("/cache/no-store")).await.unwrap();
        assert!(!again.from_cache);
        assert_eq!(server.hits("no-store"), 2);
        assert_eq!(f.cached_responses(), 0);
    }

    #[tokio::test]
    async fn caching_can_be_disabled() {
        let server = FixtureServer::start().await;
        let f = Fetcher::new(&FetchConfig {
            cache_bytes: 0,
            ..Default::default()
        })
        .unwrap();
        f.get(&server.url("/cache/fresh")).await.unwrap();
        f.get(&server.url("/cache/fresh")).await.unwrap();
        assert_eq!(server.hits("fresh"), 2);
    }

    #[tokio::test]
    async fn bytes_are_returned_unmodified() {
        let server = FixtureServer::start().await;
        let res = fetcher()
            .get_bytes(&server.url("/image.png"))
            .await
            .unwrap();
        assert_eq!(res.body, vec![0x89, b'P', b'N', b'G']);
    }

    #[tokio::test]
    async fn decodes_gzip_and_brotli() {
        let server = FixtureServer::start().await;
        for path in ["/gzip", "/brotli"] {
            let res = fetcher().get(&server.url(path)).await.unwrap();
            assert!(
                res.body.contains("compressed fixture"),
                "{path}: {}",
                res.body
            );
        }
    }

    #[tokio::test]
    async fn rejects_compression_bombs() {
        let server = FixtureServer::start().await;
        let small = Fetcher::new(&FetchConfig {
            max_body_bytes: 64 * 1024,
            ..Default::default()
        })
        .unwrap();
        let err = small.get(&server.url("/gzip-bomb")).await.unwrap_err();
        assert!(matches!(err, FetchError::TooLarge { .. }), "{err:?}");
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

    /// An HTTPS server that speaks `protocol`, and a fetcher that trusts it.
    /// Returns its port and how many connections it has accepted.
    /// The first `silent` connections never answer anything.
    async fn https_server(protocol: &str, silent: usize) -> (Fetcher, u16, Arc<AtomicUsize>) {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = cert.cert.der().clone();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut server = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key.into())
            .unwrap();
        server.alpn_protocols = vec![protocol.as_bytes().to_vec()];
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let silent = accepted.fetch_add(1, Ordering::Relaxed) < silent;
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let tls = acceptor.accept(tcp).await.unwrap();
                    if silent {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                    let service = hyper::service::service_fn(|_| async {
                        // Long enough for all requests to be under way.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok::<_, std::convert::Infallible>(hyper::Response::new(Full::new(
                            Bytes::from_static(b"ok"),
                        )))
                    });
                    hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                        .await
                        .ok();
                });
            }
        });
        let ping = Duration::from_millis(300);
        let fetcher = Fetcher::with_tls(&FetchConfig::default(), client, ping).unwrap();
        (fetcher, port, connections)
    }

    /// Fetches 20 files at once; returns how long that took.
    async fn fetch_twenty(fetcher: &Fetcher, port: u16) -> Duration {
        let started = Instant::now();
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..20 {
            let fetcher = fetcher.clone();
            let url = Url::parse(&format!("https://localhost:{port}/{i}")).unwrap();
            tasks.spawn(async move { fetcher.get_bytes(&url).await });
        }
        while let Some(result) = tasks.join_next().await {
            assert_eq!(result.unwrap().unwrap().body, b"ok");
        }
        started.elapsed()
    }

    #[tokio::test]
    async fn requests_to_an_http2_host_share_one_connection() {
        let (fetcher, port, connections) = https_server("h2", 0).await;
        let took = fetch_twenty(&fetcher, port).await;
        assert_eq!(connections.load(Ordering::Relaxed), 1);
        assert!(took < Duration::from_secs(1), "one after another: {took:?}");
    }

    #[tokio::test]
    async fn requests_to_an_http1_host_still_run_at_once() {
        let (fetcher, port, connections) = https_server("http/1.1", 0).await;
        let took = fetch_twenty(&fetcher, port).await;
        assert!(connections.load(Ordering::Relaxed) > 1);
        assert!(took < Duration::from_secs(1), "one after another: {took:?}");
    }

    #[tokio::test]
    async fn a_host_that_was_unreachable_is_shared_once_it_answers() {
        let (fetcher, port, connections) = https_server("h2", 0).await;
        let uri = format!("https://localhost:{port}/").parse().unwrap();
        fetcher.gate.turn(&uri).await.unwrap().connected(false);
        assert!(fetcher.gate.turn(&uri).await.is_none());
        let url = Url::parse(&uri.to_string()).unwrap();
        fetcher.get_bytes(&url).await.unwrap();
        fetch_twenty(&fetcher, port).await;
        assert_eq!(connections.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_stalled_connection_does_not_hold_up_the_others() {
        let (fetcher, port, _) = https_server("h2", 0).await;
        let uri = format!("https://localhost:{port}/").parse().unwrap();
        let _stalled = fetcher.gate.turn(&uri).await.unwrap();
        let took = fetch_twenty(&fetcher, port).await;
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    #[tokio::test]
    async fn requests_on_a_dead_connection_move_to_a_new_one() {
        let (fetcher, port, connections) = https_server("h2", 1).await;
        let took = fetch_twenty(&fetcher, port).await;
        assert!(connections.load(Ordering::Relaxed) > 1);
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
}
