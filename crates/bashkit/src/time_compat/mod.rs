//! Cross-platform `Instant`/`SystemTime`.
//!
//! `std::time::Instant`/`SystemTime` panic unconditionally on
//! `wasm{32,64}-unknown-unknown` ("time not implemented on this platform" — no OS
//! clock, no extension point to satisfy; see
//! `library/std/src/sys/time/unsupported.rs` in the Rust source). `web-time`
//! is a drop-in replacement backed by `Performance.now()`/`Date.now()` via
//! web-sys on that target. Every other target reads `std::time` directly,
//! including the WASI targets (wasip1, wasip2, wasip1-threads), which have real
//! clocks. Use this module's `Instant`/`SystemTime`/`UNIX_EPOCH` instead of
//! `std::time`'s directly anywhere wall-clock time is read.
//!
//! `web-time` is only correct when the wasm host *is* a JS host, so it sits
//! behind the `wasm_js` feature. Without it, the
//! `wasm{32,64}-unknown-unknown` targets take [`host_clock`], where the
//! embedder supplies the clock. See that module for the contract.
//!
//! An embedder may also give a `Bash` instance its timer, on any target
//! ([`Timer`]). Without one, bashkit uses `setTimeout` in a JS host, and
//! tokio's timer natively and on WASI when a tokio runtime is running on the
//! polling thread. Elsewhere (no runtime, or non-JS wasm) a sleep blocks the
//! thread (`no_timer`).

use std::future::Future;
use std::time::Duration;

#[cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(feature = "wasm_js")
))]
pub mod host_clock;

#[cfg(all(
    target_family = "wasm",
    target_os = "unknown",
    not(feature = "wasm_js")
))]
pub use host_clock::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js")))]
mod no_timer;
mod sandbox_clock;
mod timer;

pub(crate) use sandbox_clock::{SandboxClock, WallClock};
pub(crate) use timer::InstanceTimer;
pub use timer::Timer;

#[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

// WASI targets (wasip1, wasip2, wasip1-threads) have real clocks in std, and
// no tokio timer driver worth routing `Instant` through.
#[cfg(all(target_family = "wasm", not(target_os = "unknown")))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(target_family = "wasm"))]
pub use std::time::{SystemTime, UNIX_EPOCH};

// Tokio's instant follows the runtime's paused/advanced monotonic clock. This
// makes shell deadlines and `time` deterministic under virtual-time runtimes.
#[cfg(not(target_family = "wasm"))]
pub use tokio::time::Instant;

/// Portable timer future, on the target's own timer. JS-host wasm uses
/// `setTimeout`; native and WASI use tokio's timer when a tokio runtime is
/// running on this thread. With no timer, the sleep blocks
/// (see `no_timer::blocking_sleep`). The JS future is wrapped as `Send`
/// because the target is deliberately single-threaded (the same invariant as
/// JS builtins).
///
/// A `Bash` instance given a timer ([`Timer`]) waits on that one instead.
pub async fn sleep(duration: Duration) {
    #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
    send_wrapper::SendWrapper::new(gloo_timers::future::TimeoutFuture::new(duration_millis(
        duration,
    )))
    .await;

    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    if tokio_running() {
        tokio::time::sleep(duration).await;
    } else {
        no_timer::blocking_sleep(duration).await;
    }

    #[cfg(all(
        target_family = "wasm",
        target_os = "unknown",
        not(feature = "wasm_js")
    ))]
    no_timer::blocking_sleep(duration).await;
}

#[derive(Debug)]
pub struct TimeoutElapsed;

/// Race a future against a host wall-clock deadline on every supported
/// target, on the same timer as [`sleep`]. With no timer, the deadline is
/// checked each time the future is polled (see `no_timer::deadline_timeout`).
///
/// A `Bash` instance given a timer ([`Timer`]) waits on that one instead.
pub async fn timeout<F: Future>(
    duration: Duration,
    future: F,
) -> Result<F::Output, TimeoutElapsed> {
    #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
    {
        let delay = send_wrapper::SendWrapper::new(gloo_timers::future::TimeoutFuture::new(
            duration_millis(duration),
        ));
        timer::race(future, delay).await
    }

    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    {
        if tokio_running() {
            tokio::time::timeout(duration, future)
                .await
                .map_err(|_| TimeoutElapsed)
        } else {
            no_timer::deadline_timeout(duration, future).await
        }
    }

    #[cfg(all(
        target_family = "wasm",
        target_os = "unknown",
        not(feature = "wasm_js")
    ))]
    {
        no_timer::deadline_timeout(duration, future).await
    }
}

