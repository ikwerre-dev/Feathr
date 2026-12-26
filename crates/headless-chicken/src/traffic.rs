//! Watching and changing what a page loads.
//!
//! A [`Traffic`] hears of every file a page asks for before it is requested,
//! and may change the request, answer it itself or refuse it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use headless_chicken_js::PageRequest;
use headless_chicken_net::{Call, CookieJar, Credentials, FetchError, Fetcher, RawResponse};
use url::Url;

/// What a file is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A script.
    Script,
    /// A style sheet.
    Stylesheet,
    /// A picture.
    Image,
    /// A font.
    Font,
    /// Something a script asked for.
    Fetch,
    /// Anything else.
    Other,
}

impl FileKind {
    /// What the end of an address says, for files a page needs to be drawn.
    pub(crate) fn of(url: &Url) -> Self {
        let name = url.path().to_ascii_lowercase();
        match name.rsplit_once('.').map_or("", |(_, ending)| ending) {
            "css" => Self::Stylesheet,
            "woff" | "woff2" | "ttf" | "otf" => Self::Font,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "ico" | "bmp" => Self::Image,
            "js" | "mjs" => Self::Script,
            _ => Self::Other,
        }
    }
}

/// A request a page is about to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    /// Where it goes.
    pub url: Url,
    /// The method, in upper case.
    pub method: String,
    /// Headers a script set, or a [`Traffic`] wants sent.
    pub headers: Vec<(String, String)>,
    /// What it sends.
    pub body: Option<Vec<u8>>,
    /// What it is for.
    pub kind: FileKind,
}

/// What to do with a [`FileRequest`].
#[derive(Debug)]
pub enum Decision {
    /// Make it, maybe changed.
    Send(FileRequest),
    /// Use this answer instead.
    Answer(RawResponse),
    /// Let it fail for this reason.
    Refuse(String),
}

/// What a [`Traffic`] gives back once it has made up its mind.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Hears of everything a page loads besides its document.
pub trait Traffic: Send + Sync {
    /// Called before a request. The number is given back with the answer.
    fn asked(&self, request: FileRequest) -> Later<'_, (u64, Decision)>;

    /// Called with the answer. Returning headers repeats the request once
    /// with them, for servers that want a password.
    fn answered<'a>(
        &'a self,
        id: u64,
        answer: &'a Result<RawResponse, FetchError>,
    ) -> Later<'a, Option<Vec<(String, String)>>>;
}

/// A fetcher and whoever watches it.
#[derive(Clone)]
pub(crate) struct Line {
    pub(crate) fetcher: Fetcher,
    traffic: Option<Arc<dyn Traffic>>,
}

impl From<Fetcher> for Line {
    fn from(fetcher: Fetcher) -> Self {
        Self {
            fetcher,
            traffic: None,
        }
    }
}

impl Line {
    pub(crate) fn watched(fetcher: Fetcher, traffic: Option<Arc<dyn Traffic>>) -> Self {
        Self { fetcher, traffic }
    }

    pub(crate) fn with_budget(&self, limit: usize) -> Self {
        Self {
            fetcher: self.fetcher.with_budget(limit),
            traffic: self.traffic.clone(),
        }
    }

    /// Loads a file with a plain `GET`. Without a kind, the address tells.
    pub(crate) async fn get(
        &self,
        url: &Url,
        kind: Option<FileKind>,
    ) -> Result<RawResponse, FetchError> {
        let Some(traffic) = &self.traffic else {
            return self.fetcher.get_bytes(url).await;
        };
        let request = FileRequest {
            url: url.clone(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            kind: kind.unwrap_or_else(|| FileKind::of(url)),
        };
        self.watch(traffic, request, |fetcher, request| async move {
            fetcher.get_bytes(&request.url).await
        })
        .await
    }

    /// Makes a request of a script on `page`.
    pub(crate) async fn call(
        &self,
        page: &Url,
        request: PageRequest,
        jar: &CookieJar,
    ) -> Result<RawResponse, FetchError> {
        let credentials = match request.credentials {
            headless_chicken_js::Credentials::Omit => Credentials::Omit,
            headless_chicken_js::Credentials::SameOrigin => Credentials::SameOrigin,
            headless_chicken_js::Credentials::Include => Credentials::Include,
        };
        let send = |fetcher: Fetcher, request: FileRequest| async move {
            fetcher
                .call(Call {
                    page,
                    url: &request.url,
                    method: &request.method,
                    headers: &request.headers,
                    body: request.body,
                    credentials,
                    jar: Some(jar),
                })
                .await
        };
        let request = FileRequest {
            url: request.url,
            method: request.method,
            headers: request.headers,
            body: request.body,
            kind: FileKind::Fetch,
        };
        match &self.traffic {
            Some(traffic) => self.watch(traffic, request, send).await,
            None => send(self.fetcher.clone(), request).await,
        }
    }

    async fn watch<F: Future<Output = Result<RawResponse, FetchError>>>(
        &self,
        traffic: &Arc<dyn Traffic>,
        request: FileRequest,
        send: impl Fn(Fetcher, FileRequest) -> F,
    ) -> Result<RawResponse, FetchError> {
        let set = request.headers.clone();
        let (id, decision) = traffic.asked(request).await;
        let request = match decision {
            Decision::Send(request) => request,
            Decision::Answer(answer) => {
                let answer = Ok(answer);
                traffic.answered(id, &answer).await;
                return answer;
            }
            Decision::Refuse(reason) => {
                let answer = Err(FetchError::Http(reason));
                traffic.answered(id, &answer).await;
                return answer;
            }
        };
        let answer = async {
            // Changed headers are not the page's, so no site has to allow
            // them. The page's own go on as before.
            let fetcher = if request.headers == set {
                self.fetcher.clone()
            } else {
                self.fetcher.with_headers(&request.headers)?
            };
            let request = FileRequest {
                headers: set.clone(),
                ..request.clone()
            };
            let answer = send(fetcher.clone(), request.clone()).await;
            Ok((fetcher, answer))
        }
        .await;
        let (fetcher, answer) = match answer {
            Ok(sent) => sent,
            Err(err) => (self.fetcher.clone(), Err(err)),
        };
        let Some(more) = traffic.answered(id, &answer).await else {
            return answer;
        };
        let request = FileRequest {
            headers: set,
            ..request
        };
        let answer = match fetcher.with_headers(&more) {
            Ok(fetcher) => send(fetcher, request).await,
            Err(err) => Err(err),
        };
        traffic.answered(id, &answer).await;
        answer
    }
}
