//! A bounded cache of processed pages, keyed by what was downloaded.
//!
//! The key is a BLAKE3 hash of the final URL, the response body, whether
//! JavaScript was enabled and the screen its scripts see. A hit reuses the parsed (and script-mutated)
//! document and its signature, so parsing and JavaScript are skipped. Only
//! deterministic results are stored: pages whose scripts made network
//! requests or hit the time budget are never cached, because the same HTML
//! could produce a different DOM next time.
//!
//! Entries are evicted oldest-first by an approximate memory budget.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use headless_chicken_dom::Document;
use headless_chicken_js::JsReport;
use headless_chicken_signature::Signature;

/// The reusable part of a page. Documents are not `Sync`, so the cache
/// hands out clones (copying a tree is far cheaper than parsing it again and
/// re-running its scripts).
#[derive(Debug, Clone)]
pub(crate) struct PageContent {
    pub(crate) document: Document,
    pub(crate) signature: Signature,
    pub(crate) js: Option<JsReport>,
}

struct Entry {
    content: PageContent,
    bytes: usize,
    used: Instant,
}

struct Inner {
    entries: HashMap<[u8; 32], Entry>,
    order: VecDeque<[u8; 32]>,
    bytes: usize,
}

pub(crate) struct PageCache {
    inner: Mutex<Inner>,
    max_bytes: usize,
}

pub(crate) fn key(
    final_url: &str,
    body: &str,
    view: Option<&headless_chicken_js::Viewport>,
    wait: &headless_chicken_js::Wait,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(final_url.as_bytes());
    hasher.update(&[0, u8::from(view.is_some())]);
    if let Some(view) = view {
        hasher.update(&view.width.to_le_bytes());
        hasher.update(&view.height.to_le_bytes());
        hasher.update(&view.pixel_ratio.to_le_bytes());
        hasher.update(&[u8::from(view.mobile)]);
    }
    // A different wait can leave a different DOM.
    hasher.update(&[u8::from(
        wait.wait_until == headless_chicken_js::WaitUntil::Load,
    )]);
    hasher.update(&wait.wait_ms.unwrap_or(u64::MAX).to_le_bytes());
    if let Some(css) = &wait.wait_for {
        hasher.update(css.as_bytes());
    }
    hasher.update(&[0]);
    hasher.update(body.as_bytes());
    *hasher.finalize().as_bytes()
}

impl PageCache {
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

    pub(crate) fn enabled(&self) -> bool {
        self.max_bytes > 0
    }

    pub(crate) fn get(&self, key: &[u8; 32]) -> Option<PageContent> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.entries.get_mut(key)?;
        entry.used = Instant::now();
        Some(entry.content.clone())
    }

    pub(crate) fn insert(&self, key: [u8; 32], content: PageContent) {
        // Not the size of the HTML: scripts can make a long page out of a
        // short file.
        let weight = content.document.memory_used().max(1024);
        if !self.enabled() || weight > self.max_bytes / 4 {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.entries.contains_key(&key) {
            return;
        }
        inner.bytes += weight;
        let entry = Entry {
            content,
            bytes: weight,
            used: Instant::now(),
        };
        inner.entries.insert(key, entry);
        inner.order.push_back(key);
        while inner.bytes > self.max_bytes {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(old) = inner.entries.remove(&oldest) {
                inner.bytes -= old.bytes;
            }
        }
    }

    /// Drops what nobody asked for in that long.
    pub(crate) fn forget_unused(&self, age: Duration) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let inner = &mut *guard;
        inner.entries.retain(|_, e| e.used.elapsed() < age);
        inner.order.retain(|key| inner.entries.contains_key(key));
        inner.bytes = inner.entries.values().map(|e| e.bytes).sum();
        inner.entries.shrink_to_fit();
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.lock().map(|i| i.entries.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> PageContent {
        let document = Document::parse(&format!("<p>{text}</p>"), None);
        PageContent {
            signature: Signature::of(&document),
            document,
            js: None,
        }
    }

    #[test]
    fn pages_count_with_their_real_size() {
        let cache = PageCache::new(1 << 20);
        for n in 0..100 {
            cache.insert([n; 32], page(&"x".repeat(100_000)));
        }
        assert!((5..=10).contains(&cache.len()));
        assert!(cache.get(&[0; 32]).is_none());
        assert!(cache.get(&[99; 32]).is_some());
    }

    #[test]
    fn forgetting_keeps_the_budget_right() {
        let cache = PageCache::new(1 << 20);
        for n in 0..20 {
            cache.insert([n; 32], page(&"x".repeat(100_000)));
            cache.forget_unused(Duration::ZERO);
            assert_eq!(cache.len(), 0);
        }
        cache.insert([0; 32], page("back"));
        cache.forget_unused(Duration::from_secs(60));
        assert_eq!(cache.len(), 1);
    }
}
