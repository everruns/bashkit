//! The timer an embedder supplies, for executors bashkit has no timer for.
//!
//! Important decision: bashkit waits on tokio's timer natively and on
//! `setTimeout` in a JS host. An embedder that drives bashkit with an executor
//! of its own, such as a wasm component whose host has its own event loop,
//! has a timer that bashkit cannot reach. Without one, a sleep blocks the
//! thread, and with it every other task of that executor, and a timeout fires
//! only when bashkit is polled. So the embedder may hand bashkit its timer,
//! once, for the whole process: the executor is the process's too. Every
//! sleep and timeout in bashkit then waits on it, on every target.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::Duration;

use super::TimeoutElapsed;

/// A timer that bashkit's sleeps and timeouts wait on. An embedder that
/// drives bashkit with an executor of its own supplies one with
/// [`set_timer`].
///
/// The future must wake its task when it completes, as any future does: a
/// timeout fires when it does, even if the work it bounds never wakes the
/// task.
pub trait Timer: Send + Sync + 'static {
    /// A future that completes once `duration` has passed.
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

static TIMER: OnceLock<Box<dyn Timer>> = OnceLock::new();

/// Makes `timer` the one every sleep and timeout in bashkit waits on, for the
/// rest of the process. Call it before running any script.
///
/// Without it, bashkit uses tokio's timer natively, `setTimeout` in a JS
/// host, and tokio's on WASI when a tokio runtime is running. Elsewhere it has
/// none: a sleep blocks the thread, stopping at the nearest timeout, and a
/// timeout fires only when bashkit is polled.
///
/// # Errors
///
/// [`TimerAlreadySet`] if a timer was set before. That one stays.
pub fn set_timer(timer: impl Timer) -> Result<(), TimerAlreadySet> {
    TIMER.set(Box::new(timer)).map_err(|_| TimerAlreadySet)
}

/// [`set_timer`] was called before.
#[derive(Debug)]
pub struct TimerAlreadySet;

impl fmt::Display for TimerAlreadySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a timer was set before")
    }
}

impl std::error::Error for TimerAlreadySet {}

/// The timer the embedder set, if any.
pub(super) fn supplied() -> Option<&'static dyn Timer> {
    TIMER.get().map(|timer| &**timer)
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
