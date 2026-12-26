//! A bounded cache of processed pages, keyed by what was downloaded.
//!
//! The key is a BLAKE3 hash of the final URL, the response body, whether
//! JavaScript was enabled and the screen its scripts see. A hit reuses the parsed (and script-mutated)
//! document and its signature, so parsing and JavaScript are skipped. Only
//! deterministic results are stored: pages whose scripts made network
//! requests or hit the time budget are never cached, because the same HTML
//! could produce a different DOM next time.
//!
//! A crawl opens most pages once, so storing all of them fills the memory for
//! nothing. Pages without scripts are not stored: parsing them again is about
//! as fast as copying them. Pages with quick scripts are stored the second time
//! they are opened, and pages with slow scripts the first time.
//!
//! Entries are evicted oldest-first by an approximate memory budget.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use headless_chicken_dom::Document;
use headless_chicken_js::JsReport;
use headless_chicken_signature::Signature;

/// Scripts that take this long are not run twice before the page is stored.
const SLOW_MS: f64 = 10.0;

/// How many pages that were opened once are remembered (as eight bytes each).
const MAX_SEEN: usize = 8192;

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
    /// The start of the keys of pages opened once, oldest first in `seen_order`.
    seen: HashSet<u64>,
    seen_order: VecDeque<u64>,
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
                seen: HashSet::new(),
                seen_order: VecDeque::new(),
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

    /// Whether keeping this page is worth its memory. Remembers that it was
    /// opened.
    pub(crate) fn wants(&self, key: &[u8; 32], js: Option<&JsReport>) -> bool {
        let Some(js) = js.filter(|js| js.scripts_run > 0) else {
            return false;
        };
        if !self.enabled() || js.elapsed_ms >= SLOW_MS {
            return self.enabled();
        }
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        let short = key
            .iter()
            .take(8)
            .fold(0, |n, &byte| n << 8 | u64::from(byte));
        if !inner.seen.insert(short) {
            return true;
        }
        inner.seen_order.push_back(short);
        if inner.seen_order.len() > MAX_SEEN
            && let Some(oldest) = inner.seen_order.pop_front()
        {
            inner.seen.remove(&oldest);
        }
        false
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
#[allow(clippy::unwrap_used)]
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
    fn only_pages_worth_it_are_stored() {
        let cache = PageCache::new(1 << 20);
        let ran = |scripts_run, elapsed_ms| JsReport {
            scripts_run,
            elapsed_ms,
            ..JsReport::default()
        };
        for _ in 0..3 {
            assert!(!cache.wants(&[1; 32], None));
            assert!(!cache.wants(&[1; 32], Some(&ran(0, 50.0))));
        }
        assert!(cache.wants(&[2; 32], Some(&ran(1, 50.0))));
        assert!(!cache.wants(&[3; 32], Some(&ran(1, 1.0))));
        assert!(cache.wants(&[3; 32], Some(&ran(1, 1.0))));
        assert!(!PageCache::new(0).wants(&[2; 32], Some(&ran(1, 50.0))));

        for n in 0..=MAX_SEEN as u32 {
            let mut key = [4; 32];
            key[..4].copy_from_slice(&n.to_be_bytes());
            cache.wants(&key, Some(&ran(1, 1.0)));
        }
        assert!(!cache.wants(&[3; 32], Some(&ran(1, 1.0))), "too long ago");
        let inner = cache.inner.lock().unwrap();
        assert_eq!(inner.seen.len(), inner.seen_order.len());
        assert!(inner.seen.len() <= MAX_SEEN);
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
