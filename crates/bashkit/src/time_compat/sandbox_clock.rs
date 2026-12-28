//! The clock that scripts see.
//!
//! THREAT[TM-INF-018]: a host can hide its wall clock with
//! `BashBuilder::fixed_epoch` or `epoch_offset`. That only works when *every*
//! place a script can read the time from uses the same clock: commands
//! (`date`, `git log`, `sqlite3`), shell variables, history and the times on
//! files. One `SandboxClock` is therefore resolved per `Bash` and shared by the
//! interpreter and the filesystems that the builder creates.
//! `host_state_isolation_tests` scans for code that reads the host clock instead.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::{SystemTime, from_chrono, now_utc};

/// How to turn the host's clock into the sandbox's.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WallClock {
    /// The time never moves. Wins over `offset_seconds`.
    fixed: Option<DateTime<Utc>>,
    /// Constant distance from the real clock.
    offset_seconds: i64,
}

impl WallClock {
    pub(crate) fn fixed(at: DateTime<Utc>) -> Self {
        Self {
            fixed: Some(at),
            offset_seconds: 0,
        }
    }

    pub(crate) fn offset(offset_seconds: i64) -> Self {
        Self {
            fixed: None,
            offset_seconds,
        }
    }

    /// The builder's options. Priority: fixed epoch, offset, real clock.
    pub(crate) fn resolve(fixed_epoch: Option<i64>, epoch_offset: Option<i64>) -> Self {
        match (fixed_epoch, epoch_offset) {
            (Some(epoch), _) => Self::fixed(DateTime::from_timestamp(epoch, 0).unwrap_or_default()),
            (None, Some(offset)) => Self::offset(offset),
            (None, None) => Self::default(),
        }
    }

    /// Whether the host hides its clock.
    #[cfg(feature = "sqlite")]
    pub(crate) fn is_virtual(&self) -> bool {
        self.fixed.is_some() || self.offset_seconds != 0
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        if let Some(fixed) = self.fixed {
            return fixed;
        }
        let now = now_utc();
        if self.offset_seconds == 0 {
            return now;
        }
        chrono::Duration::try_seconds(self.offset_seconds)
            .and_then(|offset| now.checked_add_signed(offset))
            .unwrap_or(now)
    }

    pub(crate) fn system_now(&self) -> SystemTime {
        from_chrono(self.now())
    }
}

/// A [`WallClock`] plus the state that keeps file times in order.
///
/// Under a fixed epoch all files would get the same time, and `make`, `test
/// -nt` and `find -newer` could not tell which was written last. Each file
/// time is therefore one tick later than the one before, within the fixed
/// second. Clones share the count, so the order holds across the
/// filesystem layers of one `Bash`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SandboxClock {
    wall: WallClock,
    file_ticks: Arc<AtomicU64>,
}

/// The step of `SystemTime` on Windows, where a smaller one is lost.
const TICK_NANOS: u64 = 100;
const LAST_TICK: u64 = 999_999_999 / TICK_NANOS;

impl SandboxClock {
    pub(crate) fn new(wall: WallClock) -> Self {
        Self {
            wall,
            file_ticks: Arc::default(),
        }
    }

    pub(crate) fn wall(&self) -> WallClock {
        self.wall
    }

    /// The time to put on a file that is written now.
    pub(crate) fn file_time(&self) -> SystemTime {
        let now = self.wall.system_now();
        if self.wall.fixed.is_none() {
            return now;
        }
        let tick = self
            .file_ticks
            .fetch_add(1, Ordering::Relaxed)
            .min(LAST_TICK);
        now.checked_add(Duration::from_nanos(tick * TICK_NANOS))
            .unwrap_or(now)
    }
}

#[cfg(test)]
mod tests {
    use super::super::to_chrono_utc;
    use super::*;

    fn fixed() -> SandboxClock {
        SandboxClock::new(WallClock::resolve(Some(1_000_000_000), Some(5)))
    }

    #[test]
    fn a_fixed_clock_stands_still_but_orders_files() {
        let clock = fixed();
        assert_eq!(clock.wall().now().timestamp(), 1_000_000_000);
        let first = clock.file_time();
        let second = clock.clone().file_time();
        assert_eq!(first, clock.wall().system_now());
        assert!(second > first);
        assert_eq!(to_chrono_utc(second).timestamp(), 1_000_000_000);
    }

    #[test]
    fn file_times_stay_in_the_fixed_second() {
        let clock = fixed();
        clock.file_ticks.store(LAST_TICK, Ordering::Relaxed);
        for _ in 0..3 {
            let time = to_chrono_utc(clock.file_time());
            assert_eq!(time.timestamp(), 1_000_000_000);
        }
    }

    #[test]
    fn extreme_options_do_not_panic() {
        for epoch in [i64::MIN, i64::MAX, -1, 0] {
            SandboxClock::new(WallClock::resolve(Some(epoch), None)).file_time();
            SandboxClock::new(WallClock::resolve(None, Some(epoch))).file_time();
        }
    }
}
