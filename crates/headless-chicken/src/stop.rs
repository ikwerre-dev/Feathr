//! Ends work on other threads when nobody waits for it any more.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

/// Held by whoever waits for the work. Dropping it, as happens when a client
/// disconnects, stops the work.
#[derive(Debug)]
pub(crate) struct Leash {
    stop: Stop,
    /// Only here to be dropped, which wakes [`Stop::wait`].
    _held: watch::Sender<()>,
}

/// Tells the worker when to stop.
#[derive(Debug, Clone)]
pub(crate) struct Stop {
    flag: Arc<AtomicBool>,
    held: watch::Receiver<()>,
}

impl Leash {
    pub(crate) fn new() -> Self {
        let (sender, held) = watch::channel(());
        Self {
            stop: Stop {
                flag: Arc::default(),
                held,
            },
            _held: sender,
        }
    }

    pub(crate) fn stop(&self) -> Stop {
        self.stop.clone()
    }
}

impl Drop for Leash {
    fn drop(&mut self) {
        self.stop.flag.store(true, Ordering::Relaxed);
    }
}

impl Stop {
    /// Becomes `true` when it is time to stop.
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    pub(crate) fn is_set(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }

    /// Returns when it is time to stop.
    pub(crate) async fn wait(&mut self) {
        while self.held.changed().await.is_ok() {}
    }
}
