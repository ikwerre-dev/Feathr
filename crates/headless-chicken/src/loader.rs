//! Loads what pages ask for: scripts, `fetch` calls, stylesheets, images.

use std::collections::HashMap;
use std::time::Duration;

use headless_chicken_dom::{Document, Limits};
use headless_chicken_js::{JsConfig, PageRequest, PageResponse, ResourceLoader};
use headless_chicken_net::{FetchError, Fetcher, RawResponse};
use tokio::runtime::Handle;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use url::Url;

use crate::stop::Stop;

/// Most downloads started ahead of time for one page.
const MAX_PRELOADS: usize = 96;

/// Most bytes one page may download besides its HTML: scripts, `fetch`
/// answers, stylesheets, images and fonts together.
const MAX_PAGE_BYTES: usize = 64 * 1024 * 1024;

/// What the renderer gets to draw. It works recursively (512 is also how
/// deep Chromium nests elements when parsing) and needs a few KB for every
/// node, so a page far beyond any real one is drawn as far as this goes.
const DRAWN: Limits = Limits {
    depth: 512,
    nodes: 150_000,
    text: 1024 * 1024,
};

/// Downloads started before anything asked for them, so files the page is
/// known to need arrive in parallel. Dropping it cancels the rest.
pub(crate) struct Preloads {
    fetcher: Fetcher,
    runtime: Handle,
    tasks: HashMap<String, JoinHandle<Result<RawResponse, FetchError>>>,
}

impl Preloads {
    pub(crate) fn new(fetcher: Fetcher, runtime: Handle) -> Self {
        Self {
            fetcher: fetcher.with_budget(MAX_PAGE_BYTES),
            runtime,
            tasks: HashMap::new(),
        }
    }

    pub(crate) fn start(&mut self, urls: impl IntoIterator<Item = Url>) {
        for url in urls {
            if self.tasks.len() >= MAX_PRELOADS {
                return;
            }
            if !matches!(url.scheme(), "http" | "https") || self.tasks.contains_key(url.as_str()) {
                continue;
            }
            let fetcher = self.fetcher.clone();
            let key = url.to_string();
            let task = self
                .runtime
                .spawn(async move { fetcher.get_bytes(&url).await });
            self.tasks.insert(key, task);
        }
    }

    /// The download of `url`: the one already started, or a new one.
    fn take(&mut self, url: &Url) -> JoinHandle<Result<RawResponse, FetchError>> {
        self.tasks.remove(url.as_str()).unwrap_or_else(|| {
            let (fetcher, url) = (self.fetcher.clone(), url.clone());
            self.runtime
                .spawn(async move { fetcher.get_bytes(&url).await })
        })
    }
}

impl Drop for Preloads {
    fn drop(&mut self) {
        for task in self.tasks.values() {
            task.abort();
        }
    }
}

/// Files a render of the page will need: stylesheets, images and whatever
/// the page itself asks to preload.
pub(crate) fn render_urls(doc: &Document) -> Vec<Url> {
    let Some(base) = doc.base_url() else {
        return Vec::new();
    };
    let links = doc
        .elements_by_tag("link")
        .into_iter()
        .filter(|&id| {
            let rel = doc.attribute(id, "rel").unwrap_or("");
            rel.eq_ignore_ascii_case("stylesheet")
                || (rel.eq_ignore_ascii_case("preload")
                    && matches!(doc.attribute(id, "as"), Some("style" | "font")))
        })
        .filter_map(|id| doc.attribute(id, "href"));
    let images = doc
        .elements_by_tag("img")
        .into_iter()
        .filter_map(|id| doc.attribute(id, "src"));
    links
        .chain(images)
        .filter(|href| !href.trim().is_empty())
        .filter_map(|href| base.join(href).ok())
        .collect()
}

/// The page as HTML for the renderer, with what it does not draw itself
/// spelled out: placeholders become gray values, and filters that do
/// nothing (left behind by finished animations) go, as they clip text.
pub(crate) fn render_html(doc: &Document) -> String {
    let find = |css: &str| doc.query(doc.document_id(), css, false).unwrap_or_default();
    let fields: Vec<_> = find("input[placeholder],textarea[placeholder]")
        .into_iter()
        .filter(|&id| match doc.tag_name(id) {
            Some("input") => doc.attribute(id, "value").unwrap_or("").is_empty(),
            _ => doc.text_content(id).is_empty(),
        })
        .collect();
    let filtered = find("[style*='blur(0px)']");
    if fields.is_empty() && filtered.is_empty() {
        return doc.to_drawable_html(DRAWN);
    }
    let mut copy = doc.clone();
    for id in filtered {
        let style = doc.attribute(id, "style").unwrap_or("");
        copy.set_attribute(
            id,
            "style",
            &style.replace("filter: blur(0px)", "filter: none"),
        );
    }
    for id in fields {
        let text = doc.attribute(id, "placeholder").unwrap_or("");
        let style = doc.attribute(id, "style").unwrap_or("");
        copy.set_attribute(id, "style", &format!("{style};color:#757575"));
        if doc.tag_name(id) == Some("input") {
            copy.set_attribute(id, "value", text);
            if doc.attribute(id, "type") == Some("password") {
                copy.set_attribute(id, "type", "text");
            }
        } else {
            copy.set_text_content(id, text);
        }
    }
    copy.to_drawable_html(DRAWN)
}

/// Loads page subresources from the JavaScript thread by blocking on the
/// shared async fetcher.
pub(crate) struct NetLoader {
    preloads: Preloads,
    requests: JoinSet<(u32, Result<PageResponse, String>)>,
    /// Longest wait for one script.
    patience: Duration,
    stop: Stop,
}

