//! Plans on a server shared by strangers.
//!
//! A plan is sent back to whoever opens a similar page. That is the point on
//! your own server, but on a public one anybody could put words into other
//! visitors' reports, so there each client address only gets its own.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use headless_chicken::{PlanMatch, Signature};

use crate::limit::ClientAddr;

/// Largest plan accepted, as JSON.
pub(crate) const MAX_PLAN_BYTES: usize = 16 * 1024;
/// Most plans kept for all clients together; the oldest go first.
const MAX_PLANS: usize = 1024;
/// Least similarity of a match, as in the browser's own plan cache.
const SIMILARITY: f32 = 0.9;

struct Entry {
    owner: ClientAddr,
    signature: Signature,
    plan: serde_json::Value,
}

#[derive(Default)]
pub(crate) struct ClientPlans(Mutex<VecDeque<Entry>>);

impl ClientPlans {
    fn lock(&self) -> MutexGuard<'_, VecDeque<Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn insert(&self, owner: ClientAddr, signature: Signature, plan: serde_json::Value) {
        let mut plans = self.lock();
        plans.retain(|e| e.owner != owner || e.signature.structure != signature.structure);
        if plans.len() >= MAX_PLANS {
            plans.pop_front();
        }
        plans.push_back(Entry {
            owner,
            signature,
            plan,
        });
    }

    pub(crate) fn get(&self, owner: ClientAddr, structure: &str) -> Option<serde_json::Value> {
        self.lock()
            .iter()
            .find(|e| e.owner == owner && e.signature.structure == structure)
            .map(|e| e.plan.clone())
    }

    pub(crate) fn find(&self, owner: ClientAddr, page: &Signature) -> Option<PlanMatch> {
        let plans = self.lock();
        let (similarity, entry) = plans
            .iter()
            .filter(|e| e.owner == owner)
            .map(|e| {
                let exact = e.signature.structure == page.structure;
                (
                    if exact {
                        1.0
                    } else {
                        e.signature.similarity(page)
                    },
                    e,
                )
            })
            .filter(|(similarity, _)| *similarity >= SIMILARITY)
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        Some(PlanMatch {
            structure: entry.signature.structure.clone(),
            similarity,
            exact: entry.signature.structure == page.structure,
            plan: entry.plan.clone(),
        })
    }
}
