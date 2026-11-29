//! The browser: shared fetcher, concurrency limit and plan cache.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use feathr_dom::Document;
use feathr_net::{FetchConfig, Fetcher};
use feathr_signature::{PlanCache, Signature};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

use crate::Error;
use crate::report::{Extract, PageReport, PlanMatch, Timings};

/// Browser-wide settings.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    /// Network limits.
    pub fetch: FetchConfig,
    /// Maximum pages loading at the same time.
    pub max_concurrency: usize,
    /// Maximum plans kept in the plan cache.
    pub plan_cache_capacity: usize,
    /// Minimum similarity for a non-exact plan-cache hit.
    pub plan_similarity: f32,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            fetch: FetchConfig::default(),
            max_concurrency: 64,
            plan_cache_capacity: 1024,
            plan_similarity: 0.9,
        }
    }
}

struct Inner {
    fetcher: Fetcher,
    limiter: Semaphore,
    plans: PlanCache<serde_json::Value>,
    plan_similarity: f32,
}

/// A headless browser. Cheap to clone; clones share connections, the
/// concurrency limit and the plan cache.
#[derive(Clone)]
pub struct Browser {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("available_slots", &self.inner.limiter.available_permits())
            .field("plans", &self.inner.plans.len())
            .finish()
    }
}

/// A loaded page.
#[derive(Debug, Clone)]
pub struct Page {
    url: String,
    final_url: Url,
    status: u16,
    bytes: usize,
    document: Document,
    signature: Signature,
    fetch_time: Duration,
    parse_time: Duration,
}

impl Page {
    /// URL that was requested.
    pub fn url(&self) -> &str {
        &self.url
    }
    /// URL after redirects.
    pub fn final_url(&self) -> &Url {
        &self.final_url
    }
    /// HTTP status code.
    pub fn status(&self) -> u16 {
        self.status
    }
    /// The parsed document.
    pub fn document(&self) -> &Document {
        &self.document
    }
    /// The page signature.
    pub fn signature(&self) -> &Signature {
        &self.signature
    }
}

impl Browser {
    /// Creates a browser.
    pub fn new(config: BrowserConfig) -> Result<Self, Error> {
        Ok(Self {
            inner: Arc::new(Inner {
                fetcher: Fetcher::new(&config.fetch)?,
                limiter: Semaphore::new(config.max_concurrency.max(1)),
                plans: PlanCache::new(config.plan_cache_capacity),
                plan_similarity: config.plan_similarity,
            }),
        })
    }

    /// The plan cache shared by every page of this browser.
    pub fn plans(&self) -> &PlanCache<serde_json::Value> {
        &self.inner.plans
    }

    /// Fetches and parses a page.
    pub async fn open(&self, url: &str) -> Result<Page, Error> {
        let parsed = Url::parse(url).map_err(|err| Error::InvalidUrl {
            url: url.to_owned(),
            reason: err.to_string(),
        })?;

        let response = {
            // Closed only if the semaphore is dropped, which cannot happen
            // while `self` is alive; treat it as unlimited just in case.
            let _permit = self.inner.limiter.acquire().await.ok();
            self.inner.fetcher.get(&parsed).await?
        };

        let parse_started = Instant::now();
        let document = Document::parse(&response.body, Some(&response.url));
        let signature = Signature::of(&document);
        Ok(Page {
            url: url.to_owned(),
            final_url: response.url,
            status: response.status,
            bytes: response.bytes,
            document,
            signature,
            fetch_time: response.elapsed,
            parse_time: parse_started.elapsed(),
        })
    }

    /// Opens a page and extracts a serializable report from it.
    pub async fn report(&self, url: &str, extract: &Extract) -> Result<PageReport, Error> {
        let started = Instant::now();
        let page = self.open(url).await?;
        let mut report = self.build_report(&page, extract)?;
        report.timings.total_ms = ms(started.elapsed());
        Ok(report)
    }

    /// Reports on many pages concurrently (bounded by `max_concurrency`).
    /// Results are returned in the same order as `urls`.
    pub async fn report_many(
        &self,
        urls: Vec<String>,
        extract: Extract,
    ) -> Vec<Result<PageReport, Error>> {
        let extract = Arc::new(extract);
        let mut tasks = JoinSet::new();
        for (index, url) in urls.iter().cloned().enumerate() {
            let browser = self.clone();
            let extract = Arc::clone(&extract);
            tasks.spawn(async move { (index, browser.report(&url, &extract).await) });
        }

        let mut results: Vec<Option<Result<PageReport, Error>>> =
            std::iter::repeat_with(|| None).take(urls.len()).collect();
        while let Some(joined) = tasks.join_next().await {
            // A task can only fail to join if it panicked; the panic is
            // propagated so bugs are never silently swallowed.
            let (index, result) = match joined {
                Ok(value) => value,
                Err(err) => std::panic::resume_unwind(err.into_panic()),
            };
            results[index] = Some(result);
        }
        results.into_iter().flatten().collect()
    }

