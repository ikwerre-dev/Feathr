//! Cooperative shutdown signaling for the HTTP server, streams, and background tasks.

use tokio::sync::watch;

/// Broadcasts shutdown to active streams and background tasks.
///
/// Dropping the coordinator also signals shutdown so cancelled server tasks
/// never leave spawned stream or reaper tasks behind.
pub(crate) struct ShutdownCoordinator {
    sender: watch::Sender<bool>,
}

impl ShutdownCoordinator {
    /// Creates an untriggered shutdown coordinator.
    pub(crate) fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self { sender }
    }

    /// Creates a receiver that resolves once shutdown is triggered.
    pub(crate) fn signal(&self) -> ShutdownSignal {
        ShutdownSignal {
            receiver: Some(self.sender.subscribe()),
        }
    }

    /// Notifies all listeners that shutdown has started. Idempotent.
    pub(crate) fn trigger(&self) {
        self.sender.send_replace(true);
    }
}

impl Drop for ShutdownCoordinator {
    fn drop(&mut self) {
        self.trigger();
    }
}

/// Receiver side of [`ShutdownCoordinator`].
#[derive(Clone, Debug)]
pub(crate) struct ShutdownSignal {
    receiver: Option<watch::Receiver<bool>>,
}

impl ShutdownSignal {
    /// A signal that never triggers, used by standalone routers without `serve`.
    pub(crate) const fn never() -> Self {
        Self { receiver: None }
    }

    /// True once shutdown has been signaled.
    pub(crate) fn is_triggered(&self) -> bool {
        let Some(receiver) = &self.receiver else {
            return false;
        };
        *receiver.borrow()
    }

    /// Resolves once shutdown has been signaled (immediately if already triggered).
    pub(crate) async fn wait(&mut self) {
        let Some(receiver) = self.receiver.as_mut() else {
            std::future::pending::<()>().await;
            return;
        };
        if *receiver.borrow_and_update() {
            return;
        }
        loop {
            match receiver.changed().await {
                Ok(()) if *receiver.borrow_and_update() => return,
                Ok(()) => {}
                Err(_) => return,
            }
        }
    }
}

/// Resolves when the process receives `SIGINT` or, on Unix, `SIGTERM`.
pub(crate) async fn os_signal() {
    let interrupt = async {
        if let Err(signal_error) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %signal_error, "failed to listen for SIGINT");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal_stream) => {
                signal_stream.recv().await;
            }
            Err(signal_error) => {
                tracing::warn!(error = %signal_error, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => tracing::info!("received SIGINT; starting graceful shutdown"),
        () = terminate => tracing::info!("received SIGTERM; starting graceful shutdown"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn should_wake_all_waiters_when_triggered() {
        let coordinator = ShutdownCoordinator::new();
        let mut first_signal = coordinator.signal();
        let mut second_signal = coordinator.signal();
        assert!(!first_signal.is_triggered());

        coordinator.trigger();
        coordinator.trigger();

        assert!(first_signal.is_triggered());
        assert!(second_signal.is_triggered());
        let first = tokio::time::timeout(Duration::from_millis(100), first_signal.wait()).await;
        let second = tokio::time::timeout(Duration::from_millis(100), second_signal.wait()).await;
        assert!(first.is_ok());
        assert!(second.is_ok());
    }

    #[tokio::test]
    async fn should_resolve_immediately_when_subscribed_after_trigger() {
        let coordinator = ShutdownCoordinator::new();
        coordinator.trigger();

        let mut late_signal = coordinator.signal();
        assert!(late_signal.is_triggered());
        let waited = tokio::time::timeout(Duration::from_millis(100), late_signal.wait()).await;
        assert!(waited.is_ok());
    }

    #[tokio::test]
    async fn should_trigger_waiters_when_coordinator_is_dropped_without_calling_trigger() {
        let coordinator = ShutdownCoordinator::new();
        let mut signal = coordinator.signal();
        drop(coordinator);

        assert!(signal.is_triggered());
        let waited = tokio::time::timeout(Duration::from_millis(100), signal.wait()).await;
        assert!(waited.is_ok());
    }

    #[tokio::test]
    async fn should_never_resolve_for_standalone_router_signal() {
        let mut signal = ShutdownSignal::never();
        assert!(!signal.is_triggered());
        let waited = tokio::time::timeout(Duration::from_millis(25), signal.wait()).await;
        assert!(waited.is_err());
    }
}
