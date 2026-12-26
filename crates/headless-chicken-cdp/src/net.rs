//! What a page loads: events about it, interception, and its document.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use headless_chicken::{
    Decision, FetchError, FileKind, FileRequest, Later, PageVisit, RawResponse, TabOptions, Traffic,
};
use http::StatusCode;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use url::Url;

use crate::CdpError;
use crate::hub::{Hub, Target, lock, new_id};

/// Bodies kept for `Network.getResponseBody`, in bytes for each page.
const MOST_KEPT: usize = 32 * 1024 * 1024;
/// Most bodies kept, however small.
const MOST_BODIES: usize = 2000;
/// Longest chain of redirects, as in browsers.
const MOST_REDIRECTS: usize = 20;

type Headers = Vec<(String, String)>;

/// The network side of a page, shared between its thread, its requests and
/// clients.
#[derive(Default)]
pub(crate) struct Network {
    /// Requests waiting for a client, with the session to decide.
    pub(crate) paused: HashMap<String, (u64, oneshot::Sender<Verdict>)>,
    /// Headers a client wants with every request.
    pub(crate) headers: Headers,
    pub(crate) offline: bool,
    kept: VecDeque<Kept>,
    kept_bytes: usize,
}

struct Kept {
    request: String,
    sent: Option<Vec<u8>>,
    body: Option<Vec<u8>>,
}

impl Kept {
    fn size(&self) -> usize {
        let len = |b: &Option<Vec<u8>>| b.as_ref().map_or(0, Vec::len);
        len(&self.sent) + len(&self.body)
    }
}

impl Network {
    fn keep(&mut self, request: &str, change: impl FnOnce(&mut Kept)) {
        let old = self.kept.iter().position(|k| k.request == request);
        let mut kept = old.and_then(|at| self.kept.remove(at)).unwrap_or(Kept {
            request: request.to_owned(),
            sent: None,
            body: None,
        });
        self.kept_bytes -= kept.size();
        change(&mut kept);
        if kept.size() > MOST_KEPT {
            return;
        }
        self.kept_bytes += kept.size();
        self.kept.push_back(kept);
        while self.kept_bytes > MOST_KEPT || self.kept.len() > MOST_BODIES {
            let Some(oldest) = self.kept.pop_front() else {
                break;
            };
            self.kept_bytes -= oldest.size();
        }
    }

    fn kept(&self, request: &str) -> Option<&Kept> {
        self.kept.iter().find(|k| k.request == request)
    }

    pub(crate) fn body(&self, request: &str) -> Result<Value, CdpError> {
        let body = self.kept(request).and_then(|k| k.body.as_ref());
        let body =
            body.ok_or_else(|| CdpError::failed("No resource with given identifier found"))?;
        Ok(match std::str::from_utf8(body) {
            Ok(text) => json!({ "body": text, "base64Encoded": false }),
            Err(_) => json!({ "body": BASE64_STANDARD.encode(body), "base64Encoded": true }),
        })
    }

    pub(crate) fn sent(&self, request: &str) -> Result<Value, CdpError> {
        let sent = self.kept(request).and_then(|k| k.sent.as_ref());
        let sent =
            sent.ok_or_else(|| CdpError::failed("No post data available for the request"))?;
        Ok(json!({ "postData": String::from_utf8_lossy(sent) }))
    }
}

/// What a client decided about a request.
pub(crate) enum Verdict {
    Go {
        url: Option<String>,
        method: Option<String>,
        headers: Option<Headers>,
        body: Option<Vec<u8>>,
    },
    Answer {
        status: u16,
        headers: Headers,
        body: Vec<u8>,
    },
    Fail(String),
    /// Name and password, if there are any.
    Login(Option<(String, String)>),
}

impl Verdict {
    const UNCHANGED: Self = Self::Go {
        url: None,
        method: None,
        headers: None,
        body: None,
    };

