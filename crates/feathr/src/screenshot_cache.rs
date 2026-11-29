//! A small, bounded cache for rendered screenshots.
//!
//! The key combines the page's visible-content hash (from [`Signature`])
//! with a canonical JSON of the render options, so a hit guarantees the
//! same page at the same size/scale/full-page/JS setting. Values are
//! wrapped in [`Arc`] so a hit clones just the metadata and a pointer,
//! not the whole PNG.
//!
//! When the cache is full, the oldest-inserted entry is evicted. True
//! LRU would need a separate access list; for the screenshot workload
//! (agents re-visiting a handful of page shapes), insertion-order
//! eviction is enough and keeps the lookup cheap.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::report::ScreenshotResult;

pub(crate) struct ScreenshotCache {
    inner: Mutex<Inner>,
    capacity: usize,
}

struct Inner {
    /// Cache key → (insertion sequence, value).
    entries: HashMap<String, (u64, Arc<ScreenshotResult>)>,
    seq: u64,
}

impl ScreenshotCache {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::with_capacity(capacity.min(64)),
                seq: 0,
            }),
            capacity,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.capacity > 0
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.lock().map(|g| g.entries.len()).unwrap_or(0)
    }

    pub(crate) fn get(&self, key: &str) -> Option<Arc<ScreenshotResult>> {
        if self.capacity == 0 {
            return None;
        }
        let guard = self.inner.lock().ok()?;
        guard.entries.get(key).map(|(_, v)| Arc::clone(v))
    }

    pub(crate) fn insert(&self, key: String, value: Arc<ScreenshotResult>) {
        if self.capacity == 0 {
            return;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.seq = guard.seq.wrapping_add(1);
        let seq = guard.seq;
        guard.entries.insert(key, (seq, value));
        while guard.entries.len() > self.capacity {
            // Evict the oldest-inserted entry. For the expected capacity
            // (a few hundred) a linear scan is faster than maintaining a
            // separate ordering structure.
            let Some(oldest_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, (seq, _))| *seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            guard.entries.remove(&oldest_key);
        }
    }
}

/// Builds a stable cache key from the page's content signature and the
/// render options. Options are serialized to JSON with sorted keys (serde's
/// default field order is the struct's declaration order, which is stable
/// across runs), so two equal `ScreenshotOptions` always hash the same.
pub(crate) fn key_for(content: &str, options: &crate::report::ScreenshotOptions) -> String {
    let opts = serde_json::to_string(options).unwrap_or_default();
    let mut key = String::with_capacity(content.len() + 1 + opts.len());
    key.push_str(content);
    key.push('|');
    key.push_str(&opts);
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{ScreenshotResult, ScreenshotTimings};

    fn result() -> Arc<ScreenshotResult> {
        Arc::new(ScreenshotResult {
            url: "https://a.test".into(),
            final_url: "https://a.test".into(),
            status: 200,
            title: None,
            width: 10,
            height: 10,
            resources_loaded: 0,
            resources_failed: 0,
            bytes: 0,
            timings: ScreenshotTimings::default(),
            png: vec![],
            cached: false,
        })
    }

    #[test]
    fn disabled_cache_never_hits() {
        let c = ScreenshotCache::new(0);
        c.insert("x".into(), result());
        assert!(c.get("x").is_none());
    }

    #[test]
    fn hit_returns_shared_value() {
        let c = ScreenshotCache::new(4);
        c.insert("k".into(), result());
        let a = c.get("k").unwrap();
        let b = c.get("k").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn evicts_oldest_at_capacity() {
        let c = ScreenshotCache::new(2);
        c.insert("a".into(), result());
        c.insert("b".into(), result());
        c.insert("c".into(), result());
        assert_eq!(c.len(), 2);
        assert!(c.get("a").is_none());
        assert!(c.get("b").is_some());
        assert!(c.get("c").is_some());
    }
}