    fn build_report(&self, page: &Page, extract: &Extract) -> Result<PageReport, Error> {
        let started = Instant::now();
        let doc = &page.document;
        let mut matches = BTreeMap::new();
        for selector in &extract.selectors {
            matches.insert(selector.clone(), doc.select(selector)?);
        }
        let plan = self
            .inner
            .plans
            .find(&page.signature, self.inner.plan_similarity)
            .map(|hit| PlanMatch {
                structure: hit.structure,
                similarity: hit.similarity,
                exact: hit.exact,
                plan: hit.value,
            });

        Ok(PageReport {
            url: page.url.clone(),
            final_url: page.final_url.to_string(),
            status: page.status,
            title: doc.title(),
            signature: page.signature.clone(),
            element_count: doc.element_count(),
            bytes: page.bytes,
            matches,
            links: extract.links.then(|| doc.links()),
            text: extract.text.then(|| doc.text()),
            plan,
            timings: Timings {
                fetch_ms: ms(page.fetch_time),
                parse_ms: ms(page.parse_time),
                extract_ms: ms(started.elapsed()),
                total_ms: 0.0,
            },
        })
    }
}

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use feathr_testkit::FixtureServer;

    fn browser() -> Browser {
        Browser::new(BrowserConfig::default()).unwrap()
    }

    #[tokio::test]
    async fn open_parses_and_signs() {
        let server = FixtureServer::start().await;
        let page = browser()
            .open(server.url("/article").as_str())
            .await
            .unwrap();
        assert_eq!(page.status(), 200);
        assert_eq!(page.document().title().as_deref(), Some("Fixture Article"));
        assert_eq!(page.signature().structure.len(), 32);
    }

    #[tokio::test]
    async fn report_extracts_requested_data() {
        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["h1".into(), "p.lead".into()],
            links: true,
            text: true,
        };
        let report = browser()
            .report(server.url("/article").as_str(), &extract)
            .await
            .unwrap();
        assert_eq!(report.matches["h1"][0].text, "Feathr fixture");
        assert_eq!(report.matches["p.lead"][0].text, "Light as a feather.");
        let links = report.links.unwrap();
        assert_eq!(links.len(), 2);
        assert!(links[1].href.ends_with("/listing/3"));
        assert!(!report.text.unwrap().contains("hidden"));
        assert!(report.timings.total_ms >= report.timings.fetch_ms);
        assert!(report.plan.is_none());
    }

    #[tokio::test]
    async fn invalid_inputs_have_stable_codes() {
        let b = browser();
        let err = b.open("not a url").await.unwrap_err();
        assert_eq!(err.code(), "invalid_url");

        let server = FixtureServer::start().await;
        let extract = Extract {
            selectors: vec!["[[".into()],
            ..Default::default()
        };
        let err = b
            .report(server.url("/article").as_str(), &extract)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_selector");
    }

    #[tokio::test]
    async fn report_many_preserves_order_and_isolates_errors() {
        let server = FixtureServer::start().await;
        let urls = vec![
            server.url("/listing/1").to_string(),
            "ftp://nope".to_owned(),
            server.url("/listing/2").to_string(),
        ];
        let results = browser().report_many(urls, Extract::default()).await;
        assert_eq!(results.len(), 3);
        assert_eq!(
            results[0].as_ref().unwrap().title.as_deref(),
            Some("Listing 1")
        );
        assert_eq!(
            results[1].as_ref().unwrap_err().code(),
            "unsupported_scheme"
        );
        assert_eq!(
            results[2].as_ref().unwrap().title.as_deref(),
            Some("Listing 2")
        );
    }

    #[tokio::test]
    async fn report_many_handles_hundreds_of_pages() {
        let server = FixtureServer::start().await;
        let urls: Vec<_> = (0..300)
            .map(|i| server.url(&format!("/listing/{}", i % 7)).to_string())
            .collect();
        let results = browser().report_many(urls, Extract::default()).await;
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 300);
    }

    #[tokio::test]
    async fn known_page_types_hit_the_plan_cache() {
        let server = FixtureServer::start().await;
        let b = browser();
        let first = b.open(server.url("/listing/10").as_str()).await.unwrap();
        b.plans()
            .insert(first.signature(), serde_json::json!({"items": "li.item"}));

        let same = b
            .report(server.url("/listing/10").as_str(), &Extract::default())
            .await
            .unwrap();
        assert!(same.plan.as_ref().unwrap().exact);

        let similar = b
            .report(server.url("/listing/11").as_str(), &Extract::default())
            .await
            .unwrap();
        let hit = similar.plan.unwrap();
        assert!(!hit.exact);
        assert_eq!(hit.plan["items"], "li.item");
    }
}
