//! Cooperative shutdown signaling for the HTTP server, streams, and background tasks.

use std::future::Future;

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

/// Two-stage shutdown trigger: first initiates graceful drain, second forces immediate exit.
pub(crate) trait ShutdownTrigger: Send {
    /// Resolves when graceful shutdown should begin.
    fn wait_graceful(&mut self) -> impl Future<Output = ()> + Send;

    /// Resolves if the grace period should be cut short and the server stopped immediately.
    fn wait_force(&mut self) -> impl Future<Output = ()> + Send;
}

/// Single-stage trigger used by [`crate::serve_with_shutdown`]: graceful shutdown
/// begins when the caller's future resolves, with no second force signal.
pub(crate) struct SingleShutdown<F>(Option<F>);

impl<F> SingleShutdown<F> {
    pub(crate) const fn new(shutdown: F) -> Self {
        Self(Some(shutdown))
    }
}

impl<F> ShutdownTrigger for SingleShutdown<F>
where
    F: Future<Output = ()> + Send,
{
    async fn wait_graceful(&mut self) {
        if let Some(future) = self.0.take() {
            future.await;
        }
    }

    async fn wait_force(&mut self) {
        std::future::pending::<()>().await;
    }
}

/// Two-stage trigger with independent graceful and force futures for deterministic tests.
#[cfg(test)]
pub(crate) struct TwoStageShutdown<G, F> {
    graceful: Option<G>,
    force: Option<F>,
}

#[cfg(test)]
impl<G, F> TwoStageShutdown<G, F> {
    pub(crate) const fn new(graceful: G, force: F) -> Self {
        Self {
            graceful: Some(graceful),
            force: Some(force),
        }
    }
}

#[cfg(test)]
impl<G, F> ShutdownTrigger for TwoStageShutdown<G, F>
where
    G: Future<Output = ()> + Send,
    F: Future<Output = ()> + Send,
{
    async fn wait_graceful(&mut self) {
        if let Some(future) = self.graceful.take() {
            future.await;
        }
    }

    async fn wait_force(&mut self) {
        match self.force.take() {
            Some(future) => future.await,
            None => std::future::pending().await,
        }
    }
}

/// Persistent OS signal listener registered once up front so no signal is missed
/// between the first delivery (graceful shutdown) and a second delivery (immediate stop).
#[cfg(unix)]
pub(crate) struct OsSignals {
    interrupt: Option<tokio::signal::unix::Signal>,
    terminate: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl OsSignals {
    /// Registers listeners for `SIGINT` and `SIGTERM`.
    pub(crate) fn new() -> Self {
        let interrupt =
            register_unix_signal(tokio::signal::unix::SignalKind::interrupt(), "SIGINT");
        let terminate =
            register_unix_signal(tokio::signal::unix::SignalKind::terminate(), "SIGTERM");
        Self {
            interrupt,
            terminate,
        }
    }

    async fn next_signal(&mut self) -> &'static str {
        tokio::select! {
            () = wait_unix_signal(self.interrupt.as_mut()) => "SIGINT",
            () = wait_unix_signal(self.terminate.as_mut()) => "SIGTERM",
        }
    }
}

#[cfg(unix)]
fn register_unix_signal(
    kind: tokio::signal::unix::SignalKind,
    signal_name: &'static str,
) -> Option<tokio::signal::unix::Signal> {
    match tokio::signal::unix::signal(kind) {
        Ok(signal_stream) => Some(signal_stream),
        Err(signal_error) => {
            tracing::warn!(
                signal = signal_name,
                error = %signal_error,
                "failed to listen for signal"
            );
            None
        }
    }
}

#[cfg(unix)]
async fn wait_unix_signal(signal_stream: Option<&mut tokio::signal::unix::Signal>) {
    let Some(stream) = signal_stream else {
        std::future::pending::<()>().await;
        return;
    };
    if stream.recv().await.is_none() {
        std::future::pending::<()>().await;
    }
}

/// Persistent OS signal listener for Windows `Ctrl+C` events.
#[cfg(windows)]
pub(crate) struct OsSignals {
    ctrl_c: Option<tokio::signal::windows::CtrlC>,
}

#[cfg(windows)]
impl OsSignals {
    /// Registers a listener for `SIGINT` (`Ctrl+C`).
    pub(crate) fn new() -> Self {
        let ctrl_c = match tokio::signal::windows::ctrl_c() {
            Ok(signal_stream) => Some(signal_stream),
            Err(signal_error) => {
                tracing::warn!(
                    signal = "SIGINT",
                    error = %signal_error,
                    "failed to listen for signal"
                );
                None
            }
        };
        Self { ctrl_c }
    }

    async fn next_signal(&mut self) -> &'static str {
        let Some(stream) = self.ctrl_c.as_mut() else {
            std::future::pending::<()>().await;
            return "SIGINT";
        };
        if stream.recv().await.is_none() {
            std::future::pending::<()>().await;
        }
        "SIGINT"
    }
}

/// Fallback OS signal listener for targets without Unix or Windows signals.
#[cfg(not(any(unix, windows)))]
pub(crate) struct OsSignals;

#[cfg(not(any(unix, windows)))]
impl OsSignals {
    pub(crate) const fn new() -> Self {
        Self
    }

    async fn next_signal(&mut self) -> &'static str {
        std::future::pending::<()>().await;
        "SIGINT"
    }
}

impl ShutdownTrigger for OsSignals {
    async fn wait_graceful(&mut self) {
        let signal_name = self.next_signal().await;
        tracing::info!(
            signal = signal_name,
            "received signal; starting graceful shutdown"
        );
    }

    async fn wait_force(&mut self) {
        let signal_name = self.next_signal().await;
        tracing::warn!(
            signal = signal_name,
            "received second signal; stopping immediately"
        );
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
