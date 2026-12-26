//! Keeps page scripts compiled, for the next page that has the same ones.
//!
//! A site sends the same library with each of its pages, and compiling it can
//! take longer than running it. A script is compiled for the cache the second
//! time it is seen, so a crawl of many sites does not fill it for nothing.
//!
//! A copy is only used for a script of the same kind (classic or module) with
//! the same name and, byte for byte, the same source. Pages can put scripts in here but never decide what another
//! page gets for its own.
//!
//! Entries are evicted oldest-first by a memory budget.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::prelude_cache::{Compiled, Kind, Limits};

/// Shorter scripts compile faster than they are looked up.
const MIN_SOURCE: usize = 4096;

/// Longer names, such as `data:` URLs, are not worth keeping.
const MAX_NAME: usize = 2048;

/// How many scripts are remembered without their code.
const MAX_SEEN: usize = 8192;

/// Compiled scripts that pages of one program share. Copies share the same
/// scripts.
#[derive(Clone)]
pub struct ScriptCache(Arc<Shared>);

struct Shared {
    inner: Mutex<Inner>,
    hasher: RandomState,
    max_bytes: usize,
}

#[derive(Default)]
struct Inner {
    /// By hash of kind, name and source.
    entries: HashMap<u64, Entry>,
    order: VecDeque<u64>,
    bytes: usize,
    seen: HashMap<u64, Seen>,
    seen_order: VecDeque<u64>,
}

struct Entry {
    name: Box<str>,
    source: Box<str>,
    code: Arc<Compiled>,
    bytes: usize,
    used: Instant,
}

#[derive(Clone, Copy, PartialEq)]
enum Seen {
    Once,
    /// It could not be compiled or is too large to keep.
    Useless,
}

enum Found {
    Code(Arc<Compiled>),
    /// Worth compiling now.
    Again,
    Nothing,
}

impl ScriptCache {
    /// A cache of about `max_bytes`, which counts sources and compiled code.
    /// With 0 it keeps nothing.
    pub fn new(max_bytes: usize) -> Self {
        Self(Arc::new(Shared {
            inner: Mutex::default(),
            hasher: RandomState::new(),
            max_bytes,
        }))
    }

    /// Number of compiled scripts in the cache.
    pub fn len(&self) -> usize {
        self.0.inner.lock().map_or(0, |inner| inner.entries.len())
    }

    /// Whether the cache has no scripts.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops scripts that no page had for `age`.
    pub fn forget_unused(&self, age: Duration) {
        let Ok(mut guard) = self.0.inner.lock() else {
            return;
        };
        let inner = &mut *guard;
        inner.entries.retain(|_, e| e.used.elapsed() < age);
        inner.order.retain(|key| inner.entries.contains_key(key));
        inner.bytes = inner.entries.values().map(|e| e.bytes).sum();
        inner.entries.shrink_to_fit();
    }

    /// The compiled form of a script, if it is known or worth making. If not,
    /// evaluate the source.
    pub(crate) fn compiled(
        &self,
        kind: Kind,
        source: &str,
        name: &str,
        limits: impl FnOnce() -> Limits,
    ) -> Option<Arc<Compiled>> {
        // An entry has the source twice: as text and inside the bytecode.
        let too_long = source.len() > self.0.max_bytes / 8;
        if source.len() < MIN_SOURCE || too_long || name.len() > MAX_NAME {
            return None;
        }
        let key = self.0.hasher.hash_one((kind, name, source));
        match self.find(key, kind, source, name) {
            Found::Code(code) => Some(code),
            Found::Nothing => None,
            Found::Again => {
                let code = Compiled::new(kind, source, name, limits()).map(Arc::new);
                self.keep(key, source, name, code.as_ref());
                code
            }
        }
    }

    fn find(&self, key: u64, kind: Kind, source: &str, name: &str) -> Found {
        let Ok(mut inner) = self.0.inner.lock() else {
            return Found::Nothing;
        };
        if let Some(entry) = inner.entries.get_mut(&key) {
            if entry.code.kind() != kind || *entry.source != *source || *entry.name != *name {
                return Found::Nothing;
            }
            entry.used = Instant::now();
            return Found::Code(Arc::clone(&entry.code));
        }
        match inner.seen.get(&key) {
            Some(Seen::Once) => Found::Again,
            Some(Seen::Useless) => Found::Nothing,
            None => {
                inner.seen.insert(key, Seen::Once);
                inner.seen_order.push_back(key);
                if inner.seen_order.len() > MAX_SEEN
                    && let Some(oldest) = inner.seen_order.pop_front()
                {
                    inner.seen.remove(&oldest);
                }
                Found::Nothing
            }
        }
    }

    fn keep(&self, key: u64, source: &str, name: &str, code: Option<&Arc<Compiled>>) {
        let Ok(mut guard) = self.0.inner.lock() else {
            return;
        };
        let inner = &mut *guard;
        let size = |code: &Compiled| code.len() + source.len() + name.len();
        let Some(code) = code.filter(|code| size(code) <= self.0.max_bytes / 4) else {
            if let Some(seen) = inner.seen.get_mut(&key) {
                *seen = Seen::Useless;
            }
            return;
        };
        // Another page may have been faster.
        if inner.entries.contains_key(&key) {
            return;
        }
        let bytes = size(code);
        inner.bytes += bytes;
        inner.order.push_back(key);
        inner.entries.insert(
            key,
            Entry {
                name: name.into(),
                source: source.into(),
                code: Arc::clone(code),
                bytes,
                used: Instant::now(),
            },
        );
        while inner.bytes > self.0.max_bytes {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(old) = inner.entries.remove(&oldest) {
                inner.bytes -= old.bytes;
            }
        }
    }
}

impl fmt::Debug for ScriptCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptCache")
            .field("scripts", &self.len())
            .field("max_bytes", &self.0.max_bytes)
            .finish()
    }
}
