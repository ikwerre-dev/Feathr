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
use std::time::{Duration, Instant};

use crate::report::ScreenshotResult;

pub(crate) struct ScreenshotCache {
    inner: Mutex<Inner>,
    capacity: usize,
    /// PNG bytes held at most; full-page PNGs can be several MB each, so an
    /// entry count alone does not bound memory.
    max_bytes: usize,
}

struct Inner {
    /// Cache key → (insertion sequence, value, last use).
    entries: HashMap<String, (u64, Arc<ScreenshotResult>, Instant)>,
    seq: u64,
    bytes: usize,
}

impl ScreenshotCache {
    pub(crate) fn new(capacity: usize, max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::with_capacity(capacity.min(64)),
                seq: 0,
                bytes: 0,
            }),
            capacity: if max_bytes == 0 { 0 } else { capacity },
            max_bytes,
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
        let mut guard = self.inner.lock().ok()?;
        let (_, value, used) = guard.entries.get_mut(key)?;
        *used = Instant::now();
        Some(Arc::clone(value))
    }

    /// Drops what nobody asked for in that long.
    pub(crate) fn forget_unused(&self, age: Duration) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.entries.retain(|_, (_, _, used)| used.elapsed() < age);
            inner.bytes = inner.entries.values().map(|(_, v, _)| v.png.len()).sum();
        }
    }

    pub(crate) fn insert(&self, key: String, value: Arc<ScreenshotResult>) {
        if self.capacity == 0 || value.png.len() > self.max_bytes / 4 {
            return;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.seq = guard.seq.wrapping_add(1);
        let seq = guard.seq;
        guard.bytes += value.png.len();
        if let Some((_, old, _)) = guard.entries.insert(key, (seq, value, Instant::now())) {
            guard.bytes -= old.png.len();
        }
        while guard.entries.len() > self.capacity || guard.bytes > self.max_bytes {
            // Evict the oldest-inserted entry. For the expected capacity
            // (a few hundred) a linear scan is faster than maintaining a
            // separate ordering structure.
            let Some(oldest_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, (seq, _, _))| *seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, old, _)) = guard.entries.remove(&oldest_key) {
                guard.bytes -= old.png.len();
            }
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
    #![allow(clippy::unwrap_used)]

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
        let c = ScreenshotCache::new(0, 1 << 20);
        c.insert("x".into(), result());
        assert!(c.get("x").is_none());
    }

    #[test]
    fn hit_returns_shared_value() {
        let c = ScreenshotCache::new(4, 1 << 20);
        c.insert("k".into(), result());
        let a = c.get("k").unwrap();
        let b = c.get("k").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn evicts_oldest_at_capacity() {
        let c = ScreenshotCache::new(2, 1 << 20);
        c.insert("a".into(), result());
        c.insert("b".into(), result());
        c.insert("c".into(), result());
        assert_eq!(c.len(), 2);
        assert!(c.get("a").is_none());
        assert!(c.get("b").is_some());
        assert!(c.get("c").is_some());
    }

    #[test]
    fn evicts_by_bytes() {
        let c = ScreenshotCache::new(100, 1000);
        for i in 0..5 {
            let shot = ScreenshotResult {
                png: vec![0; 200],
                ..Default::default()
            };
            c.insert(format!("k{i}"), Arc::new(shot));
        }
        assert_eq!(c.len(), 5);
        let big = ScreenshotResult {
            png: vec![0; 240],
            ..Default::default()
        };
        c.insert("k5".into(), Arc::new(big));
        assert!(
            c.len() <= 5,
            "oldest entries are evicted to stay under the byte budget"
        );
        assert!(c.get("k0").is_none());
    }

    #[test]
    fn skips_entries_larger_than_a_quarter_of_the_budget() {
        let c = ScreenshotCache::new(100, 1000);
        c.insert(
            "huge".into(),
            Arc::new(ScreenshotResult {
                png: vec![0; 300],
                ..Default::default()
            }),
        );
        assert_eq!(c.len(), 0);
    }
}