impl NetLoader {
    /// A loader for `doc` that starts downloading its scripts right away.
    pub(crate) fn new(
        fetcher: Fetcher,
        runtime: Handle,
        doc: &Document,
        config: &JsConfig,
        stop: Stop,
    ) -> Self {
        let mut preloads = Preloads::new(fetcher, runtime);
        let scripts = headless_chicken_js::script_urls(doc);
        preloads.start(scripts.into_iter().take(config.max_loads));
        Self {
            preloads,
            requests: JoinSet::new(),
            patience: config.request_patience,
            stop,
        }
    }
}

impl ResourceLoader for NetLoader {
    fn load(&mut self, url: &Url) -> Result<(u16, String), String> {
        let task = self.preloads.take(url);
        let deadline = Instant::now() + self.patience;
        let raw = self
            .preloads
            .runtime
            .block_on(finish_by(task, deadline, &mut self.stop))?
            .into_text();
        Ok((raw.status, raw.body))
    }

    fn prefetch(&mut self, urls: &[Url]) {
        self.preloads.start(urls.iter().cloned());
    }

    fn renew(&mut self) {
        self.preloads.fetcher = self.preloads.fetcher.with_budget(MAX_PAGE_BYTES);
    }

    fn start(&mut self, id: u32, request: &PageRequest) -> bool {
        let fetcher = self.preloads.fetcher.clone();
        let request = request.clone();
        self.requests.spawn_on(
            async move {
                let result = fetcher
                    .get_with_headers(&request.url, &request.headers)
                    .await
                    .map(|r| PageResponse {
                        status: r.status,
                        body: r.body,
                        content_type: r.content_type,
                    })
                    .map_err(|err| format!("{}: {err}", request.url));
                (id, result)
            },
            &self.preloads.runtime,
        );
        true
    }

    fn next(&mut self, timeout: Duration) -> Option<(u32, Result<PageResponse, String>)> {
        let requests = &mut self.requests;
        self.preloads
            .runtime
            .block_on(async {
                tokio::select! {
                    done = requests.join_next() => done,
                    () = tokio::time::sleep(timeout) => None,
                    () = self.stop.wait() => None,
                }
            })?
            .ok()
    }

    fn cancel_pending(&mut self) {
        // Dropping the previous JoinSet aborts every in-flight task without
        // leaving cancelled completions in the new set.
        self.requests = JoinSet::new();
    }
}

/// Waits for a download, and drops it when it is not done by `deadline` or
/// nobody needs it any more.
async fn finish_by(
    mut task: JoinHandle<Result<RawResponse, FetchError>>,
    deadline: Instant,
    stop: &mut Stop,
) -> Result<RawResponse, String> {
    let reason = tokio::select! {
        done = &mut task => return match done {
            Ok(result) => result.map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        },
        () = tokio::time::sleep_until(deadline) => "no answer in time",
        () = stop.wait() => "cancelled",
    };
    task.abort();
    Err(reason.to_owned())
}

/// Loads screenshot subresources concurrently from the rendering thread.
pub(crate) struct BatchFetcher {
    pub(crate) preloads: std::sync::Mutex<Preloads>,
    /// Longest wait for one batch; a picture is drawn without the rest.
    pub(crate) patience: Duration,
    pub(crate) stop: Stop,
}

impl headless_chicken_render::ResourceFetcher for BatchFetcher {
    fn cancelled(&self) -> bool {
        self.stop.is_set()
    }

    fn fetch(&self, urls: &[Url]) -> Vec<Result<Vec<u8>, String>> {
        let Ok(mut preloads) = self.preloads.lock() else {
            return urls.iter().map(|_| Err("not loaded".to_owned())).collect();
        };
        let tasks: Vec<_> = urls.iter().map(|url| preloads.take(url)).collect();
        let deadline = Instant::now() + self.patience;
        let mut stop = self.stop.clone();
        preloads.runtime.block_on(async {
            let mut results = Vec::with_capacity(tasks.len());
            for task in tasks {
                results.push(match finish_by(task, deadline, &mut stop).await {
                    Ok(r) if r.status < 400 => Ok(r.body),
                    Ok(r) => Err(format!("HTTP {}", r.status)),
                    Err(err) => Err(err),
                });
            }
            results
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_and_finished_filters_are_drawn_like_a_browser_would() {
        let doc = Document::parse(
            "<input placeholder=Name><input placeholder=X value=typed>\
             <textarea placeholder=Msg></textarea><b style='filter: blur(0px)'>g</b>",
            None,
        );
        let html = render_html(&doc);
        assert!(html.contains(r#"value="Name""#) && html.contains(r#"value="typed""#));
        assert!(html.contains(">Msg</textarea>") && html.contains("filter: none"));
        assert!(!doc.to_html().contains("#757575"), "the page is untouched");
    }

    #[test]
    fn render_urls_cover_styles_fonts_and_images() {
        let base = Url::parse("https://a.test/x/").ok();
        let doc = Document::parse(
            "<link rel=stylesheet href=a.css><link rel=preload as=font href=/f.woff2>\
             <link rel=icon href=i.png><img src=p.png><img src=''>",
            base.as_ref(),
        );
        let urls: Vec<_> = render_urls(&doc)
            .iter()
            .map(|u| u.path().to_owned())
            .collect();
        assert_eq!(urls, ["/x/a.css", "/f.woff2", "/x/p.png"]);
    }
}