    pub(crate) fn read(method: &str, params: &Value) -> Result<Self, CdpError> {
        let bad = |what: &str| CdpError::InvalidParams(what.to_owned());
        let text = |name: &str| params[name].as_str().map(str::to_owned);
        let decoded = |name: &str| {
            let Some(data) = params[name].as_str() else {
                return Ok(None);
            };
            let bytes = BASE64_STANDARD.decode(data);
            bytes
                .map(Some)
                .map_err(|_| bad(&format!("{name}: base64 expected")))
        };
        let headers = |name: &str| -> Result<Option<Headers>, CdpError> {
            let Some(list) = params[name].as_array() else {
                return Ok(None);
            };
            let mut headers = Vec::new();
            for header in list.iter().take(1000) {
                let (Some(name), Some(value)) = (header["name"].as_str(), header["value"].as_str())
                else {
                    return Err(bad("headers: name and value expected"));
                };
                let valid = http::HeaderName::from_bytes(name.as_bytes()).is_ok()
                    && http::HeaderValue::from_str(value).is_ok();
                if !valid {
                    return Err(bad("Unsafe header"));
                }
                headers.push((name.to_owned(), value.to_owned()));
            }
            Ok(Some(headers))
        };
        Ok(match method {
            "Fetch.continueRequest" => {
                let url = text("url");
                if url.as_ref().is_some_and(|url| Url::parse(url).is_err()) {
                    return Err(bad("url: valid address expected"));
                }
                Self::Go {
                    url,
                    method: text("method"),
                    headers: headers("headers")?,
                    body: decoded("postData")?,
                }
            }
            "Fetch.fulfillRequest" => {
                let status = params["responseCode"].as_u64().unwrap_or(0);
                let status = u16::try_from(status)
                    .ok()
                    .filter(|s| (100..=999).contains(s));
                Self::Answer {
                    status: status.ok_or_else(|| bad("Invalid http status code or phrase"))?,
                    headers: headers("responseHeaders")?.unwrap_or_default(),
                    body: decoded("body")?.unwrap_or_default(),
                }
            }
            "Fetch.failRequest" => {
                // "TimedOut" is `net::ERR_TIMED_OUT`.
                let mut name = String::from("net::ERR");
                for c in text("errorReason").unwrap_or_default().chars().take(50) {
                    if c.is_ascii_uppercase() {
                        name.push('_');
                    }
                    if c.is_ascii_alphanumeric() {
                        name.push(c.to_ascii_uppercase());
                    }
                }
                Self::Fail(name)
            }
            "Fetch.continueWithAuth" => {
                let answer = &params["authChallengeResponse"];
                let field = |name: &str| answer[name].as_str().unwrap_or_default().to_owned();
                let given = answer["response"] == "ProvideCredentials";
                Self::Login(given.then(|| (field("username"), field("password"))))
            }
            _ => Self::UNCHANGED,
        })
    }
}

/// The words Chrome has for why a request failed.
fn failure(err: &FetchError) -> String {
    let name = match err {
        FetchError::Timeout => "TIMED_OUT",
        FetchError::PrivateAddress => "BLOCKED_BY_PRIVATE_NETWORK_ACCESS_CHECKS",
        FetchError::BlockedPort(_) => "UNSAFE_PORT",
        FetchError::Tracker => "BLOCKED_BY_CLIENT",
        FetchError::UnsupportedScheme(_) => "UNKNOWN_URL_SCHEME",
        FetchError::Tls(_) => "SSL_PROTOCOL_ERROR",
        FetchError::Http(text) => {
            // Decided here or by a client.
            if text.starts_with("net::ERR_") {
                return text.clone();
            }
            let text = text.to_ascii_lowercase();
            let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
            if has(&["refused"]) && !has(&["cors", "allow"]) {
                "CONNECTION_REFUSED"
            } else if has(&["dns", "lookup", "resolve", "nodename"]) {
                "NAME_NOT_RESOLVED"
            } else if has(&["certificate"]) {
                "CERT_AUTHORITY_INVALID"
            } else if has(&["redirect"]) {
                "TOO_MANY_REDIRECTS"
            } else if has(&["reset"]) {
                "CONNECTION_RESET"
            } else {
                "FAILED"
            }
        }
        _ => "FAILED",
    };
    format!("net::ERR_{name}")
}

fn map(headers: &[(String, String)]) -> Value {
    let mut all = serde_json::Map::new();
    for (name, value) in headers {
        match all.get_mut(name) {
            Some(Value::String(old)) => {
                old.push('\n');
                old.push_str(value);
            }
            _ => {
                all.insert(name.clone(), value.as_str().into());
            }
        }
    }
    Value::Object(all)
}

/// The type of a file without its parameters.
fn mime(answer: &RawResponse) -> String {
    let kind = answer.content_type.as_deref().unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default();
    kind.trim().to_ascii_lowercase()
}

