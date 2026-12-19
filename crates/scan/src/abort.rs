//! A one-way "stop now" signal, set by Ctrl-C, checked before every control point write and
//! raced against the inspection's reads and subscriptions and every wait for a notification.

use tokio::sync::watch;

/// Sets an [`Abort`].
#[derive(Debug, Clone)]
pub struct AbortHandle(watch::Sender<bool>);

impl AbortHandle {
    /// Raises the signal. Every [`Abort`] sees it from now on.
    pub fn abort(&self) {
        self.0.send_replace(true);
    }
}

/// The receiving side of the signal.
#[derive(Debug, Clone)]
pub struct Abort {
    rx: watch::Receiver<bool>,
    // Keeps the channel open for `never`, so `wait` does not see a closed channel.
    _keep: Option<watch::Sender<bool>>,
}

impl Abort {
    /// A linked handle and signal.
    #[must_use]
    pub fn new() -> (AbortHandle, Self) {
        let (tx, rx) = watch::channel(false);
        (AbortHandle(tx), Self { rx, _keep: None })
    }

    /// A signal that is never raised.
    #[must_use]
    pub fn never() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            rx,
            _keep: Some(tx),
        }
    }

    /// Whether the signal has been raised.
    #[must_use]
    pub fn is_set(&self) -> bool {
        *self.rx.borrow()
    }

    /// Completes once the signal is raised. Never completes if every handle is dropped first.
    pub async fn wait(&mut self) {
        if self.rx.wait_for(|set| *set).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn handle_raises_signal() {
        let (handle, mut abort) = Abort::new();
        assert!(!abort.is_set());
        handle.abort();
        assert!(abort.is_set());
        abort.wait().await;
    }

    #[tokio::test(start_paused = true)]
    async fn never_stays_clear() {
        let mut abort = Abort::never();
        let waited = tokio::time::timeout(std::time::Duration::from_secs(3600), abort.wait()).await;
        assert!(waited.is_err());
        assert!(!abort.is_set());
    }
}
