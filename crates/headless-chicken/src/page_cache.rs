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

/// Rough in-memory size of a parsed page relative to its HTML.
const DOM_OVERHEAD: usize = 6;

struct Inner {
    entries: HashMap<[u8; 32], (PageContent, usize)>,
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
        self.inner
            .lock()
            .ok()?
            .entries
            .get(key)
            .map(|(c, _)| c.clone())
    }

    pub(crate) fn insert(&self, key: [u8; 32], content: PageContent, html_bytes: usize) {
        let weight = html_bytes.saturating_mul(DOM_OVERHEAD).max(1024);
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
        inner.entries.insert(key, (content, weight));
        inner.order.push_back(key);
        while inner.bytes > self.max_bytes {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some((_, w)) = inner.entries.remove(&oldest) {
                inner.bytes -= w;
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.lock().map(|i| i.entries.len()).unwrap_or(0)
    }
}