fn response(answer: &RawResponse, url: &Url) -> Value {
    let charset = answer
        .content_type
        .as_deref()
        .and_then(|kind| kind.split_once("charset="));
    json!({
        "url": url.as_str(),
        "status": answer.status,
        "statusText": StatusCode::from_u16(answer.status).ok().and_then(|s| s.canonical_reason()).unwrap_or_default(),
        "headers": map(&answer.headers),
        "mimeType": mime(answer),
        "charset": charset.map_or("", |(_, charset)| charset.trim_matches(['"', ' '])),
        "connectionReused": false,
        "connectionId": 0,
        "fromDiskCache": answer.from_cache,
        "fromServiceWorker": false,
        "fromPrefetchCache": false,
        "encodedDataLength": answer.body.len(),
        "responseTime": Hub::wall_time() * 1000.0,
        "protocol": "http/1.1",
        "securityState": if url.scheme() == "https" { "secure" } else { "neutral" },
    })
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value.as_str())
}

/// A request of a page, from the first event about it to the last.
#[derive(Clone)]
struct Asked {
    id: String,
    request: FileRequest,
    /// As the protocol calls it.
    kind: &'static str,
    /// The answer that sent it here.
    redirect: Option<Value>,
}

/// Tells clients about requests of one document and lets them decide.
#[derive(Clone)]
pub(crate) struct Watch {
    hub: Arc<Hub>,
    target: Arc<Target>,
    /// Names the document.
    loader: String,
    document: String,
    user_agent: String,
    /// Headers every request of the page has anyway.
    usual: Headers,
    open: Arc<Open>,
}

/// Requests on their way. True once a password was tried.
#[derive(Default)]
struct Open {
    last: AtomicU64,
    asked: std::sync::Mutex<HashMap<u64, (Asked, bool)>>,
}

impl Watch {
    pub(crate) fn new(
        hub: Arc<Hub>,
        target: Arc<Target>,
        loader: String,
        document: String,
        options: &TabOptions,
    ) -> Self {
        let named = || hub.browser.user_agent();
        Self {
            user_agent: options.user_agent.clone().unwrap_or_else(named),
            usual: options.headers.clone(),
            open: Arc::default(),
            hub,
            target,
            loader,
            document,
        }
    }

    fn emit(&self, method: &str, params: &Value) {
        self.hub.emit(&self.target, method, &params.to_string());
    }

    fn describe(&self, request: &FileRequest) -> Value {
        let mut headers = vec![("User-Agent".to_owned(), self.user_agent.clone())];
        headers.extend(self.usual.iter().chain(&request.headers).cloned());
        let mut url = request.url.clone();
        url.set_fragment(None);
        let mut described = json!({
            "url": url.as_str(),
            "method": request.method,
            "headers": {},
            "mixedContentType": "none",
            "initialPriority": "High",
            "referrerPolicy": "strict-origin-when-cross-origin",
        });
        let mut shown = serde_json::Map::new();
        for (name, value) in headers {
            shown.insert(name, value.into());
        }
        described["headers"] = Value::Object(shown);
        if let Some(hash) = request.url.fragment() {
            described["urlFragment"] = format!("#{hash}").into();
        }
        if let Some(body) = &request.body {
            described["hasPostData"] = true.into();
            // Clients ask for a larger one.
            if body.len() <= 64 * 1024 {
                described["postData"] = String::from_utf8_lossy(body).into();
                described["postDataEntries"] = json!([{ "bytes": BASE64_STANDARD.encode(body) }]);
            }
        }
        described
    }

    /// Announces a request and hears what clients want done with it.
    async fn ask(&self, asked: &mut Asked) -> Verdict {
        let described = self.describe(&asked.request);
        let frame = &self.target.id;
        let mut event = json!({
            "requestId": asked.id,
            "loaderId": self.loader,
            "documentURL": self.document,
            "request": described,
            "timestamp": self.hub.now(),
            "wallTime": Hub::wall_time(),
            "initiator": { "type": if asked.kind == "Document" { "other" } else { "script" } },
            "redirectHasExtraInfo": false,
            "type": asked.kind,
            "frameId": frame,
            "hasUserGesture": false,
        });
        if let Some(redirect) = asked.redirect.take() {
            event["redirectResponse"] = redirect;
        }
        self.emit("Network.requestWillBeSent", &event);
        let offline = {
            let mut network = lock(&self.target.network);
            if let Some(body) = &asked.request.body {
                network.keep(&asked.id, |kept| kept.sent = Some(body.clone()));
            }
            network.offline
        };
        if offline {
            return Verdict::Fail("net::ERR_INTERNET_DISCONNECTED".to_owned());
        }
        let url = described["url"].as_str().unwrap_or_default();
        let paused = self.hub.pause(&self.target, url, asked.kind, false, |id| {
            json!({
                "requestId": id,
                "request": described,
                "frameId": frame,
                "resourceType": asked.kind,
                "networkId": asked.id,
            })
        });
        match paused {
            // Whoever wanted to decide and left lets it go on.
            Some(verdict) => verdict.await.unwrap_or(Verdict::UNCHANGED),
            None => Verdict::UNCHANGED,
        }
    }

