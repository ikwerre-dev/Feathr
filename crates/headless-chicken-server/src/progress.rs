//! Answers that say what is happening while a page loads: one JSON object per
//! line, `{"stage": …}` for each step and `{"result": …}` or `{"error": …}`
//! at the end.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::HeaderMap;
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use headless_chicken::{Browser, Error, Stage};
use http_body::Frame;
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::ApiError;

const NDJSON: &str = "application/x-ndjson";

/// Whether the client asked for progress.
pub(crate) fn wanted(headers: &HeaderMap) -> bool {
    headers
        .get(ACCEPT)
        .and_then(|accept| accept.to_str().ok())
        .is_some_and(|accept| accept.split([',', ';']).any(|kind| kind.trim() == NDJSON))
}

/// Runs `work` with a browser that reports its progress. The work belongs to
/// the response: when the client leaves, both are dropped.
pub(crate) fn respond<T: Serialize, F>(
    browser: &Browser,
    work: impl FnOnce(Browser) -> F,
) -> Response
where
    F: Future<Output = Result<T, Error>> + Send + 'static,
{
    let (sender, stages) = mpsc::unbounded_channel();
    let work = work(browser.with_progress(move |stage| {
        // Fails when the client has left.
        let _ = sender.send(stage);
    }));
    let lines = Lines {
        stages,
        work: Some(Box::pin(async move {
            match work.await {
                Ok(result) => line(&json!({ "result": result })),
                Err(err) => line(&json!({ "error": ApiError::from(err).body })),
            }
        })),
    };
    let headers = [(CONTENT_TYPE, NDJSON), (CACHE_CONTROL, "no-store")];
    (headers, Body::new(lines)).into_response()
}

fn line(value: &serde_json::Value) -> Bytes {
    format!("{value}\n").into()
}

struct Lines {
    stages: mpsc::UnboundedReceiver<Stage>,
    /// Gone once its line is sent.
    work: Option<Pin<Box<dyn Future<Output = Bytes> + Send>>>,
}

impl http_body::Body for Lines {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        let Some(work) = &mut this.work else {
            return Poll::Ready(None);
        };
        // Work first: it is what reports the stages. Those it passed on the
        // way still go out before its result.
        let done = work.as_mut().poll(cx);
        if let Poll::Ready(Some(stage)) = this.stages.poll_recv(cx) {
            if let Poll::Ready(last) = done {
                this.work = Some(Box::pin(std::future::ready(last)));
            }
            return Poll::Ready(Some(Ok(Frame::data(line(&json!({ "stage": stage }))))));
        }
        match done {
            Poll::Ready(last) => {
                this.work = None;
                Poll::Ready(Some(Ok(Frame::data(last))))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}
