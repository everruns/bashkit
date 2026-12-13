//! The timer an embedder supplies, for executors bashkit has no timer for.
//!
//! Important decision: bashkit waits on tokio's timer natively and on
//! `setTimeout` in a JS host. An embedder that drives bashkit with an executor
//! of its own, such as a wasm component whose host has its own event loop,
//! has a timer that bashkit cannot reach. Without one, a sleep blocks the
//! thread, and with it every other task of that executor, and a timeout fires
//! only when bashkit is polled. So the embedder may hand its timer to a
//! `Bash` through its builder. The timer belongs to that instance, not to the
//! process: one process may run many instances, each with its own timer, or
//! a fake one in a test. Every sleep and timeout of the instance then waits on
//! it, on every target.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use super::TimeoutElapsed;

/// A timer that a `Bash` instance's sleeps and timeouts wait on. An embedder
/// that drives bashkit with an executor of its own gives that executor's
/// timer to [`BashBuilder::timer`](crate::BashBuilder::timer).
///
/// The future must wake its task when it completes, as any future does: a
/// timeout fires when it does, even if the work it bounds never wakes the
/// task.
pub trait Timer: Send + Sync + 'static {
    /// A future that completes once `duration` has passed.
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// The timer one instance waits on: the one its builder was given, if any,
/// and otherwise the target's own.
#[derive(Clone, Default)]
pub(crate) struct InstanceTimer(Option<Arc<dyn Timer>>);

impl InstanceTimer {
    pub(crate) fn new(timer: Arc<dyn Timer>) -> Self {
        Self(Some(timer))
    }

    /// Waits on the supplied timer, or on the target's (see [`super::sleep`]).
    pub(crate) async fn sleep(&self, duration: Duration) {
        match &self.0 {
            Some(timer) => timer.sleep(duration).await,
            None => super::sleep(duration).await,
        }
    }

    /// Races `future` against the supplied timer, or against the target's
    /// (see [`super::timeout`]).
    pub(crate) async fn timeout<F: Future>(
        &self,
        duration: Duration,
        future: F,
    ) -> Result<F::Output, TimeoutElapsed> {
        match &self.0 {
            Some(timer) => race(future, timer.sleep(duration)).await,
            None => super::timeout(duration, future).await,
        }
    }

    /// Whether this instance waits on a timer: the supplied one, or the
    /// target's (see [`super::target_has_timer`]).
    pub(crate) fn has_timer(&self) -> bool {
        self.0.is_some() || super::target_has_timer()
    }
}

/// Races `future` against `timer`. The future is polled first, so it is never
/// polled again once it completes, and wins a tie.
pub(super) async fn race<F: Future>(
    future: F,
    timer: impl Future<Output = ()>,
) -> Result<F::Output, TimeoutElapsed> {
    use futures_util::future::{Either, select};

    futures_util::pin_mut!(future, timer);
    match select(future, timer).await {
        Either::Left((output, _)) => Ok(output),
        Either::Right(_) => Err(TimeoutElapsed),
    }
}
