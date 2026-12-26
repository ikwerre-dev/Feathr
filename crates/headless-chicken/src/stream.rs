//! Live view: a page kept running in real time, with a picture every tick.

use std::time::{Duration, Instant};

use headless_chicken_js::{Wait, WaitUntil};
use headless_chicken_net::FetchError;
use headless_chicken_render::{RenderError, RenderOptions};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::browser::Browser;
use crate::session::{Session, Step, StepError, StepResult};

/// Shortest time between frames, in milliseconds.
pub const MIN_INTERVAL_MS: u64 = 200;
/// Longest time between frames, in milliseconds.
pub const MAX_INTERVAL_MS: u64 = 60_000;
/// Longest a stream may run, in milliseconds.
pub const MAX_STREAM_MS: u64 = 600_000;

/// Settings of a live view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamOptions {
    /// Time between frames, in milliseconds.
    pub interval_ms: u64,
    /// How long to stream, in milliseconds.
    pub duration_ms: u64,
    /// Skip files from well-known ad and tracking hosts; `None` uses the
    /// browser default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_trackers: Option<bool>,
    /// Size, scale and full-page settings.
    #[serde(flatten)]
    pub render: RenderOptions,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            interval_ms: 1000,
            duration_ms: 60_000,
            block_trackers: None,
            render: RenderOptions::default(),
        }
    }
}

/// One picture of a live page.
#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    /// The PNG.
    #[serde(skip)]
    pub png: Vec<u8>,
    /// Counts up from 1.
    pub number: u64,
    /// False when the picture is the same as the previous frame's.
    pub changed: bool,
    /// Time since the stream started, in milliseconds.
    pub at_ms: f64,
    /// URL of the page.
    pub url: String,
    /// Title of the page.
    pub title: Option<String>,
}

/// A live view started by [`Browser::stream`]. Dropping it ends the page.
#[derive(Debug)]
pub struct PageStream {
    session: Session,
    options: StreamOptions,
    started: Instant,
    number: u64,
    last: Option<blake3::Hash>,
}

impl Browser {
    /// Opens `url` and keeps it running in real time. The first frame shows
    /// the page as soon as it has loaded; later ones follow its timers,
    /// animations and requests.
    pub async fn stream(&self, url: &str, options: &StreamOptions) -> Result<PageStream, Error> {
        let in_range = (MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&options.interval_ms)
            && options.duration_ms <= MAX_STREAM_MS;
        if !in_range {
            return Err(Error::InvalidRequest(format!(
                "interval_ms must be {MIN_INTERVAL_MS} to {MAX_INTERVAL_MS} and duration_ms at most {MAX_STREAM_MS}"
            )));
        }
        let scale = options.render.scale.clamp(0.25, 4.0);
        let vw = (options.render.width as f32 * scale).round() as u32;
        let vh = (options.render.height as f32 * scale).round() as u32;
        if vw == 0 || vh == 0 || vw > 16_384 || vh > options.render.max_height.min(16_384) {
            return Err(Error::Render(RenderError::InvalidSize {
                width: vw,
                height: vh,
            }));
        }
        let started = Instant::now();
        let session = self
            .with_view(&options.render)
            .with_trackers_blocked(options.block_trackers)
            .session()?;
        let opened = session
            .step(Step::Goto {
                url: url.to_owned(),
                wait: Wait {
                    wait_until: WaitUntil::Load,
                    ..Wait::default()
                },
            })
            .await;
        check(opened)?;
        Ok(PageStream {
            session,
            options: options.clone(),
            started,
            number: 0,
            last: None,
        })
    }
}

