//! The natives that need the time or a time zone, on the sandbox's clock and
//! `TZ`.
//!
//! THREAT[TM-INF-018]: jaq-std's own read `/etc/localtime` for `localtime` and
//! `strflocaltime`, the host's zoneinfo directory for a zone name that
//! `strptime` parses, and the real clock for `now`. bashkit builds jaq-std
//! without them; `super::natives` has the ones that only know UTC.

use jaq_core::native::{Fun, bome, unary, v};
use jaq_core::{Error, Native};
use jaq_std::ValT;
use jiff::civil::DateTime;
use jiff::fmt::strtime::BrokenDownTime;
use jiff::tz::{Offset, TimeZone, TimeZoneDatabase};

use super::natives::{strftime, timestamp};
use super::{InputData, Val};
use crate::builtins::Date;

type D = InputData<Val>;
type Result<T> = std::result::Result<T, Error<Val>>;

/// What a filter may know about time.
#[derive(Clone, Copy)]
pub(super) struct SandboxTime<'a> {
    pub(super) clock: Date,
    pub(super) tz: Option<&'a String>,
}

impl SandboxTime<'_> {
    fn zone(self) -> Result<TimeZone> {
        Date::jiff_zone(self.tz).map_err(Error::str)
    }
}

/// `compat` turns the numbers of `_bk_wall_time` and `_bk_strptime` into
/// arrays with `gmtime`, which needs no zone.
pub(super) fn funs() -> Vec<Fun<D>> {
    vec![
        (
            "now",
            v(0),
            Native::<D>::new(|cv| {
                let (seconds, nanos) = cv.0.data().time.clock.now_epoch();
                bome(Ok(Val::from(seconds as f64 + f64::from(nanos) / 1e9)))
            }),
        ),
        (
            "strflocaltime",
            v(1),
            Native::<D>::new(|cv| {
                let zone = cv.0.data().time.zone();
                unary(cv, move |input, format| {
                    strftime(&input, text(&format)?, zone.clone()?)
                })
            }),
        ),
        (
            "_bk_wall_time",
            v(0),
            Native::<D>::new(|cv| {
                let zone = cv.0.data().time.zone();
                bome(zone.and_then(|zone| {
                    wall_seconds(timestamp(&cv.1)?.to_zoned_datetime(zone).datetime())
                }))
            }),
        ),
        (
            "_bk_strptime",
            v(1),
            Native::<D>::new(|cv| {
                unary(cv, |input, format| {
                    let mut parsed =
                        BrokenDownTime::parse(text(&format)?, text(&input)?).map_err(Error::str)?;
                    if (parsed.offset(), parsed.iana_time_zone()) == (None, None) {
                        parsed.set_offset(Some(Offset::UTC));
                    }
                    let zoned = parsed
                        .to_zoned_datetime_with(&TimeZoneDatabase::none())
                        .map_err(Error::str)?;
                    wall_seconds(zoned.datetime())
                })
            }),
        ),
    ]
}

fn text(value: &Val) -> Result<&str> {
    std::str::from_utf8(value.try_as_utf8_bytes()?).map_err(Error::str)
}

/// A wall time as the seconds that `gmtime` turns into its fields.
fn wall_seconds(wall: DateTime) -> Result<Val> {
    let at = wall
        .to_zoned_datetime(TimeZone::UTC)
        .map_err(Error::str)?
        .timestamp();
    Ok(match isize::try_from(at.as_second()) {
        Ok(seconds) if at.subsec_nanosecond() == 0 => Val::from(seconds),
        _ => Val::from(at.as_microsecond() as f64 / 1e6),
    })
}
