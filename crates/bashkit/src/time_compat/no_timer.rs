//! What bashkit does with no timer: when the instance was given none
//! (`BashBuilder::timer`), and either the target has none (non-JS wasm) or no
//! tokio runtime is running on the polling thread (native, WASI). A sleep
//! blocks the thread, and a timeout checks its budget each time it polls the
//! future.
//!
//! Decision: the active deadline and cancel tokens live in thread-locals, set
//! only for the duration of one synchronous `poll` and restored on return.
//! A sleep reads them inside that same call stack, so an executor that moves
//! the task to another thread between polls is fine: each poll sets them
//! again on the thread it runs on. Only a sleep polled outside the timeout's
//! poll (a separately spawned task) would miss them, and bashkit spawns no
//! tasks without a tokio runtime.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Instant, TimeoutElapsed};

thread_local! {
    /// The nearest end of the [`budget_timeout`]s polling on this thread, if
    /// any. A [`blocking_sleep`] stops there, where a timer would have fired.
    static ACTIVE_DEADLINE: std::cell::Cell<Option<Instant>> =
        const { std::cell::Cell::new(None) };

    /// Cancel tokens of the executions polling on this thread (see
    /// [`observe_cancel`]). A [`blocking_sleep`] stops early once one is set.
    static ACTIVE_CANCEL: std::cell::RefCell<Vec<Arc<AtomicBool>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// How long a blocking sleep blocks before it looks at the cancel tokens
/// again. Matches the 10 ms cancel poll used where there is a timer.
const CANCEL_CHECK: Duration = Duration::from_millis(10);

/// Sleep without a timer, by blocking the thread.
///
/// With no timer, nothing wakes a pending future, and the single-poll driver
/// of the non-JS embedders (`now_or_never`) never comes back to one. So those
/// embedders spin on the host clock. WASI sleeps the thread: outside a tokio
/// runtime, `tokio::time::sleep` panics ("there is no reactor running").
///
/// THREAT[TM-DOS-057]: nothing interrupts a blocked thread, so the sleep stops
/// at the nearest active deadline: the execution timeout, or a `timeout`
/// command inside it. Stopped there, it does not complete, just as a timer
/// future dropped by its timeout does not. So the commands after it do not
/// run, and the timeout polling it fires. If a later poll brings a later
/// deadline (an input wait left out of the budget), it sleeps on.
pub(super) async fn blocking_sleep(duration: Duration) {
    use std::task::Poll;

    let end = from_now(duration);
    std::future::poll_fn(move |cx| {
        let stop = ACTIVE_DEADLINE
            .get()
            .map_or(end, |deadline| deadline.min(end));
        if block_until(stop) && stop == end {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

/// Block the thread until `stop`, or until an active cancel token is set.
/// Returns whether it reached `stop`.
fn block_until(stop: Instant) -> bool {
    loop {
        if cancel_requested() {
            return false;
        }
        let Some(left) = stop.checked_duration_since(Instant::now()) else {
            return true;
        };
        if left.is_zero() {
            return true;
        }
        let slice = if has_cancel_tokens() {
            left.min(CANCEL_CHECK)
        } else {
            left
        };
        block_for(slice);
    }
}

/// Block the thread for `duration`.
fn block_for(duration: Duration) {
    // The non-JS embedders have no other thread, so spin on the host clock.
    #[cfg(all(
        target_family = "wasm",
        target_os = "unknown",
        not(feature = "wasm_js")
    ))]
    {
        let until = Instant::now() + duration;
        while Instant::now() < until {
            std::hint::spin_loop();
        }
    }

    #[cfg(not(all(
        target_family = "wasm",
        target_os = "unknown",
        not(feature = "wasm_js")
    )))]
    std::thread::sleep(duration);
}

fn has_cancel_tokens() -> bool {
    ACTIVE_CANCEL.with_borrow(|tokens| !tokens.is_empty())
}

fn cancel_requested() -> bool {
    ACTIVE_CANCEL.with_borrow(|tokens| tokens.iter().any(|t| t.load(Ordering::Relaxed)))
}