    /// Asks clients for a password, if the server wants one.
    async fn login(&self, asked: &Asked, answer: &RawResponse) -> Option<Headers> {
        let challenge = header(&answer.headers, "www-authenticate")?;
        if answer.status != 401 {
            return None;
        }
        let (scheme, rest) = challenge.split_once(' ').unwrap_or((challenge, ""));
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let realm = rest
            .split_once("realm=\"")
            .and_then(|(_, r)| r.split('"').next());
        let url = &asked.request.url;
        let verdict = self
            .hub
            .pause(&self.target, url.as_str(), asked.kind, true, |id| {
                json!({
                    "requestId": id,
                    "request": self.describe(&asked.request),
                    "frameId": self.target.id,
                    "resourceType": asked.kind,
                    "authChallenge": {
                        "source": "Server",
                        "origin": url.origin().ascii_serialization(),
                        "scheme": "basic",
                        "realm": realm.unwrap_or_default(),
                    },
                })
            })?;
        let Ok(Verdict::Login(Some((name, password)))) = verdict.await else {
            return None;
        };
        let pair = BASE64_STANDARD.encode(format!("{name}:{password}"));
        Some(vec![("authorization".to_owned(), format!("Basic {pair}"))])
    }

    fn answered(&self, asked: &Asked, answer: &RawResponse) {
        let now = self.hub.now();
        self.emit(
            "Network.responseReceived",
            &json!({
                "requestId": asked.id,
                "loaderId": self.loader,
                "timestamp": now,
                "type": asked.kind,
                "response": response(answer, &asked.request.url),
                "hasExtraInfo": false,
                "frameId": self.target.id,
            }),
        );
        // Only for clients that heard of the request.
        if self.hub.hears(&self.target, "Network") {
            let body = answer.body.clone();
            lock(&self.target.network).keep(&asked.id, |kept| kept.body = Some(body));
        }
        self.emit(
            "Network.loadingFinished",
            &json!({ "requestId": asked.id, "timestamp": now, "encodedDataLength": answer.body.len() }),
        );
    }

    fn failed(&self, asked: &Asked, reason: &str) {
        self.gave_up(&asked.id, asked.kind, reason, false);
    }

    /// Tells that a request will not be answered.
    pub(crate) fn gave_up(&self, id: &str, kind: &str, reason: &str, canceled: bool) {
        self.emit(
            "Network.loadingFailed",
            &json!({
                "requestId": id,
                "timestamp": self.hub.now(),
                "type": kind,
                "errorText": reason,
                "canceled": canceled,
            }),
        );
    }

