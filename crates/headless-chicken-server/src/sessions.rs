//! Live browser session registry, owner isolation, and background idle reaping.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use headless_chicken::{Error, Session};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::limit::ClientAddr;
use crate::shutdown::ShutdownSignal;
use crate::{ApiError, ApiErrorBody};

/// Most live sessions at once.
pub const MAX_SESSIONS: usize = 16;
/// Most live sessions one client may have on a server with a rate limit.
pub const SESSIONS_PER_CLIENT: usize = 3;
/// Sessions unused for this long are ended.
pub const SESSION_IDLE: Duration = Duration::from_secs(600);

/// How often the server checks for idle sessions when no session requests arrive.
pub(crate) const REAP_INTERVAL: Duration = Duration::from_secs(30);

struct OpenSession {
    session: Session,
    last_used: Instant,
    owner: ClientAddr,
}

/// Live sessions indexed by opaque ID.
///
/// Idle entries are pruned lazily on access and periodically by [`spawn_reaper`]
/// so abandoned OS threads and `QuickJS` runtimes do not linger when traffic stops.
pub(crate) struct Sessions {
    entries: Mutex<HashMap<String, OpenSession>>,
    idle_timeout: Duration,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::new(SESSION_IDLE)
    }
}

impl Sessions {
    /// Creates a registry that evicts sessions idle for at least `idle_timeout`.
    pub(crate) fn new(idle_timeout: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            idle_timeout,
        }
    }

    /// Inserts a session if both per-client (`max_per_client`) and global limits allow.
    pub(crate) fn insert(
        &self,
        session: Session,
        owner: ClientAddr,
        max_per_client: usize,
    ) -> Result<String, ApiError> {
        let session_id = generate_session_id()?;
        let (outcome, expired) = {
            let mut entries = self.lock_entries();
            let expired = prune_locked(&mut entries, self.idle_timeout);
            let outcome = check_capacity(&entries, owner, max_per_client).map(|()| {
                let open_session = OpenSession {
                    session,
                    last_used: Instant::now(),
                    owner,
                };
                entries.insert(session_id.clone(), open_session);
                session_id
            });
            drop(entries);
            (outcome, expired)
        };
        drop(expired);
        outcome
    }

    /// Looks up a session and refreshes its idle timer.
    ///
    /// When `required_owner` is `Some`, returns `session_not_found` for any
    /// session owned by another client without refreshing its idle timer.
    pub(crate) fn get(
        &self,
        session_id: &str,
        required_owner: Option<ClientAddr>,
    ) -> Result<Session, ApiError> {
        let (found, expired) = {
            let mut entries = self.lock_entries();
            let expired = prune_locked(&mut entries, self.idle_timeout);
            let matched = entries
                .get_mut(session_id)
                .filter(|open_session| owner_matches(open_session.owner, required_owner))
                .map(|open_session| {
                    open_session.last_used = Instant::now();
                    open_session.session.clone()
                });
            drop(entries);
            (matched, expired)
        };
        drop(expired);
        found.ok_or_else(session_not_found)
    }

    /// Removes a session if it exists and matches `required_owner` (when set).
    pub(crate) fn remove(&self, session_id: &str, required_owner: Option<ClientAddr>) -> bool {
        let (removed, expired) = {
            let mut entries = self.lock_entries();
            let expired = prune_locked(&mut entries, self.idle_timeout);
            let allowed = entries
                .get(session_id)
                .is_some_and(|open_session| owner_matches(open_session.owner, required_owner));
            let removed = if allowed {
                entries.remove(session_id)
            } else {
                None
            };
            (removed, expired)
        };
        drop(expired);
        let was_removed = removed.is_some();
        drop(removed);
        was_removed
    }

    /// Evicts every session that has been idle for at least `idle_timeout`.
    pub(crate) fn evict_idle(&self) -> usize {
        let expired = {
            let mut entries = self.lock_entries();
            prune_locked(&mut entries, self.idle_timeout)
        };
        let evicted_count = expired.len();
        drop(expired);
        evicted_count
    }

    /// Drops every stored session so its worker thread exits cleanly on shutdown.
    pub(crate) fn clear(&self) -> usize {
        let drained = {
            let mut entries = self.lock_entries();
            std::mem::take(&mut *entries)
        };
        let drained_count = drained.len();
        drop(drained);
        drained_count
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock_entries().len()
    }

    fn lock_entries(&self) -> MutexGuard<'_, HashMap<String, OpenSession>> {
        // Recover from poisoning; every mutation leaves the map structurally valid.
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Spawns a periodic reaper that evicts idle sessions until `shutdown` triggers
/// or all strong references to `sessions` are dropped.
pub(crate) fn spawn_reaper(
    sessions: Weak<Sessions>,
    interval: Duration,
    mut shutdown: ShutdownSignal,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Skip the zero-delay initial tick; newly started servers have nothing to reap.
        ticker.tick().await;
        loop {
            tokio::select! {
                biased;
                () = shutdown.wait() => break,
                _ = ticker.tick() => {
                    if !reap_once(&sessions) {
                        break;
                    }
                }
            }
        }
    })
}

/// Error returned when a session does not exist, expired, or belongs to another client.
pub(crate) fn session_not_found() -> ApiError {
    ApiError {
        retry_after: None,
        status: StatusCode::NOT_FOUND,
        body: ApiErrorBody {
            code: "session_not_found",
            message: "no such session (it may have expired)".into(),
        },
    }
}

fn reap_once(sessions: &Weak<Sessions>) -> bool {
    let Some(active_sessions) = sessions.upgrade() else {
        return false;
    };
    let evicted = active_sessions.evict_idle();
    if evicted > 0 {
        tracing::debug!(evicted, "evicted idle browser sessions");
    }
    true
}

fn owner_matches(session_owner: ClientAddr, required_owner: Option<ClientAddr>) -> bool {
    required_owner.is_none_or(|caller| session_owner == caller)
}

fn check_capacity(
    entries: &HashMap<String, OpenSession>,
    owner: ClientAddr,
    max_per_client: usize,
) -> Result<(), ApiError> {
    let client_count = entries
        .values()
        .filter(|open_session| open_session.owner == owner)
        .count();
    if client_count >= max_per_client {
        return Err(too_many_sessions(format!(
            "at most {max_per_client} sessions each; end one first"
        )));
    }
    if entries.len() >= MAX_SESSIONS {
        return Err(too_many_sessions(format!(
            "at most {MAX_SESSIONS} sessions; end one first"
        )));
    }
    Ok(())
}

const fn too_many_sessions(message: String) -> ApiError {
    ApiError {
        retry_after: None,
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiErrorBody {
            code: "too_many_sessions",
            message,
        },
    }
}

fn prune_locked(
    entries: &mut HashMap<String, OpenSession>,
    idle_timeout: Duration,
) -> Vec<OpenSession> {
    let expired_ids: Vec<String> = entries
        .iter()
        .filter(|(_, open_session)| open_session.last_used.elapsed() >= idle_timeout)
        .map(|(session_id, _)| session_id.clone())
        .collect();
    let mut expired_sessions = Vec::with_capacity(expired_ids.len());
    for session_id in expired_ids {
        if let Some(removed) = entries.remove(&session_id) {
            expired_sessions.push(removed);
        }
    }
    expired_sessions
}

/// 128 random bits from the operating system.
fn generate_session_id() -> Result<String, ApiError> {
    let mut random_bytes = [0u8; 16];
    getrandom::fill(&mut random_bytes)
        .map_err(|entropy_error| Error::Session(entropy_error.to_string()))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(random_bytes)))
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