/// See [`super::observe_cancel`]: while `future` is polled, `tokens` are
/// active, so a [`blocking_sleep`] inside stops early once one is set. Another
/// thread (an embedder's cancel button) can set a token while this one is
/// blocked; the stopped sleep returns `Pending` and the caller's cancel branch
/// sees the token on the next poll.
pub(super) async fn observe_cancel<F: Future>(
    tokens: Vec<Arc<AtomicBool>>,
    future: F,
) -> F::Output {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(move |cx| {
        let _active = ActiveCancel::enter(&tokens);
        future.as_mut().poll(cx)
    })
    .await
}

/// Makes cancel tokens active until dropped.
struct ActiveCancel {
    outer_len: usize,
}

impl ActiveCancel {
    fn enter(tokens: &[Arc<AtomicBool>]) -> Self {
        ACTIVE_CANCEL.with_borrow_mut(|active| {
            let outer_len = active.len();
            active.extend(tokens.iter().cloned());
            Self { outer_len }
        })
    }
}

impl Drop for ActiveCancel {
    fn drop(&mut self) {
        ACTIVE_CANCEL.with_borrow_mut(|active| active.truncate(self.outer_len));
    }
}

/// The instant `duration` from now. A duration past a century counts as one,
/// so that the sum cannot overflow the clock.
fn from_now(duration: Duration) -> Instant {
    const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
    Instant::now() + duration.min(CENTURY)
}

/// [`timeout`](super::timeout) with no timer: the budget is the wall-clock
/// time since the first poll. See [`budget_timeout`].
///
/// Used where there is no timer: on the non-JS embedders, and on WASI outside
/// a tokio runtime, unless the instance was given a timer.
pub(super) async fn deadline_timeout<F: Future>(
    duration: Duration,
    future: F,
) -> Result<F::Output, TimeoutElapsed> {
    let start = Instant::now();
    budget_timeout(duration, move || start.elapsed(), future).await
}

/// Race a future against a time budget with no timer: poll the future, then
/// ask `spent` how much of the budget is used. Without timers there is nothing
/// to race against, so a still-pending future past the budget is the timeout.
///
/// While the future is polled, the budget's end is the active deadline, if it
/// is nearer than an outer one, so a [`blocking_sleep`] inside stops there.
///
/// The budget is checked only when the future is polled. A future that returns
/// `Pending` and is never woken (a custom builtin or filesystem waiting on
/// something that never comes) is not polled again, so it does not time out.
/// Such futures must wake their task; nothing else can, without a timer. An
/// embedder that has one gives it to the instance (`BashBuilder::timer`),
/// and the timeout then fires on it.
pub(super) async fn budget_timeout<F: Future>(
    duration: Duration,
    spent: impl Fn() -> Duration,
    future: F,
) -> Result<F::Output, TimeoutElapsed> {
    use std::pin::pin;
    use std::task::Poll;

    let mut future = pin!(future);
    std::future::poll_fn(move |cx| {
        let result = {
            let _active = ActiveDeadline::enter(from_now(duration.saturating_sub(spent())));
            future.as_mut().poll(cx)
        };
        // A non-yielding operation may have consumed the remaining budget
        // before returning Ready, so deadline precedence must be checked
        // after every poll, not only after Pending. Decision: here the
        // deadline wins a tie, unlike a timer race (`timer::race`), where
        // the future wins. With a timer, the timer fires on its own, so an
        // overrun is bounded by one poll; here nothing fires, and a single
        // poll can run arbitrarily long (one blocking poll is the whole
        // script on the non-JS embedders), so its result past the budget
        // is the timeout.
        if spent() >= duration {
            Poll::Ready(Err(TimeoutElapsed))
        } else {
            result.map(Ok)
        }
    })
    .await
}

/// Makes a deadline the active one, if it is nearer, until dropped.
struct ActiveDeadline {
    outer: Option<Instant>,
}

