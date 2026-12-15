//! Giving up on a connection attempt.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;

use futures::future::{Either, select};
use tokio::sync::watch;

use crate::transport::TransportError;

/// Ends a [`connect_cancellable`](super::connect_cancellable) from another thread. Clones belong to the same attempt.
#[derive(Clone, Debug)]
pub struct CancelToken(Arc<watch::Sender<bool>>);

impl Default for CancelToken {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(false)))
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the attempt to end, and returns at once. A token stays cancelled, so each attempt needs a new one.
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    pub(super) fn check(&self) -> Result<(), TransportError> {
        if self.is_cancelled() { Err(cancelled()) } else { Ok(()) }
    }

    /// Waits for `work` unless the token is cancelled first. `work` is then dropped where it stands, so anything it
    /// leaves behind is for the caller to clean up.
    pub(super) async fn unless_cancelled<T>(&self, work: impl Future<Output = T>) -> Result<T, TransportError> {
        let mut changes = self.0.subscribe();
        match select(pin!(changes.wait_for(|cancelled| *cancelled)), pin!(work)).await {
            Either::Left(_) => Err(cancelled()),
            Either::Right((result, _)) => Ok(result),
        }
    }
}

fn cancelled() -> TransportError {
    TransportError::Other("Connecting was cancelled.".into())
}