/// Whether [`sleep`] and [`timeout`] wait on a timer here. Without one, a
/// sleep blocks the thread, so code that would check something on a timer
/// checks it at each poll instead.
fn target_has_timer() -> bool {
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    {
        tokio_running()
    }

    #[cfg(all(
        target_family = "wasm",
        target_os = "unknown",
        not(feature = "wasm_js")
    ))]
    {
        false
    }

    #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
    {
        true
    }
}

/// Runs `future` so that a sleep blocking the thread inside it (no timer)
/// stops early once any of `tokens` is set, instead of holding a
/// cancellation back until the sleep ends. The caller races `future` against
/// those tokens; the stopped sleep only gives it the chance to look.
/// Where there is always a timer (a JS host), it is `future` itself.
pub(crate) async fn observe_cancel<F: Future>(
    tokens: Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    future: F,
) -> F::Output {
    #[cfg(not(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js")))]
    {
        no_timer::observe_cancel(tokens, future).await
    }

    #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
    {
        drop(tokens);
        future.await
    }
}

/// Whether a tokio runtime is running on this thread. An embedder, native or
/// WASI, may drive bashkit inside one, and then gets its timer. Outside one,
/// tokio's timer panics ("there is no reactor running"), so bashkit falls
/// back to the no-timer path. `host_call` decides whether to spawn the same
/// way.
///
/// A runtime built without `enable_time` still counts as running: tokio has
/// no public way to ask whether its timer is enabled, so such a runtime
/// panics ("timers are disabled") on the first sleep or timeout. A runtime
/// that drives bashkit must enable time, or the instance must be given a
/// timer (`BashBuilder::timer`).
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn tokio_running() -> bool {
    tokio::runtime::Handle::try_current().is_ok()
}

#[cfg(all(target_family = "wasm", target_os = "unknown", feature = "wasm_js"))]
fn duration_millis(duration: Duration) -> u32 {
    (duration.as_secs_f64() * 1000.0)
        .ceil()
        .clamp(0.0, u32::MAX as f64) as u32
}

/// Convert to a `chrono::DateTime<Utc>`.
///
/// `chrono` implements `From<std::time::SystemTime>` but not
/// `From<web_time::SystemTime>` — same API shape, different type, so the
/// blanket impl doesn't apply on wasm. Goes through `duration_since`
/// instead, which both `SystemTime`s support identically.
pub(crate) fn to_chrono_utc(t: SystemTime) -> chrono::DateTime<chrono::Utc> {
    let epoch = || chrono::DateTime::from_timestamp(0, 0).expect("epoch is representable");
    match t.duration_since(UNIX_EPOCH) {
        Ok(dur) => chrono::DateTime::from_timestamp(dur.as_secs() as i64, dur.subsec_nanos())
            .unwrap_or_else(epoch),
        Err(e) => {
            // `dur` is how far *before* the epoch `t` is. chrono represents
            // negative timestamps as (floor_secs, nanos) where nanos is the
            // non-negative remainder added back — e.g. epoch - 500ms is
            // (-1, 500_000_000), not (0, 0). Preserve that decomposition
            // instead of truncating the subsecond part.
            let dur = e.duration();
            let (secs, nanos) = if dur.subsec_nanos() == 0 {
                (-(dur.as_secs() as i64), 0)
            } else {
                (
                    -(dur.as_secs() as i64) - 1,
                    1_000_000_000 - dur.subsec_nanos(),
                )
            };
            chrono::DateTime::from_timestamp(secs, nanos).unwrap_or_else(epoch)
        }
    }
}

/// Current wall-clock time as a `chrono::DateTime<Utc>`.
///
/// Use instead of `chrono::Utc::now()`: chrono reads the clock through
/// `std::time::SystemTime` (which panics on `wasm{32,64}-unknown-unknown`) or, with
/// its `wasmbind` feature, through the JS `Date` — neither works for a non-JS
/// wasm embedder. This routes through [`SystemTime`], so every target gets the
/// clock it actually has.
pub(crate) fn now_utc() -> chrono::DateTime<chrono::Utc> {
    to_chrono_utc(SystemTime::now())
}

