//! A bounded in-memory HTTP cache (RFC 9111 subset for a private client).
//!
//! * `Cache-Control: max-age=N` makes a response fresh for N seconds; fresh
//!   responses are served without touching the network.
//! * Stale responses with an `ETag` or `Last-Modified` are revalidated with
//!   `If-None-Match` / `If-Modified-Since`; a `304` reuses the stored body.
//! * `no-store` is never cached; `no-cache` is always revalidated.
//! * Only `200` responses to `GET` are stored. Entries are evicted oldest
//!   first once the byte budget is exceeded, and one entry may use at most an
//!   eighth of the budget so a single huge file cannot flush everything.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http::HeaderMap;
use http::header::{CACHE_CONTROL, ETAG, LAST_MODIFIED};
use url::Url;

/// Caching-relevant facts about a response.
#[derive(Debug, Clone, Default)]
pub(crate) struct CacheMeta {
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
    pub(crate) max_age: Option<Duration>,
    pub(crate) no_store: bool,
    pub(crate) no_cache: bool,
}

impl CacheMeta {
    pub(crate) fn from_headers(headers: &HeaderMap) -> Self {
        let text = |name| {
            headers
                .get(name)
                .and_then(|v: &http::HeaderValue| v.to_str().ok())
                .map(str::to_owned)
        };
        let mut meta = Self {
            etag: text(ETAG),
            last_modified: text(LAST_MODIFIED),
            ..Self::default()
        };
        for value in headers
            .get_all(CACHE_CONTROL)
            .iter()
            .filter_map(|v| v.to_str().ok())
        {
            for directive in value.split(',').map(|d| d.trim().to_ascii_lowercase()) {
                match directive.split_once('=') {
                    Some(("max-age", n)) => {
                        meta.max_age = n.trim_matches('"').parse().ok().map(Duration::from_secs);
                    }
                    _ if directive == "no-store" => meta.no_store = true,
                    _ if directive == "no-cache" => meta.no_cache = true,
                    _ => {}
                }
            }
        }
        meta
    }

    fn fresh_until(&self, now: Instant) -> Option<Instant> {
        if self.no_cache {
            return None;
        }
        self.max_age
            .filter(|age| !age.is_zero())
            // A year stands in for "forever"; larger numbers can overflow.
            .map(|age| now + age.min(Duration::from_secs(365 * 24 * 3600)))
    }

    fn has_validators(&self) -> bool {
        self.etag.is_some() || self.last_modified.is_some()
    }
}

/// A stored response.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) url: Url,
    pub(crate) content_type: Option<String>,
    pub(crate) body: Arc<Vec<u8>>,
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
    fresh_until: Option<Instant>,
    used: Instant,
}

impl Entry {
    pub(crate) fn is_fresh(&self) -> bool {
        self.fresh_until.is_some_and(|t| Instant::now() < t)
    }
}

struct Inner {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    bytes: usize,
}

pub(crate) struct HttpCache {
    inner: Mutex<Inner>,
    max_bytes: usize,
}

impl HttpCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                bytes: 0,
            }),
            max_bytes,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<Entry> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.entries.get_mut(key)?;
        entry.used = Instant::now();
        Some(entry.clone())
    }

    /// Drops what nobody asked for in that long.
    pub(crate) fn forget_unused(&self, age: Duration) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let inner = &mut *guard;
        inner.entries.retain(|_, e| e.used.elapsed() < age);
        inner.order.retain(|key| inner.entries.contains_key(key));
        inner.bytes = inner.entries.values().map(|e| e.body.len()).sum();
    }

    /// Stores a `200` response if its headers allow it.
    pub(crate) fn store(
        &self,
        key: &str,
        url: &Url,
        content_type: Option<String>,
        body: &[u8],
        meta: &CacheMeta,
    ) {
        if meta.no_store || body.len() > self.max_bytes / 8 {
            return;
        }
        let fresh_until = meta.fresh_until(Instant::now());
        if fresh_until.is_none() && !meta.has_validators() {
            return; // Could never be reused.
        }
        let entry = Entry {
            url: url.clone(),
            content_type,
            body: Arc::new(body.to_vec()),
            etag: meta.etag.clone(),
            last_modified: meta.last_modified.clone(),
            fresh_until,
            used: Instant::now(),
        };
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if let Some(old) = inner.entries.remove(key) {
            inner.bytes -= old.body.len();
            inner.order.retain(|k| k != key);
        }
        inner.bytes += entry.body.len();
        inner.entries.insert(key.to_owned(), entry);
        inner.order.push_back(key.to_owned());
        while inner.bytes > self.max_bytes {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(old) = inner.entries.remove(&oldest) {
                inner.bytes -= old.body.len();
            }
        }
    }

    /// Extends an entry's freshness after a `304`.
    pub(crate) fn revalidated(&self, key: &str, meta: &CacheMeta) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.entries.get_mut(key)
        {
            entry.fresh_until = meta.fresh_until(Instant::now());
            if meta.etag.is_some() {
                entry.etag.clone_from(&meta.etag);
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.lock().map(|i| i.entries.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_max_age_is_safe() {
        for (value, fresh) in [
            ("max-age=18446744073709551615", true),
            ("max-age=0", false),
            ("max-age=99999999999999999999999", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(CACHE_CONTROL, http::HeaderValue::from_static(value));
            let meta = CacheMeta::from_headers(&headers);
            assert_eq!(meta.fresh_until(Instant::now()).is_some(), fresh, "{value}");
        }
    }
}