    /// Loads a document, following redirects. The request has the name of
    /// the document, which tells clients that it is one.
    pub(crate) async fn document(
        &self,
        mut request: FileRequest,
        referrer: Option<Url>,
        options: &TabOptions,
    ) -> Result<(Url, RawResponse), String> {
        let mut redirect = None;
        for _ in 0..=MOST_REDIRECTS {
            if !matches!(request.url.scheme(), "http" | "https") {
                return Err("net::ERR_UNKNOWN_URL_SCHEME".to_owned());
            }
            let mut asked = Asked {
                id: self.loader.clone(),
                request: request.clone(),
                kind: "Document",
                redirect: redirect.take(),
            };
            let answer = match self.ask(&mut asked).await {
                Verdict::Fail(reason) => {
                    self.failed(&asked, &reason);
                    return Err(reason);
                }
                Verdict::Answer {
                    status,
                    headers,
                    body,
                } => made(&request.url, status, headers, body),
                Verdict::Go {
                    url,
                    method,
                    headers,
                    body,
                } => {
                    let url = url
                        .and_then(|url| Url::parse(&url).ok())
                        .unwrap_or_else(|| request.url.clone());
                    let method = method.unwrap_or_else(|| request.method.clone());
                    let mut headers = headers.unwrap_or_else(|| request.headers.clone());
                    // The client's own come with the options.
                    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("user-agent"));
                    let body = body.or_else(|| request.body.clone());
                    let visit = async |headers: &Headers| {
                        let visit = PageVisit {
                            url: &url,
                            method: &method,
                            headers,
                            body: body.clone(),
                            jar: None,
                            referrer: referrer.as_ref(),
                        };
                        self.hub.browser.visit(options, visit).await
                    };
                    let mut answer = visit(&headers).await;
                    if let Ok(first) = &answer
                        && let Some(login) = self.login(&asked, first).await
                    {
                        headers.extend(login);
                        answer = visit(&headers).await;
                    }
                    match answer {
                        Ok(answer) => answer,
                        Err(err) => {
                            let reason = match &err {
                                headless_chicken::Error::Fetch(err) => failure(err),
                                _ => "net::ERR_FAILED".to_owned(),
                            };
                            tracing::debug!("{}: {err}", request.url);
                            self.failed(&asked, &reason);
                            return Err(reason);
                        }
                    }
                }
                Verdict::Login(_) => return Err("net::ERR_FAILED".to_owned()),
            };
            let next = matches!(answer.status, 301 | 302 | 303 | 307 | 308)
                .then(|| header(&answer.headers, "location"))
                .flatten()
                .and_then(|to| request.url.join(to).ok());
            let Some(mut next) = next else {
                self.answered(&asked, &answer);
                return Ok((request.url, answer));
            };
            if next.fragment().is_none() {
                next.set_fragment(request.url.fragment());
            }
            redirect = Some(response(&answer, &request.url));
            // Only these two repeat the request as it was.
            let repeats = matches!(answer.status, 307 | 308);
            if !repeats && request.method != "HEAD" {
                request.method = "GET".to_owned();
                request.body = None;
            }
            request.url = next;
        }
        self.gave_up(
            &self.loader,
            "Document",
            "net::ERR_TOO_MANY_REDIRECTS",
            false,
        );
        Err("net::ERR_TOO_MANY_REDIRECTS".to_owned())
    }
}

/// An answer a client wrote.
fn made(url: &Url, status: u16, headers: Headers, body: Vec<u8>) -> RawResponse {
    let headers: Headers = headers
        .into_iter()
        .map(|(n, v)| (n.to_ascii_lowercase(), v))
        .collect();
    RawResponse {
        url: url.clone(),
        status,
        content_type: header(&headers, "content-type").map(str::to_owned),
        headers,
        body,
        elapsed: Duration::ZERO,
        from_cache: false,
    }
}

impl Traffic for Watch {
    fn asked(&self, mut request: FileRequest) -> Later<'_, (u64, Decision)> {
        Box::pin(async move {
            let number = self.open.last.fetch_add(1, Ordering::Relaxed);
            // Files written in the page itself are not requests.
            if !matches!(request.url.scheme(), "http" | "https") {
                return (number, Decision::Send(request));
            }
            let kind = match request.kind {
                FileKind::Script => "Script",
                FileKind::Stylesheet => "Stylesheet",
                FileKind::Image => "Image",
                FileKind::Font => "Font",
                FileKind::Fetch => "Fetch",
                FileKind::Other => "Other",
            };
            let mut asked = Asked {
                id: new_id(),
                request: request.clone(),
                kind,
                redirect: None,
            };
            let verdict = self.ask(&mut asked).await;
            lock(&self.open.asked).insert(number, (asked, false));
            let decision = match verdict {
                Verdict::Fail(reason) => Decision::Refuse(reason),
                Verdict::Answer {
                    status,
                    headers,
                    body,
                } => Decision::Answer(made(&request.url, status, headers, body)),
                Verdict::Go {
                    url,
                    method,
                    headers,
                    body,
                } => {
                    if let Some(url) = url.and_then(|url| Url::parse(&url).ok()) {
                        request.url = url;
                    }
                    if let Some(method) = method {
                        request.method = method;
                    }
                    if let Some(headers) = headers {
                        request.headers = headers;
                    }
                    if body.is_some() {
                        request.body = body;
                    }
                    // Set after the page was opened, so it lacks them.
                    for (name, value) in &lock(&self.target.network).headers {
                        let has = |list: &Headers| {
                            list.iter()
                                .any(|(n, v)| n.eq_ignore_ascii_case(name) && v == value)
                        };
                        if !has(&self.usual) && !has(&request.headers) {
                            request.headers.push((name.clone(), value.clone()));
                        }
                    }
                    Decision::Send(request)
                }
                Verdict::Login(_) => Decision::Send(request),
            };
            (number, decision)
        })
    }

    fn answered<'a>(
        &'a self,
        number: u64,
        answer: &'a Result<RawResponse, FetchError>,
    ) -> Later<'a, Option<Headers>> {
        Box::pin(async move {
            let (asked, tried) = lock(&self.open.asked).remove(&number)?;
            if let Ok(answer) = answer
                && !tried
                && let Some(login) = self.login(&asked, answer).await
            {
                lock(&self.open.asked).insert(number, (asked, true));
                return Some(login);
            }
            match answer {
                Ok(answer) => Self::answered(self, &asked, answer),
                Err(err) => self.failed(&asked, &failure(err)),
            }
            None
        })
    }
}