impl ActiveDeadline {
    fn enter(end: Instant) -> Self {
        let outer = ACTIVE_DEADLINE.get();
        ACTIVE_DEADLINE.set(Some(outer.map_or(end, |outer| outer.min(end))));
        Self { outer }
    }
}

impl Drop for ActiveDeadline {
    fn drop(&mut self) {
        ACTIVE_DEADLINE.set(self.outer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use std::cell::Cell;

    // WASI embedders may drive bashkit with no tokio runtime, so the timeout
    // they get must work outside one: polled once, with no runtime here.
    #[test]
    fn deadline_timeout_needs_no_runtime() {
        let ready = deadline_timeout(Duration::from_secs(60), async { 7 }).now_or_never();
        assert!(matches!(ready, Some(Ok(7))), "{ready:?}");

        let expired = deadline_timeout(Duration::ZERO, std::future::pending::<()>()).now_or_never();
        assert!(matches!(expired, Some(Err(TimeoutElapsed))), "{expired:?}");
    }

    // TM-DOS-057: a sleep longer than the timeout around it stops at the
    // timeout, and the command after it does not run.
    #[test]
    fn sleep_stops_at_the_deadline_and_what_follows_does_not_run() {
        let after = Cell::new(false);
        let start = Instant::now();
        let result = deadline_timeout(Duration::from_millis(20), async {
            blocking_sleep(Duration::from_secs(5)).await;
            after.set(true);
        })
        .now_or_never();
        assert!(matches!(result, Some(Err(TimeoutElapsed))), "{result:?}");
        assert!(!after.get(), "the command after the sleep ran");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    // A `timeout` command inside the execution timeout: the sleep stops at the
    // nearer deadline, the inner one, and the outer timeout carries on.
    #[test]
    fn sleep_stops_at_the_nearest_of_nested_deadlines() {
        let start = Instant::now();
        let result = deadline_timeout(Duration::from_secs(5), async {
            let inner = deadline_timeout(
                Duration::from_millis(20),
                blocking_sleep(Duration::from_secs(5)),
            )
            .await;
            // The outer deadline is active again.
            let active = ACTIVE_DEADLINE.get();
            (inner.is_err(), active)
        })
        .now_or_never();
        let Some(Ok((true, Some(outer)))) = result else {
            panic!("{result:?}");
        };
        assert!(outer > Instant::now() + Duration::from_secs(1), "{outer:?}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(ACTIVE_DEADLINE.get(), None);
    }

    #[test]
    fn sleep_outside_a_timeout_runs_in_full() {
        let start = Instant::now();
        assert_eq!(
            blocking_sleep(Duration::from_millis(30)).now_or_never(),
            Some(())
        );
        assert!(start.elapsed() >= Duration::from_millis(30));
    }

    // A terminal leaves its input waits out of the budget. A future that ends
    // after a wait longer than the budget returns its output. It once timed
    // out and was polled again, which panicked ("`async fn` resumed after
    // completion").
    #[test]
    fn budget_timeout_leaves_out_what_spent_does_not_count() {
        let excluded = Cell::new(Duration::ZERO);
        let start = Instant::now();
        let spent = || start.elapsed().saturating_sub(excluded.get());
        let input = async {
            let wait = Instant::now();
            std::thread::sleep(Duration::from_millis(40));
            excluded.set(wait.elapsed());
            7
        };
        let result = budget_timeout(Duration::from_millis(20), spent, input).now_or_never();
        assert!(matches!(result, Some(Ok(7))), "{result:?}");
    }

    // A cancel token set from another thread while the sleep blocks this one
    // stops the sleep early. It does not complete, so what follows does not
    // run, and the caller's cancel branch sees the token on the next poll.
    #[test]
    fn active_cancel_token_stops_a_blocking_sleep_early() {
        let token = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&token);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            setter.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        let poll =
            observe_cancel(vec![token], blocking_sleep(Duration::from_secs(5))).now_or_never();
        assert_eq!(poll, None, "the sleep completed");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert!(!has_cancel_tokens(), "tokens stayed active after the poll");
    }
}