/// Convert from a `chrono::DateTime`. Mirror of [`to_chrono_utc`] — see there
/// for why this can't just be a `From`/`Into` conversion. A time that the
/// target's `SystemTime` cannot hold (before 1970 in a JS host, before 1601 on
/// Windows) becomes the epoch.
pub(crate) fn from_chrono<Tz: chrono::TimeZone>(dt: chrono::DateTime<Tz>) -> SystemTime {
    let utc = dt.with_timezone(&chrono::Utc);
    let secs = utc.timestamp();
    let nanos = utc.timestamp_subsec_nanos();
    let time = if secs >= 0 {
        UNIX_EPOCH.checked_add(std::time::Duration::new(secs as u64, nanos))
    } else if nanos == 0 {
        UNIX_EPOCH.checked_sub(std::time::Duration::new((-secs) as u64, 0))
    } else {
        // Mirror of the decomposition in `to_chrono_utc`: `secs` is the
        // floor, so the actual distance before the epoch is one second
        // less than `-secs`, plus the complementary nanos.
        UNIX_EPOCH.checked_sub(std::time::Duration::new(
            (-secs - 1) as u64,
            1_000_000_000 - nanos,
        ))
    };
    time.unwrap_or(UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_utc_tracks_the_system_clock() {
        let before = chrono::Utc::now();
        let sampled = now_utc();
        let after = chrono::Utc::now();
        assert!(
            sampled >= before && sampled <= after,
            "now_utc() {sampled} outside [{before}, {after}]"
        );
    }

    #[test]
    fn now_utc_is_monotonic_across_calls() {
        assert!(now_utc() <= now_utc());
    }

    #[test]
    fn to_chrono_utc_epoch() {
        let dt = to_chrono_utc(UNIX_EPOCH);
        assert_eq!((dt.timestamp(), dt.timestamp_subsec_nanos()), (0, 0));
    }

    #[test]
    fn to_chrono_utc_pre_epoch_whole_second() {
        let t = UNIX_EPOCH - std::time::Duration::from_secs(2);
        let dt = to_chrono_utc(t);
        assert_eq!((dt.timestamp(), dt.timestamp_subsec_nanos()), (-2, 0));
    }

    #[test]
    fn to_chrono_utc_pre_epoch_subsecond() {
        // Reviewer's case: 500ms before the epoch must round-trip as
        // 1969-12-31T23:59:59.500Z, i.e. (-1, 500_000_000) — not (0, 0).
        let t = UNIX_EPOCH - std::time::Duration::from_millis(500);
        let dt = to_chrono_utc(t);
        assert_eq!(
            (dt.timestamp(), dt.timestamp_subsec_nanos()),
            (-1, 500_000_000)
        );
        assert_eq!(dt.to_rfc3339(), "1969-12-31T23:59:59.500+00:00");
    }

    #[test]
    fn from_chrono_pre_epoch_subsecond() {
        let dt = chrono::DateTime::from_timestamp(-1, 500_000_000).unwrap();
        let t = from_chrono(dt);
        assert_eq!(
            t.duration_since(UNIX_EPOCH).unwrap_err().duration(),
            std::time::Duration::from_millis(500)
        );
    }

    #[test]
    fn round_trip_pre_epoch_subsecond() {
        let original = UNIX_EPOCH - std::time::Duration::from_millis(500);
        let round_tripped = from_chrono(to_chrono_utc(original));
        assert_eq!(round_tripped, original);
    }

    #[test]
    fn round_trip_post_epoch_subsecond() {
        let original = UNIX_EPOCH + std::time::Duration::from_millis(500);
        let round_tripped = from_chrono(to_chrono_utc(original));
        assert_eq!(round_tripped, original);
    }
}

/// Tracks time an execution spends blocked on interactive terminal input.
///
/// THREAT[TM-DOS-120]: see the threat model for why this is safe.
///
/// Important decision: the execution timeout (TM-DOS-057) bounds work the
/// sandbox does, not how long a human or agent takes to type. A `vi` session
/// waiting for the next keystroke burns no CPU, and the host controls when
/// input arrives, so that wait is excluded from the deadline. Everything else
/// (loops, `sleep`, pending callbacks) still counts.
#[cfg(feature = "terminal")]
#[derive(Debug, Clone, Default)]
pub(crate) struct InputWaitClock {
    inner: std::sync::Arc<std::sync::Mutex<InputWaitState>>,
}

#[cfg(feature = "terminal")]
#[derive(Debug, Default)]
struct InputWaitState {
    paused_since: Option<Instant>,
    total: Duration,
}

#[cfg(feature = "terminal")]
impl InputWaitClock {
    fn lock(&self) -> std::sync::MutexGuard<'_, InputWaitState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Start excluding time until the returned guard drops.
    pub(crate) fn pause(&self) -> InputWaitGuard {
        let mut state = self.lock();
        if state.paused_since.is_none() {
            state.paused_since = Some(Instant::now());
        }
        InputWaitGuard {
            clock: self.clone(),
        }
    }

    /// Total excluded time, including a wait still in progress.
    fn excluded(&self) -> Duration {
        let state = self.lock();
        state.total
            + state
                .paused_since
                .map(|since| {
                    Instant::now()
                        .checked_duration_since(since)
                        .unwrap_or_default()
                })
                .unwrap_or_default()
    }
}

/// Ends an input wait started by [`InputWaitClock::pause`].
#[cfg(feature = "terminal")]
pub(crate) struct InputWaitGuard {
    clock: InputWaitClock,
}

#[cfg(feature = "terminal")]
impl Drop for InputWaitGuard {
    fn drop(&mut self) {
        let mut state = self.clock.lock();
        if let Some(since) = state.paused_since.take() {
            state.total += Instant::now()
                .checked_duration_since(since)
                .unwrap_or_default();
        }
    }
}

/// Time an execution has run. The input wait of a [`crate::terminal`] session
/// is left out, so each deadline of the execution agrees with its timeout.
#[derive(Debug, Clone)]
pub(crate) struct RunTime {
    start: Instant,
    #[cfg(feature = "terminal")]
    input_wait: Option<(InputWaitClock, Duration)>,
}

impl RunTime {
    pub(crate) fn start() -> Self {
        Self {
            start: Instant::now(),
            #[cfg(feature = "terminal")]
            input_wait: None,
        }
    }

    #[cfg(feature = "terminal")]
    pub(crate) fn start_with(clock: Option<InputWaitClock>) -> Self {
        Self {
            input_wait: clock.map(|clock| {
                let excluded = clock.excluded();
                (clock, excluded)
            }),
            ..Self::start()
        }
    }

    pub(crate) fn elapsed(&self) -> Duration {
        let elapsed = Instant::now()
            .checked_duration_since(self.start)
            .unwrap_or_default();
        #[cfg(feature = "terminal")]
        if let Some((clock, at_start)) = &self.input_wait {
            return elapsed.saturating_sub(clock.excluded().saturating_sub(*at_start));
        }
        elapsed
    }
}

/// [`InstanceTimer::timeout`], but time recorded on `clock` as input wait
/// does not count.
///
/// With a timer, re-arms the timeout with the remaining active budget each
/// time it fires. A long input wait costs one wakeup per remaining-budget
/// interval, never a busy loop. Without a timer, the budget is checked at
/// each poll, so the input wait is left out of it there directly. Re-arming
/// would be wrong there: that timeout can fire on the poll where the future
/// finishes, and the next one would poll the finished future again.
#[cfg(feature = "terminal")]
pub(crate) async fn timeout_excluding_input_wait<F: Future>(
    timer: &InstanceTimer,
    duration: Duration,
    clock: &InputWaitClock,
    future: F,
) -> Result<F::Output, TimeoutElapsed> {
    let run_time = RunTime::start_with(Some(clock.clone()));
    let spent = || run_time.elapsed();

    #[cfg(all(
        target_family = "wasm",
        not(all(target_os = "unknown", feature = "wasm_js"))
    ))]
    if !timer.has_timer() {
        return no_timer::budget_timeout(duration, spent, future).await;
    }

    let mut future = std::pin::pin!(future);
    let mut remaining = duration;
    loop {
        if let Ok(output) = timer.timeout(remaining, future.as_mut()).await {
            return Ok(output);
        }
        remaining = duration.saturating_sub(spent());
        if remaining.is_zero() {
            return Err(TimeoutElapsed);
        }
    }
}
