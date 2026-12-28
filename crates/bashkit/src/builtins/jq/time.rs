//! jaq-std's natives that ask the host for the time or the time zone, on the
//! sandbox's clock and `TZ` instead.
//!
//! THREAT[TM-INF-018]: jaq-std reads `/etc/localtime` for `localtime` and
//! `strflocaltime`, the host's zoneinfo directory for a zone name that
//! `strptime` parses, and the real clock for `now`. The rest follows jaq-std's
//! `time.rs`.

use jaq_core::native::{Fun, bome, unary, v};
use jaq_core::{Error, Native};
use jaq_std::ValT;
use jiff::fmt::strtime::{self, BrokenDownTime};
use jiff::tz::{Offset, TimeZone, TimeZoneDatabase};
use jiff::{Timestamp, civil::DateTime};

use super::{InputData, Val};
use crate::builtins::Date;

type D = InputData<Val>;
type Result<T> = std::result::Result<T, Error<Val>>;

/// The natives of jaq-std that [`funs`] stands in for.
pub(super) const SHADOWED_NATIVE_NAMES: &[&str] =
    &["now", "localtime", "strflocaltime", "strptime"];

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
                    let zone = zone.clone()?;
                    let zoned = match &input {
                        Val::Arr(fields) => civil(fields)
                            .ok_or_else(|| {
                                Error::str(format_args!("cannot convert {input} to time"))
                            })?
                            .and_then(|wall| wall.to_zoned(zone))
                            .map_err(Error::str)?,
                        _ => timestamp(&input)?.to_zoned(zone),
                    };
                    strtime::format(text(&format)?, &zoned)
                        .map(Val::from)
                        .map_err(Error::str)
                })
            }),
        ),
        (
            "_bk_wall_time",
            v(0),
            Native::<D>::new(|cv| {
                let zone = cv.0.data().time.zone();
                bome(
                    zone.and_then(|zone| wall_seconds(timestamp(&cv.1)?.to_zoned(zone).datetime())),
                )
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
                        .to_zoned_with(&TimeZoneDatabase::none())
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

fn timestamp(value: &Val) -> Result<Timestamp> {
    let micros = match value.as_isize() {
        Some(seconds) => (seconds as i64).saturating_mul(1_000_000),
        None => {
            let seconds = value.as_f64();
            (seconds.ok_or_else(|| Error::typ(value.clone(), "number"))? * 1e6) as i64
        }
    };
    Timestamp::from_microsecond(micros).map_err(Error::str)
}

/// A wall time as the seconds that `gmtime` turns into its fields.
fn wall_seconds(wall: DateTime) -> Result<Val> {
    let at = wall
        .to_zoned(TimeZone::UTC)
        .map_err(Error::str)?
        .timestamp();
    Ok(match isize::try_from(at.as_second()) {
        Ok(seconds) if at.subsec_nanosecond() == 0 => Val::from(seconds),
        _ => Val::from(at.as_microsecond() as f64 / 1e6),
    })
}

/// jq's "broken down time": year, month from 0, day, hour, minute, seconds.
fn civil(fields: &[Val]) -> Option<std::result::Result<DateTime, jiff::Error>> {
    let [year, month, day, hour, minute, seconds] = fields.get(..6)? else {
        return None;
    };
    let small = |v: &Val| -> Option<i8> { v.as_isize()?.try_into().ok() };
    let seconds = seconds.as_f64()?;
    Some(DateTime::new(
        year.as_isize()?.try_into().ok()?,
        small(month)?.checked_add(1)?,
        small(day)?,
        small(hour)?,
        small(minute)?,
        seconds.floor() as i8,
        (seconds.fract() * 1e9) as i32,
    ))
}
