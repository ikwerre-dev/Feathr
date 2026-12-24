//! Lets the first request to a host connect before others try.
//!
//! Whether a host speaks HTTP/2, where one connection carries every request,
//! is only known after the TLS handshake. Without waiting for the first one,
//! forty scripts on a page would open forty connections.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hyper::Uri;
use tokio::sync::OwnedMutexGuard;

/// Hosts remembered; past this many, all are forgotten.
const MAX_HOSTS: usize = 1024;

/// Longest a request waits for the ones before it. If the first connection
/// stalls, the others try on their own.
const PATIENCE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Host {
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Its connections cannot be shared, or it could not be reached.
    alone: AtomicBool,
}

/// What is known about the `https` hosts of a client.
#[derive(Default)]
pub(crate) struct Gate(Mutex<HashMap<String, Arc<Host>>>);

/// Permission to use, or open, the connection to a host. The next request
/// gets its turn when this is dropped.
pub(crate) struct Turn {
    host: Arc<Host>,
    _guard: OwnedMutexGuard<()>,
}

impl Turn {
    /// Records whether others can share the connection.
    pub(crate) fn connected(self, shared: bool) {
        self.host.alone.store(!shared, Ordering::Relaxed);
    }
}

impl Gate {
    /// Records that a host answered over HTTP/2 after all.
    pub(crate) fn shared(&self, uri: &Uri) {
        let hosts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(host) = uri.authority().and_then(|a| hosts.get(a.as_str())) {
            host.alone.store(false, Ordering::Relaxed);
        }
    }

    /// Waits until it is known whether a connection to the host of `uri` can
    /// be shared. `None` when there is nothing to wait for: the host needs a
    /// connection per request, is slow to connect, or could not be reached last time.
    pub(crate) async fn turn(&self, uri: &Uri) -> Option<Turn> {
        if uri.scheme_str() != Some("https") {
            return None;
        }
        let host = {
            let mut hosts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if hosts.len() >= MAX_HOSTS {
                hosts.clear();
            }
            Arc::clone(hosts.entry(uri.authority()?.to_string()).or_default())
        };
        if host.alone.load(Ordering::Relaxed) {
            return None;
        }
        let turn = Arc::clone(&host.turn).lock_owned();
        let guard = tokio::time::timeout(PATIENCE, turn).await.ok()?;
        // The request before this one may have found out.
        (!host.alone.load(Ordering::Relaxed)).then_some(Turn {
            host,
            _guard: guard,
        })
    }
}
