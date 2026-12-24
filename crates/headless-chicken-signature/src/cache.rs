//! A bounded, thread-safe map from page signatures to learned plans.

use std::collections::{HashMap, VecDeque};
use std::sync::RwLock;

use crate::Signature;

/// A cache lookup result.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheHit<V> {
    /// The stored plan.
    pub value: V,
    /// Structure hash the plan was stored under.
    pub structure: String,
    /// Similarity between the query and the stored signature.
    pub similarity: f32,
    /// True when the structure hash matched exactly.
    pub exact: bool,
}

struct Entry<V> {
    simhash: u64,
    value: V,
}

struct Inner<V> {
    entries: HashMap<String, Entry<V>>,
    order: VecDeque<String>,
}

/// Bounded cache of plans keyed by page structure.
///
/// Exact lookups are `O(1)`; similarity lookups scan entries (`O(n)`), which
/// is fine for the bounded capacity this cache is designed for. When full, the
/// oldest entry is evicted.
pub struct PlanCache<V> {
    capacity: usize,
    inner: RwLock<Inner<V>>,
}

impl<V: Clone> PlanCache<V> {
    /// Creates a cache holding at most `capacity` plans (minimum 1).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: RwLock::new(Inner {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    /// Stores (or replaces) the plan for a signature's structure.
    pub fn insert(&self, signature: &Signature, value: V) {
        self.insert_raw(signature.structure.clone(), signature.simhash_bits(), value);
    }

    /// Stores a plan by structure hash and simhash directly.
    pub fn insert_raw(&self, structure: String, simhash: u64, value: V) {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if inner
            .entries
            .insert(structure.clone(), Entry { simhash, value })
            .is_none()
        {
            inner.order.push_back(structure);
            while inner.order.len() > self.capacity {
                if let Some(old) = inner.order.pop_front() {
                    inner.entries.remove(&old);
                }
            }
        }
    }

    /// Returns the plan stored under exactly this structure.
    pub fn get(&self, structure: &str) -> Option<V> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        inner.entries.get(structure).map(|e| e.value.clone())
    }

    /// Finds the best plan for a signature: an exact structural match if
    /// there is one, otherwise the most similar entry at or above
    /// `min_similarity`.
    pub fn find(&self, signature: &Signature, min_similarity: f32) -> Option<CacheHit<V>> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = inner.entries.get(&signature.structure) {
            return Some(CacheHit {
                value: entry.value.clone(),
                structure: signature.structure.clone(),
                similarity: 1.0,
                exact: true,
            });
        }
        let bits = signature.simhash_bits();
        inner
            .entries
            .iter()
            .map(|(key, e)| (key, e, 1.0 - (bits ^ e.simhash).count_ones() as f32 / 64.0))
            .filter(|(_, _, sim)| *sim >= min_similarity)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(key, e, similarity)| CacheHit {
                value: e.value.clone(),
                structure: key.clone(),
                similarity,
                exact: false,
            })
    }

    /// Number of stored plans.
    pub fn len(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    /// True when no plans are stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sig(structure: &str, simhash: u64) -> Signature {
        Signature {
            structure: structure.into(),
            content: "c".into(),
            simhash: format!("{simhash:016x}"),
        }
    }

    #[test]
    fn exact_hit() {
        let cache = PlanCache::new(4);
        cache.insert(&sig("a", 0), "plan-a");
        let hit = cache.find(&sig("a", u64::MAX), 0.99).unwrap();
        assert!(hit.exact);
        assert_eq!(hit.value, "plan-a");
        assert_eq!(cache.get("a"), Some("plan-a"));
    }

    #[test]
    fn near_hit_picks_most_similar() {
        let cache = PlanCache::new(4);
        cache.insert(&sig("far", 0xFFFF), "far");
        cache.insert(&sig("near", 0b1), "near");
        let hit = cache.find(&sig("query", 0b11), 0.9).unwrap();
        assert!(!hit.exact);
        assert_eq!(hit.value, "near");
        assert_eq!(hit.structure, "near");
        assert!((hit.similarity - 63.0 / 64.0).abs() < f32::EPSILON);
    }

    #[test]
    fn below_threshold_misses() {
        let cache = PlanCache::new(4);
        cache.insert(&sig("a", 0), 1);
        assert_eq!(cache.find(&sig("b", u64::MAX), 0.5), None);
    }

    #[test]
    fn evicts_oldest_when_full() {
        let cache = PlanCache::new(2);
        cache.insert(&sig("a", 0), 1);
        cache.insert(&sig("b", 0), 2);
        cache.insert(&sig("c", 0), 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get("a"), None);
        assert_eq!(cache.get("c"), Some(3));
    }

    #[test]
    fn replacing_does_not_grow() {
        let cache = PlanCache::new(2);
        cache.insert(&sig("a", 0), 1);
        cache.insert(&sig("a", 0), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get("a"), Some(2));
    }
}