impl PageStream {
    /// Waits for the next tick and returns its frame, or `None` once the
    /// stream has run for its duration. A page that takes longer than the
    /// interval to draw gets fewer frames, not a backlog.
    pub async fn next(&mut self) -> Option<Result<Frame, Error>> {
        if self.number > 0 {
            let interval = Duration::from_millis(self.options.interval_ms);
            if self.started.elapsed() + interval > Duration::from_millis(self.options.duration_ms) {
                return None;
            }
            tokio::time::sleep(interval).await;
            let advance = Step::Wait {
                wait: Wait {
                    wait_ms: Some(self.options.interval_ms),
                    ..Wait::default()
                },
            };
            if let Err(err) = check(self.session.step(advance).await) {
                return Some(Err(err));
            }
        }
        Some(self.shoot().await)
    }

    async fn shoot(&mut self) -> Result<Frame, Error> {
        let shot = Step::Screenshot {
            render: self.options.render.clone(),
            path: None,
        };
        let result = check(self.session.step(shot).await)?;
        let png = result.png.unwrap_or_default();
        let hash = blake3::hash(&png);
        self.number += 1;
        Ok(Frame {
            changed: self.last.replace(hash) != Some(hash),
            number: self.number,
            at_ms: crate::browser::ms(self.started.elapsed()),
            url: result.url,
            title: result.title,
            png,
        })
    }
}

fn check(result: StepResult) -> Result<StepResult, Error> {
    match result.error {
        None => Ok(result),
        Some(StepError { code, message }) => Err(match code.as_str() {
            "invalid_url" => Error::InvalidUrl {
                url: result.url,
                reason: message,
            },
            "unsupported_scheme" => Error::Fetch(FetchError::UnsupportedScheme(message)),
            "blocked_port" => Error::InvalidRequest(message),
            "private_address" => Error::Fetch(FetchError::PrivateAddress),
            "timeout" => Error::Fetch(FetchError::Timeout),
            "not_a_document" => Error::Fetch(FetchError::NotADocument(message)),
            "fetch_failed" => Error::Fetch(FetchError::Http(message)),
            "invalid_size" => Error::InvalidRequest(message),
            _ => Error::Session(message),
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::BrowserConfig;
    use headless_chicken_testkit::FixtureServer;

    fn options(interval_ms: u64, duration_ms: u64) -> StreamOptions {
        StreamOptions {
            interval_ms,
            duration_ms,
            block_trackers: None,
            render: RenderOptions {
                width: 200,
                height: 120,
                ..Default::default()
            },
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn frames_follow_the_page_and_then_stop() {
        let server = FixtureServer::start().await;
        let browser = Browser::new(BrowserConfig::default()).unwrap();
        let url = server.url("/ticker");
        let mut stream = browser
            .stream(url.as_str(), &options(200, 1500))
            .await
            .unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = stream.next().await {
            frames.push(frame.unwrap());
        }
        assert!(frames.len() >= 3, "{} frames", frames.len());
        assert!(frames[0].changed && frames[1].changed);
        // The page stops after two ticks, so the picture does too.
        assert!(!frames.last().unwrap().changed);
        assert_eq!(frames.last().unwrap().title.as_deref(), Some("Tick 2"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bad_settings_and_urls_are_refused() {
        let browser = Browser::new(BrowserConfig::default()).unwrap();
        for (url, options, expected) in [
            ("http://127.0.0.1:1/", options(1, 1000), "invalid_request"),
            (
                "http://127.0.0.1:1/",
                options(500, MAX_STREAM_MS + 1),
                "invalid_request",
            ),
            ("nope", options(500, 1000), "invalid_url"),
            (
                "file:///etc/passwd",
                options(500, 1000),
                "unsupported_scheme",
            ),
            (
                "http://127.0.0.1:1/",
                StreamOptions {
                    interval_ms: 500,
                    duration_ms: 1000,
                    block_trackers: None,
                    render: RenderOptions {
                        width: 0,
                        ..Default::default()
                    },
                },
                "invalid_size",
            ),
        ] {
            let err = browser.stream(url, &options).await.unwrap_err();
            assert_eq!(err.code(), expected, "{url}: {err}");
        }
    }
}