/// What a page shows for an answer. `None` is a download or no content.
pub(crate) fn shown(url: &Url, answer: RawResponse) -> Option<String> {
    let attached = header(&answer.headers, "content-disposition").is_some_and(|how| {
        how.trim_start()
            .to_ascii_lowercase()
            .starts_with("attachment")
    });
    if attached || matches!(answer.status, 204 | 205) {
        return None;
    }
    let kind = mime(&answer);
    let is_html = match kind.as_str() {
        "" => answer.body.trim_ascii_start().starts_with(b"<") || answer.body.is_empty(),
        kind => matches!(kind, "text/html" | "application/xhtml+xml"),
    };
    if is_html {
        return Some(answer.into_text().body);
    }
    if kind.starts_with("image/") {
        let src = escape(url.as_str());
        return Some(format!(
            r#"<!DOCTYPE html><html><body style="margin: 0"><img src="{src}"></body></html>"#
        ));
    }
    let is_text = kind.is_empty()
        || kind.starts_with("text/")
        || kind.ends_with("json")
        || kind.ends_with("xml")
        || kind.ends_with("javascript");
    is_text.then(|| plain(&answer.into_text().body))
}

/// A page showing text as it is.
pub(crate) fn plain(text: &str) -> String {
    let text = escape(text);
    format!(
        r#"<html><head><meta name="color-scheme" content="light dark"></head><body><pre style="word-wrap: break-word; white-space: pre-wrap;">{text}</pre></body></html>"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn old_bodies_make_room_for_new_ones() {
        let mut network = Network::default();
        for id in ["a", "b", "c"] {
            network.keep(id, |kept| kept.body = Some(vec![b'x'; MOST_KEPT / 2]));
        }
        assert!(network.body("a").is_err());
        assert!(network.body("b").is_ok() && network.body("c").is_ok());
        network.keep("d", |kept| kept.body = Some(vec![0; MOST_KEPT + 1]));
        assert!(network.body("d").is_err());
        assert!(network.body("c").is_ok());
    }

    #[test]
    fn reasons_have_the_names_chrome_uses() {
        let read =
            |reason: &str| Verdict::read("Fetch.failRequest", &json!({ "errorReason": reason }));
        assert!(matches!(read("TimedOut"), Ok(Verdict::Fail(r)) if r == "net::ERR_TIMED_OUT"));
        assert!(
            matches!(read("BlockedByClient"), Ok(Verdict::Fail(r)) if r == "net::ERR_BLOCKED_BY_CLIENT")
        );
        let bad = json!({ "responseHeaders": [{ "name": "a", "value": "b\r\nc: d" }], "responseCode": 200 });
        assert!(Verdict::read("Fetch.fulfillRequest", &bad).is_err());
    }

    #[test]
    fn answers_are_shown_by_their_type() {
        let url = Url::parse("http://a.example/x").unwrap();
        let answer = |kind: &str, body: &str| {
            let headers = vec![("Content-Type".to_owned(), kind.to_owned())];
            shown(&url, made(&url, 200, headers, body.into()))
        };
        assert_eq!(answer("text/html", "<b>").unwrap(), "<b>");
        assert!(
            answer("application/json", "[\"<b>\"]")
                .unwrap()
                .contains("&lt;b>")
        );
        assert!(
            answer("image/png", "")
                .unwrap()
                .contains("<img src=\"http://a.example/x\">")
        );
        assert!(answer("application/zip", "").is_none());
    }
}
