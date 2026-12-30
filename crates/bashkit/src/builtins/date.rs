//! Date builtin - display or format date and time
//!
//! SECURITY: The sandbox environment is the only timezone authority. Unset,
//! empty, invalid, and path-style `TZ` values resolve to UTC; host timezone
//! state is never consulted. Format strings are validated before use.
//! Invalid format specifiers result in an error message, not a crash.
//! Additionally, runtime format errors (e.g., timezone unavailable) are
//! caught and return graceful errors.

use async_trait::async_trait;

use super::arg_parser::OptArg;
#[cfg(feature = "tzdata")]
use chrono::Offset;
use chrono::format::{Item, StrftimeItems};
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, TimeZone,
    Utc, Weekday,
};

use super::{Builtin, Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::time_compat::WallClock;

/// The date builtin - display or set date and time.
///
/// Usage: date [+FORMAT] [-u] [-R] [-I[TIMESPEC]] [-r FILE]
///
/// Options:
///   +FORMAT  Output date according to FORMAT
///   -u       Display UTC time instead of local time
///   -R       Output RFC 2822 formatted date
///   -I[FMT]  Output ISO 8601 formatted date (FMT: date, hours, minutes, seconds)
///   -r FILE  Display the last modification time of FILE
///
/// FORMAT specifiers:
///   %Y  Year with century (e.g., 2024)
///   %m  Month (01-12)
///   %d  Day of month (01-31)
///   %H  Hour (00-23)
///   %M  Minute (00-59)
///   %S  Second (00-59)
///   %s  Seconds since Unix epoch
///   %N  Nanoseconds (000000000-999999999)
///   %a  Abbreviated weekday name
///   %A  Full weekday name
///   %b  Abbreviated month name
///   %B  Full month name
///   %c  Date and time representation
///   %D  Date as %m/%d/%y
///   %F  Date as %Y-%m-%d
///   %T  Time as %H:%M:%S
///   %n  Newline
///   %t  Tab
///   %%  Literal %
/// THREAT[TM-INF-018]: Supports a fixed epoch OR a constant offset on
/// the real clock so callers can blind absolute wall-clock time without
/// breaking elapsed-time logic. The two modes are mutually exclusive
/// — `fixed_epoch` wins if both are set.
#[derive(Clone, Copy, Default)]
pub struct Date {
    clock: WallClock,
}

/// THREAT[TM-INF-018]: A closed timezone set prevents host-local fallback.
///
/// Without the `tzdata` feature there is no IANA database to resolve against,
/// so the set closes to UTC alone. Rather than silently treating a named zone
/// as UTC -- which would give a wrong answer that looks like a right one --
/// this build reports that it cannot honour the request and `date` exits 1.
/// The fail-closed direction is unchanged: host timezone state is still never
/// consulted, and nothing resolves to a host-local zone.
enum SandboxTimezone {
    Utc,
    #[cfg(feature = "tzdata")]
    Iana(iana::Zone),
}

/// Named zones: jiff reads the data of jiff-tzdb, behind chrono's `TimeZone`, so
/// the rest of this file deals in chrono alone.
#[cfg(feature = "tzdata")]
mod iana {
    use chrono::{FixedOffset, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset};
    use jiff::Timestamp;
    use jiff::tz::{AmbiguousOffset, Offset as JiffOffset, TimeZone};
    use std::cell::RefCell;
    use std::fmt;

    thread_local! {
        /// The zone named last. Parsing one takes about 10 microseconds, and awk
        /// may call `strftime` for every line of a file.
        static LAST: RefCell<Option<(String, Zone)>> = const { RefCell::new(None) };
    }

    /// When daylight saving time holds if `TZ` names it without a rule
    /// (`CET-1CEST`): the dates of the USA, in every zone. glibc does the same,
    /// unless the host has a `posixrules` file, which it reads instead.
    const DEFAULT_RULE: &str = ",M3.2.0,M11.1.0";

    #[derive(Clone)]
    pub(super) struct Zone(TimeZone);

    /// What a zone observes at one instant. Displays as the abbreviation (`%Z`).
    #[derive(Clone)]
    pub(super) struct ZoneOffset {
        zone: Zone,
        fixed: FixedOffset,
        abbreviation: String,
    }

    impl Zone {
        /// THREAT[TM-INF-018]: the data comes from the binary. Never look a name
        /// up in a jiff `TimeZoneDatabase`, which may be the host's.
        ///
        /// Names are case-sensitive, as in a zoneinfo directory, but `get`
        /// ignores case, hence the comparison.
        ///
        /// What is no name may be a rule, which is complete in itself.
        pub(super) fn from_tz(value: &str) -> Option<Self> {
            LAST.with_borrow_mut(|last| {
                if let Some((_, zone)) = last.as_ref().filter(|(known, _)| known == value) {
                    return Some(zone.clone());
                }
                let zone = match jiff_tzdb::get(value).filter(|(found, _)| *found == value) {
                    Some((_, tzif)) => Self(TimeZone::tzif(value, tzif).ok()?),
                    None => Self::from_rule(value)?,
                };
                *last = Some((value.to_string(), zone.clone()));
                Some(zone)
            })
        }

        /// A POSIX rule: `CET-1`, `CET-1CEST` or `CET-1CEST,M3.5.0,M10.5.0/3`.
        fn from_rule(rule: &str) -> Option<Self> {
            let zone = TimeZone::posix(rule)
                .or_else(|_| TimeZone::posix(&format!("{rule}{DEFAULT_RULE}")))
                .ok()?;
            // Of the rules, only the first two changes have offsets of their own.
            let start = zone.to_offset(Timestamp::UNIX_EPOCH);
            let changes = zone.following(Timestamp::UNIX_EPOCH).take(2);
            let within_a_day = std::iter::once(start)
                .chain(changes.map(|change| change.offset()))
                .all(|offset| FixedOffset::east_opt(offset.seconds()).is_some());
            within_a_day.then_some(Self(zone))
        }

        #[cfg(feature = "jq")]
        pub(super) fn into_jiff(self) -> TimeZone {
            self.0
        }

        /// The offset that holds when `dst` is the other way round, for
        /// `mktime` with a wrong `tm_isdst`: that of the nearest such time.
        #[cfg(feature = "cpython")]
        pub(super) fn other_offset(&self, seconds: i64) -> i32 {
            let at = timestamp(seconds);
            let now = self.0.to_offset_info(at);
            let other = |dst: jiff::tz::Dst| dst != now.dst();
            // A zone changes a few times a year at most.
            self.0
                .following(at)
                .take(8)
                .find(|next| other(next.dst()))
                .or_else(|| self.0.preceding(at).take(8).find(|last| other(last.dst())))
                .map_or(now.offset(), |found| found.offset())
                .seconds()
        }

        #[cfg(feature = "cpython")]
        pub(super) fn is_dst(&self, seconds: i64) -> bool {
            self.0.to_offset_info(timestamp(seconds)).dst().is_dst()
        }

        /// A time at which the offset for this wall time holds: in a gap the
        /// one before it, and the first one of a repeated time.
        #[cfg(feature = "cpython")]
        pub(super) fn seconds_of_wall(&self, wall: i64) -> i64 {
            let civil = JiffOffset::UTC.to_datetime(timestamp(wall));
            let offset = match self.0.to_ambiguous_timestamp(civil).offset() {
                AmbiguousOffset::Unambiguous { offset } => offset,
                // By the later offset a time in the gap is before it.
                AmbiguousOffset::Gap { after, .. } => after,
                AmbiguousOffset::Fold { before, .. } => before,
            };
            wall.saturating_sub(i64::from(offset.seconds()))
        }

        #[cfg(feature = "cpython")]
        pub(super) fn local_time(&self, seconds: i64) -> super::LocalTime {
            let at = self.offset_at(seconds);
            super::LocalTime {
                dst: self.is_dst(seconds),
                offset: at.fixed.local_minus_utc(),
                other_offset: self.other_offset(seconds),
                abbreviation: at.abbreviation,
            }
        }

        fn offset_at(&self, seconds: i64) -> ZoneOffset {
            let info = self.0.to_offset_info(timestamp(seconds));
            ZoneOffset {
                zone: self.clone(),
                // No zone is a day or more away from UTC, chrono's limit;
                // `from_rule` refuses such a rule.
                fixed: FixedOffset::east_opt(info.offset().seconds()).unwrap_or(chrono::Utc.fix()),
                abbreviation: info.abbreviation().to_string(),
            }
        }
    }

    /// chrono's years reach +/-262143 and jiff's +/-9999. A virtual clock beyond
    /// that gets the offset that the zone has at jiff's limit.
    fn timestamp(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).unwrap_or(if seconds < 0 {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        })
    }

    impl chrono::TimeZone for Zone {
        type Offset = ZoneOffset;

        fn from_offset(offset: &ZoneOffset) -> Self {
            offset.zone.clone()
        }

        fn offset_from_local_date(&self, local: &NaiveDate) -> LocalResult<ZoneOffset> {
            self.offset_from_local_datetime(&local.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<ZoneOffset> {
            let wall = local.and_utc().timestamp();
            let at = |offset: JiffOffset| self.offset_at(wall - i64::from(offset.seconds()));
            let civil = JiffOffset::UTC.to_datetime(timestamp(wall));
            match self.0.to_ambiguous_timestamp(civil).offset() {
                AmbiguousOffset::Unambiguous { offset } => LocalResult::Single(at(offset)),
                AmbiguousOffset::Gap { .. } => LocalResult::None,
                AmbiguousOffset::Fold { before, after } => {
                    LocalResult::Ambiguous(at(before), at(after))
                }
            }
        }

        fn offset_from_utc_date(&self, utc: &NaiveDate) -> ZoneOffset {
            self.offset_from_utc_datetime(&utc.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> ZoneOffset {
            self.offset_at(utc.and_utc().timestamp())
        }
    }

    impl Offset for ZoneOffset {
        fn fix(&self) -> FixedOffset {
            self.fixed
        }
    }

    impl fmt::Display for ZoneOffset {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.abbreviation)
        }
    }

    impl fmt::Debug for ZoneOffset {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.abbreviation)
        }
    }
}

/// What `TZ` observes at one time, for a guest with a libc of its own.
#[cfg(feature = "cpython")]
pub(crate) struct LocalTime {
    pub(crate) dst: bool,
    /// Seconds east of UTC.
    pub(crate) offset: i32,
    /// The offset when daylight saving time is the other way round.
    pub(crate) other_offset: i32,
    pub(crate) abbreviation: String,
}

/// The zone that `TZ` names, by the rules of `date` (#3304).
#[cfg(feature = "cpython")]
pub(crate) struct GuestZone(SandboxTimezone);

#[cfg(feature = "cpython")]
impl GuestZone {
    pub(crate) fn from_env(tz: String) -> Self {
        Self(SandboxTimezone::from_env(Some(&tz)).unwrap_or(SandboxTimezone::Utc))
    }

    /// At `seconds` since the epoch, or at that wall time.
    #[cfg_attr(not(feature = "tzdata"), allow(unused_variables))]
    pub(crate) fn at(&self, seconds: i64, wall: bool) -> LocalTime {
        match &self.0 {
            SandboxTimezone::Utc => LocalTime {
                dst: false,
                offset: 0,
                other_offset: 0,
                abbreviation: "UTC".to_string(),
            },
            #[cfg(feature = "tzdata")]
            SandboxTimezone::Iana(zone) if wall => zone.local_time(zone.seconds_of_wall(seconds)),
            #[cfg(feature = "tzdata")]
            SandboxTimezone::Iana(zone) => zone.local_time(seconds),
        }
    }

    /// The TZif data of a zone. THREAT[TM-INF-018]: from the binary.
    #[cfg_attr(not(feature = "tzdata"), allow(unused_variables))]
    pub(crate) fn data(name: &str) -> Option<&'static [u8]> {
        #[cfg(feature = "tzdata")]
        return jiff_tzdb::get(name)
            .filter(|(found, _)| *found == name)
            .map(|(_, data)| data);
        #[cfg(not(feature = "tzdata"))]
        return None;
    }

    pub(crate) fn names() -> Vec<&'static str> {
        #[cfg(feature = "tzdata")]
        return jiff_tzdb::available().collect();
        #[cfg(not(feature = "tzdata"))]
        return Vec::new();
    }
}

impl SandboxTimezone {
    /// Resolve the sandbox's `TZ`.
    ///
    /// `Err` carries a message for stderr. It deliberately does NOT include the
    /// `TZ` value: a `TZ` can be a path-shaped string, and echoing it back is
    /// how host state leaks into output. See
    /// `invalid_timezone_fails_closed_without_echoing_host_state`.
    fn from_env(value: Option<&String>) -> std::result::Result<Self, String> {
        let Some(value) = value.map(String::as_str).filter(|value| !value.is_empty()) else {
            return Ok(Self::Utc);
        };

        // POSIX permits `:path` and implementation-defined timezone files.
        // The VFS has no trusted zoneinfo filesystem, so those forms fail closed.
        // They resolve to UTC in every build: this is a rejected request for a
        // host file, not a request for a named zone the build cannot serve.
        if value.starts_with(':') || value.contains("..") {
            return Ok(Self::Utc);
        }

        #[cfg(feature = "tzdata")]
        {
            // An unrecognised name still resolves to UTC rather than erroring:
            // GNU `date` accepts anything here, and that leniency predates the
            // feature split.
            Ok(iana::Zone::from_tz(value).map_or(Self::Utc, Self::Iana))
        }
        #[cfg(not(feature = "tzdata"))]
        {
            // No database, so a real zone and a typo are indistinguishable.
            // `UTC` needs no database and stays silent so `TZ=UTC` keeps working.
            if value == "UTC" {
                return Ok(Self::Utc);
            }
            Err(
                "date: named timezones are unavailable: built without the 'tzdata' feature"
                    .to_string(),
            )
        }
    }

    fn local_to_utc(
        &self,
        dt: NaiveDateTime,
        original: &str,
    ) -> std::result::Result<DateTime<Utc>, String> {
        let local = match self {
            Self::Utc => Utc.from_local_datetime(&dt),
            #[cfg(feature = "tzdata")]
            Self::Iana(tz) => tz
                .from_local_datetime(&dt)
                .map(|value| value.with_timezone(&Utc)),
        };

        match local {
            LocalResult::Single(value) => Ok(value),
            // A repeated wall time deterministically means the earlier instant,
            // which is the first value.
            LocalResult::Ambiguous(earlier, _) => Ok(earlier),
            LocalResult::None => Err(format!("date: invalid date '{}'", original)),
        }
    }

    fn format(&self, dt: &DateTime<Utc>, format: &str) -> String {
        match self {
            Self::Utc => dt.format(format).to_string(),
            #[cfg(feature = "tzdata")]
            Self::Iana(tz) => {
                let local = dt.with_timezone(tz);
                let offset = local.offset().fix().local_minus_utc();
                if offset % 60 == 0 {
                    return local.format(format).to_string();
                }
                local.format(&with_offset(format, offset)).to_string()
            }
        }
    }

    fn naive_local(&self, dt: &DateTime<Utc>) -> Option<NaiveDateTime> {
        match self {
            Self::Utc => Some(dt.naive_utc()),
            #[cfg(feature = "tzdata")]
            // A host-supplied virtual clock can reach chrono's extrema;
            // naive_local/date_naive panic if the zone pushes it past them.
            Self::Iana(tz) => dt
                .naive_utc()
                .checked_add_offset(dt.with_timezone(tz).offset().fix()),
        }
    }

    /// `dt` moved by calendar months and days: the wall clock stays, also
    /// across a DST change. A wall time that a DST change skips moves on by
    /// the skipped hour, as in GNU.
    fn shift_calendar(&self, dt: &DateTime<Utc>, months: i64, days: i64) -> Option<DateTime<Utc>> {
        let wall = shift_wall(self.naive_local(dt)?, months, days)?;
        self.local_to_utc(wall, "").ok().or_else(|| {
            let day = Duration::days(1);
            self.local_to_utc(wall.checked_sub_signed(day)?, "")
                .ok()?
                .checked_add_signed(day)
        })
    }
}

/// Add months, then days, to a wall time. A day past the end of the target
/// month carries over (January 31 + 1 month is March 3), as in GNU.
fn shift_wall(wall: NaiveDateTime, months: i64, days: i64) -> Option<NaiveDateTime> {
    let month = (i64::from(wall.year()) * 12 + i64::from(wall.month0())).checked_add(months)?;
    let first = NaiveDate::from_ymd_opt(
        i32::try_from(month.div_euclid(12)).ok()?,
        u32::try_from(month.rem_euclid(12)).ok()? + 1,
        1,
    )?;
    let days = Duration::try_days(i64::from(wall.day0()).checked_add(days)?)?;
    Some(first.checked_add_signed(days)?.and_time(wall.time()))
}

/// A relative date (`+1 month -1 day`): calendar months and days, then
/// elapsed time.
#[derive(Clone, Copy)]
struct Shift {
    months: i64,
    days: i64,
    time: Duration,
}

impl Shift {
    const NONE: Self = Self {
        months: 0,
        days: 0,
        time: Duration::zero(),
    };

    /// `None` when `unit` is not a unit (`next monday`) or `n` overflows, so
    /// callers report an error instead of panicking on inputs like
    /// `date -d "30000000000000000 years"`.
    fn add(mut self, n: i64, unit: &str) -> Option<Self> {
        let calendar = |field: i64, scale: i64| field.checked_add(n.checked_mul(scale)?);
        match unit {
            "second" => self.time = self.time.checked_add(&Duration::try_seconds(n)?)?,
            "minute" => self.time = self.time.checked_add(&Duration::try_minutes(n)?)?,
            "hour" => self.time = self.time.checked_add(&Duration::try_hours(n)?)?,
            "day" => self.days = calendar(self.days, 1)?,
            "week" => self.days = calendar(self.days, 7)?,
            "month" => self.months = calendar(self.months, 1)?,
            "year" => self.months = calendar(self.months, 12)?,
            _ => return None,
        }
        Some(self)
    }

    /// `base` shifted in the zone its date was written in, else in `timezone`.
    fn apply(self, base: BaseDate, timezone: &SandboxTimezone) -> Option<DateTime<Utc>> {
        let BaseDate { instant, zone } = base;
        let moved = if self.months == 0 && self.days == 0 {
            instant
        } else if let Some(zone) = zone {
            let wall = instant.naive_utc().checked_add_offset(zone)?;
            shift_wall(wall, self.months, self.days)?
                .checked_sub_offset(zone)?
                .and_utc()
        } else {
            timezone.shift_calendar(&instant, self.months, self.days)?
        };
        moved.checked_add_signed(self.time)
    }
}

/// A parsed date and the UTC offset it was written with, if any.
struct BaseDate {
    instant: DateTime<Utc>,
    zone: Option<FixedOffset>,
}

impl From<DateTime<Utc>> for BaseDate {
    fn from(instant: DateTime<Utc>) -> Self {
        Self {
            instant,
            zone: None,
        }
    }
}

impl From<DateTime<FixedOffset>> for BaseDate {
    fn from(dt: DateTime<FixedOffset>) -> Self {
        Self {
            instant: dt.with_timezone(&Utc),
            zone: Some(*dt.offset()),
        }
    }
}

impl Date {
    /// Create a Date builtin that reads `clock`.
    pub(crate) fn with_clock(clock: WallClock) -> Self {
        Self { clock }
    }

    /// Format epoch `seconds` (or now, for `None`) with strftime `format`
    /// in the sandbox `TZ`. Shared with printf's `%(fmt)T` so both builtins
    /// see one virtual clock and one timezone policy.
    pub(crate) fn strftime(
        &self,
        tz: Option<&String>,
        seconds: Option<i64>,
        format: &str,
    ) -> std::result::Result<String, String> {
        let timezone =
            SandboxTimezone::from_env(tz).map_err(|e| e.replacen("date:", "printf:", 1))?;
        let dt = match seconds {
            Some(s) => DateTime::from_timestamp(s, 0)
                .ok_or_else(|| format!("printf: time out of range: {s}"))?,
            None => self.now(),
        };
        let format = translate_gnu_format(format);
        validate_format(&format).map_err(|e| format!("printf: {e}"))?;
        Ok(timezone.format(&dt, &format))
    }

    /// The time of a file in the sandbox `TZ`, for `ls` and `stat`. UTC if this
    /// build does not know the zone.
    pub(super) fn file_time(tz: Option<&String>, at: DateTime<Utc>, format: &str) -> String {
        Self::default()
            .strftime(tz, Some(at.timestamp()), format)
            .unwrap_or_else(|_| at.format(format).to_string())
    }

    /// Parse a GNU `-d` date string (`@EPOCH`, ISO dates, relative forms)
    /// against this clock and the sandbox `TZ`. Shared with `touch -d` and
    /// `find -newermt`.
    pub(super) fn parse_date(
        &self,
        tz: Option<&String>,
        s: &str,
    ) -> std::result::Result<DateTime<Utc>, String> {
        let timezone = SandboxTimezone::from_env(tz)?;
        parse_date_string(s, self.now(), &timezone)
    }

    /// C `mktime`: local broken-down time `[year, month, day, hour, min,
    /// sec]` in the sandbox `TZ` to epoch seconds. Out-of-range fields
    /// carry over (month 13 is January of the next year). Used by awk.
    pub(super) fn mktime(&self, tz: Option<&String>, t: [i64; 6]) -> Option<i64> {
        let timezone = SandboxTimezone::from_env(tz).ok()?;
        let months = t[0].checked_mul(12)?.checked_add(t[1] - 1)?;
        let year = i32::try_from(months.div_euclid(12)).ok()?;
        let month = u32::try_from(months.rem_euclid(12) + 1).ok()?;
        let base = NaiveDate::from_ymd_opt(year, month, 1)?.and_hms_opt(0, 0, 0)?;
        let secs = (t[2] - 1)
            .checked_mul(86_400)?
            .checked_add(t[3].checked_mul(3_600)?)?
            .checked_add(t[4].checked_mul(60)?)?
            .checked_add(t[5])?;
        let dt = base.checked_add_signed(Duration::try_seconds(secs)?)?;
        timezone.local_to_utc(dt, "").ok().map(|d| d.timestamp())
    }

    /// Seconds that the sandbox `TZ` is ahead of UTC at `seconds`, which counts
    /// from the epoch in UTC or, for `wall`, in the zone's own time. Used by
    /// sqlite3.
    #[cfg(feature = "sqlite")]
    pub(super) fn zone_offset(
        tz: Option<&String>,
        seconds: i64,
        wall: bool,
    ) -> std::result::Result<i64, String> {
        let timezone = SandboxTimezone::from_env(tz).map_err(|e| e.replacen("date: ", "", 1))?;
        let Some(at) = DateTime::from_timestamp(seconds, 0) else {
            return Ok(0);
        };
        // A wall time that a DST change skips has no offset; UTC then.
        let utc = if wall {
            timezone.local_to_utc(at.naive_utc(), "").unwrap_or(at)
        } else {
            at
        };
        Ok(timezone
            .naive_local(&utc)
            .map_or(0, |local| local.and_utc().timestamp() - utc.timestamp()))
    }

    /// The sandbox `TZ` as a jiff zone, for jq.
    #[cfg(feature = "jq")]
    pub(super) fn jiff_zone(
        tz: Option<&String>,
    ) -> std::result::Result<jiff::tz::TimeZone, String> {
        match SandboxTimezone::from_env(tz) {
            Ok(SandboxTimezone::Utc) => Ok(jiff::tz::TimeZone::UTC),
            #[cfg(feature = "tzdata")]
            Ok(SandboxTimezone::Iana(zone)) => Ok(zone.into_jiff()),
            Err(message) => Err(message.replacen("date: ", "", 1)),
        }
    }

    /// Current virtual time as (epoch seconds, nanoseconds). Shared with
    /// `find`'s age tests so they see the same clock as `date`.
    pub(crate) fn now_epoch(&self) -> (i64, u32) {
        let now = self.now();
        (now.timestamp(), now.timestamp_subsec_nanos())
    }

    fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }
}

/// Validate a strftime format string.
/// Returns Ok(()) if valid, or an error message describing the issue.
///
/// THREAT[TM-INT-003]: chrono::format() can panic on invalid format specifiers
/// Mitigation: Pre-validate format string and return human-readable error
fn validate_format(format: &str) -> std::result::Result<(), String> {
    // StrftimeItems parses the format string and yields Item::Error for invalid specifiers
    for item in StrftimeItems::new(format) {
        if let Item::Error = item {
            return Err(format!("invalid format string: '{}'", format));
        }
    }
    Ok(())
}

/// Strip surrounding quotes from a string (handles parser bug where
/// `--date="value"` passes literal quotes to the builtin).
fn strip_surrounding_quotes(s: &str) -> &str {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Parse a base date expression (no compound modifiers).
fn parse_base_date(
    s: &str,
    now: DateTime<Utc>,
    timezone: &SandboxTimezone,
) -> std::result::Result<BaseDate, String> {
    let lower = s.to_lowercase();

    // Epoch timestamp: @1234567890
    if let Some(epoch_str) = s.strip_prefix('@') {
        let ts: i64 = epoch_str
            .trim()
            .parse()
            .map_err(|_| format!("invalid date '{}'", s))?;
        return DateTime::from_timestamp(ts, 0)
            .map(BaseDate::from)
            .ok_or_else(|| format!("invalid date '{}'", s));
    }

    // Special words, "next unit" and "last unit"
    let shift = match lower.as_str() {
        "now" | "today" => Some(Shift::NONE),
        "yesterday" => Shift::NONE.add(-1, "day"),
        "tomorrow" => Shift::NONE.add(1, "day"),
        _ => [("next ", 1), ("last ", -1)].iter().find_map(|(word, n)| {
            let unit = lower.strip_prefix(word)?.trim().trim_end_matches('s');
            Shift::NONE.add(*n, unit)
        }),
    };
    if let Some(shift) = shift {
        return shift
            .apply(now.into(), timezone)
            .map(BaseDate::from)
            .ok_or_else(|| format!("date out of range: '{}'", s));
    }

    // Try ISO-like formats: YYYY-MM-DD, optionally with [ T]HH:MM[:SS[.frac]],
    // read in the sandbox TZ unless followed by UTC/GMT, Z or a numeric offset
    // (git's %ci)
    const ISO: [&str; 4] = [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ];
    let (wall, utc) = match s.rsplit_once(' ') {
        Some((wall, zone))
            if zone.eq_ignore_ascii_case("utc") || zone.eq_ignore_ascii_case("gmt") =>
        {
            (wall, true)
        }
        _ => (s, false),
    };
    let naive = ISO
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(wall, f).ok())
        .or_else(|| {
            NaiveDate::parse_from_str(wall, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
        });
    if let Some(dt) = naive {
        return if utc {
            Ok(dt.and_utc().fixed_offset().into())
        } else {
            timezone.local_to_utc(dt, s).map(BaseDate::from)
        };
    }
    if let Some(dt) = ISO
        .iter()
        .find_map(|f| DateTime::parse_from_str(s, &format!("{f} %#z")).ok())
    {
        return Ok(dt.into());
    }

    // Try "Mon DD, YYYY" format
    if let Ok(d) = NaiveDate::parse_from_str(s, "%b %d, %Y") {
        let dt = d
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| format!("invalid date '{}'", s))?;
        return timezone.local_to_utc(dt, s).map(BaseDate::from);
    }

    // Try RFC 2822: "Mon, 06 Apr 2026 12:00:00 +0000"
    // GNU date ignores incorrect day-of-week, so if strict parsing fails we
    // strip the DOW prefix and retry — chrono validates DOW strictly.
    if let Ok(dt) = DateTime::parse_from_rfc2822(s) {
        return Ok(dt.into());
    }
    if let Some((_, rest)) = s.split_once(", ") {
        // Parse the date/time/tz portion directly, bypassing DOW validation.
        if let Ok(dt) = DateTime::parse_from_str(rest.trim(), "%d %b %Y %H:%M:%S %z") {
            return Ok(dt.into());
        }
    }

    // Try RFC 3339 / ISO 8601 with timezone: "2024-01-15T12:00:00+00:00"
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.into());
    }

    // Day of week: "monday", "next fri", "last tuesday", at midnight. As in
    // GNU, a bare day may be today, `next` skips today, `last` is the latest
    // one before today.
    let (which, day) = lower
        .split_once(' ')
        .map_or(("this", lower.as_str()), |(which, day)| {
            (which, day.trim_start())
        });
    if let Ok(day) = day.parse::<Weekday>() {
        let today = timezone
            .naive_local(&now)
            .map(|local| local.date())
            .ok_or_else(|| format!("date out of range: '{}'", s))?;
        let ahead = i64::from(day.days_since(today.weekday()));
        let days = match which {
            "this" => ahead,
            "next" if ahead == 0 => 7,
            "next" => ahead,
            "last" => ahead - 7,
            _ => return Err(format!("date: invalid date '{}'", s)),
        };
        let midnight = today
            .checked_add_signed(Duration::days(days))
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or_else(|| format!("date out of range: '{}'", s))?;
        return timezone.local_to_utc(midnight, s).map(BaseDate::from);
    }

    Err(format!("date: invalid date '{}'", s))
}

/// Parse a date string like GNU date's -d flag.
///
/// Supports simple expressions:
///   "now", "today", "yesterday", "tomorrow", "N days ago", "+N days",
///   "monday", "next friday", "last tuesday",
///   "N weeks ago", "N months ago", "N years ago", "N hours ago",
///   "@EPOCH", "YYYY-MM-DD[ HH:MM[:SS[.frac]]][ UTC|+HHMM]"
///
/// Supports compound expressions (base and any number of modifiers):
///   "2024-01-15 + 30 days", "2024-01-15 +30 days", "yesterday - 2 hours",
///   "@1700000000 + 1 week", "2024-02-01 +1 month -1 day"
///
/// Days, weeks, months and years are calendar units in the zone of the base.
fn parse_date_string(
    s: &str,
    now: DateTime<Utc>,
    timezone: &SandboxTimezone,
) -> std::result::Result<DateTime<Utc>, String> {
    let s = strip_surrounding_quotes(s.trim());
    let out_of_range = || format!("date out of range: '{}'", s);

    // `[+-]N unit[s] [ago]`; the sign may stand apart from the number.
    const ITEM: &str =
        r"([+-]?)(\s*)([0-9]+)\s*(second|minute|hour|day|week|month|year)s?(\s+ago)?";
    let lower = s.to_ascii_lowercase();
    let modifiers = regex::Regex::new(&format!(r"^(.*?)((?:(?:^|\s+){ITEM})+)$"))
        .ok()
        .and_then(|re| re.captures(&lower)?.get(2));
    let items = regex::Regex::new(&format!(r"(?:^|\s+){ITEM}")).ok();
    let (Some(modifiers), Some(items)) = (modifiers, items) else {
        return parse_base_date(s, now, timezone).map(|base| base.instant);
    };

    // The original case, for ISO dates with `T` and `Z`.
    let base = s[..modifiers.start()].trim();
    let base = if base.is_empty() {
        now.into()
    } else {
        let parsed = parse_base_date(base, now, timezone)
            .map_err(|_| format!("date: invalid date '{}'", s))?;
        // GNU reads the `+2` of `10:00 +2 days` as a UTC offset. Refuse it
        // rather than print another time than GNU does.
        let reads_as_zone = parsed.zone.is_none()
            && base.contains(':')
            && items
                .captures(modifiers.as_str())
                .is_some_and(|first| !first[1].is_empty() && first[2].is_empty());
        if reads_as_zone {
            return Err(format!("date: invalid date '{}'", s));
        }
        parsed
    };

    let mut shift = Shift::NONE;
    for item in items.captures_iter(modifiers.as_str()) {
        let n: i64 = item[3].parse().map_err(|_| out_of_range())?;
        let negative = (&item[1] == "-") != item.get(5).is_some();
        let n = if negative { -n } else { n };
        shift = shift.add(n, &item[4]).ok_or_else(out_of_range)?;
    }
    shift.apply(base, timezone).ok_or_else(out_of_range)
}

/// Translate GNU `%N` and `%1N`..`%9N` to chrono's validated fractional-second
/// directives. Chrono remains responsible for formatting the value.
fn translate_gnu_format(format: &str) -> String {
    let mut result = String::with_capacity(format.len());
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.peek() {
                Some(&'%') => {
                    // %% → pass through both (chrono will render as literal %)
                    result.push('%');
                    result.push('%');
                    chars.next();
                }
                Some(&'N') => {
                    chars.next();
                    result.push_str("%9f");
                }
                Some(width @ '1'..='9') => {
                    let width = *width;
                    chars.next();
                    if chars.peek() == Some(&'N') {
                        chars.next();
                        result.push('%');
                        result.push(width);
                        result.push('f');
                    } else {
                        result.push('%');
                        result.push(width);
                    }
                }
                _ => {
                    result.push('%');
                }
            }
        } else {
            result.push(ch);
        }
    }
    result
}

/// Write an offset that has seconds, as local mean times do, into `format`.
/// GNU cuts them off and chrono rounds them, and `%:::z` has them only in GNU.
#[cfg(feature = "tzdata")]
fn with_offset(format: &str, offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let seconds = offset.unsigned_abs();
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut result = String::with_capacity(format.len());
    let mut rest = format;
    while let Some(at) = rest.find('%') {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("%z") {
            result.push_str(&format!("{sign}{h:02}{m:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("%:z") {
            result.push_str(&format!("{sign}{h:02}:{m:02}"));
            rest = after;
        } else if let Some(after) = rest
            .strip_prefix("%::z")
            .or_else(|| rest.strip_prefix("%:::z"))
        {
            result.push_str(&format!("{sign}{h:02}:{m:02}:{s:02}"));
            rest = after;
        } else {
            // `%` and what follows it, so that the `z` of `%%z` stays.
            let len = rest.chars().take(2).map(char::len_utf8).sum();
            result.push_str(&rest[..len]);
            rest = &rest[len..];
        }
    }
    result.push_str(rest);
    result
}

/// Format an RFC 2822 date string from a UTC datetime.
fn format_rfc2822(dt: &DateTime<Utc>, timezone: &SandboxTimezone) -> String {
    timezone.format(dt, "%a, %d %b %Y %H:%M:%S %z")
}

/// Format an ISO 8601 date string.
fn format_iso8601(dt: &DateTime<Utc>, timezone: &SandboxTimezone, precision: &str) -> String {
    match precision {
        "hours" => timezone.format(dt, "%Y-%m-%dT%H%:z"),
        "minutes" => timezone.format(dt, "%Y-%m-%dT%H:%M%:z"),
        "seconds" | "s" => timezone.format(dt, "%Y-%m-%dT%H:%M:%S%:z"),
        // "date" or default
        _ => timezone.format(dt, "%Y-%m-%d"),
    }
}

#[async_trait]
impl Builtin for Date {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: date [+FORMAT] [-u] [-R] [-I[TIMESPEC]] [-d STRING] [-r FILE]\nDisplay the current time in the given FORMAT, or set the system date.\n\n  +FORMAT\toutput date according to FORMAT\n  -d, --date=STRING\tdisplay time described by STRING\n  -f, --file=DATEFILE\tlike --date; once for each line of DATEFILE\n  -r, --reference=FILE\tdisplay the last modification time of FILE\n  -u, --utc\tprint Coordinated Universal Time (UTC)\n  -R, --rfc-email\toutput RFC 2822 formatted date\n  -I[FMT], --iso-8601[=FMT]\toutput ISO 8601 date/time (FMT: date, hours, minutes, seconds)\n  TZ\t\tIANA timezone or POSIX rule for parsing and display (default: UTC)\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("date (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut utc = false;
        let mut format_arg: Option<String> = None;
        let mut date_str: Option<String> = None;
        let mut ref_file: Option<String> = None;
        let mut batch_file: Option<String> = None;
        let mut rfc2822 = false;
        let mut iso8601: Option<String> = None;

        // GNU getopt surface: bundles (`-ud@0`), attached values, long
        // options with `=` or a separate value, unambiguous prefixes.
        let (parsed, operands) = match super::arg_parser::gnu_getopt(
            "date",
            ctx.args,
            "d:f:r:uRI::",
            &[
                ("date", OptArg::Required, 'd'),
                ("file", OptArg::Required, 'f'),
                ("reference", OptArg::Required, 'r'),
                ("utc", OptArg::No, 'u'),
                ("universal", OptArg::No, 'u'),
                ("rfc-2822", OptArg::No, 'R'),
                ("rfc-email", OptArg::No, 'R'),
                ("iso-8601", OptArg::Optional, 'I'),
            ],
            true,
            1,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        for o in parsed {
            let val = o.value.unwrap_or_default();
            match o.key {
                'd' => date_str = Some(strip_surrounding_quotes(&val).to_string()),
                'f' => batch_file = Some(val),
                'r' => ref_file = Some(val),
                'u' => utc = true,
                'R' => rfc2822 = true,
                _ => {
                    iso8601 = Some(if val.is_empty() {
                        "date".to_string()
                    } else {
                        val
                    })
                }
            }
        }
        if let Some(fmt) = operands.iter().find(|s| s.starts_with('+')) {
            format_arg = Some(fmt.clone());
        }
        // GNU date reads an operand without `+` as a date to set: the
        // sandbox clock cannot be set, and anything else is not a date.
        if let Some(op) = operands.iter().find(|s| !s.starts_with('+')) {
            let msg = if !op.is_empty() && op.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                "date: cannot set date: Operation not permitted\n".to_string()
            } else {
                format!("date: invalid date '{op}'\n")
            };
            return Ok(ExecResult::err(msg, 1));
        }

        let sources = [&date_str, &batch_file, &ref_file];
        if sources.iter().filter(|s| s.is_some()).count() > 1 {
            return Ok(ExecResult::err(
                "date: the options to specify dates for printing are mutually exclusive\n\
                 Try 'date --help' for more information.\n",
                1,
            ));
        }

        // THREAT[TM-INF-018]: Resolve only the virtual environment's TZ.
        let selected_timezone = match SandboxTimezone::from_env(ctx.env.get("TZ")) {
            Ok(timezone) => timezone,
            Err(message) => return Ok(ExecResult::err(format!("{message}\n"), 1)),
        };
        let display_timezone = if utc {
            &SandboxTimezone::Utc
        } else {
            &selected_timezone
        };

        // Get the datetime to format
        // THREAT[TM-INF-018]: Use virtual time if configured
        let now = self.now();

        let render = |dt_utc: &DateTime<Utc>| {
            render(
                dt_utc,
                display_timezone,
                rfc2822,
                iso8601.as_deref(),
                format_arg.as_deref(),
            )
        };

        if let Some(file) = &batch_file {
            return each_line(&ctx, file, |line| {
                parse_date_string(line, now, &selected_timezone).and_then(|dt| render(&dt))
            })
            .await;
        }

        // Resolve the datetime: -r (file mtime) > -d (date string) > now
        let dt_utc;
        if let Some(ref file) = ref_file {
            // -r / --reference: stat file to get modification time
            // Resolve relative paths against CWD (fix for issue #1225)
            let path = resolve_path(ctx.cwd, file);
            match ctx.fs.stat(&path).await {
                Ok(meta) => {
                    dt_utc = crate::time_compat::to_chrono_utc(meta.modified);
                }
                Err(_) => {
                    return Ok(ExecResult::err(
                        format!("date: cannot stat '{}': No such file or directory\n", file),
                        1,
                    ));
                }
            }
        } else if let Some(ref ds) = date_str {
            dt_utc = match parse_date_string(ds, now, &selected_timezone) {
                Ok(dt) => dt,
                Err(e) => return Ok(ExecResult::err(format!("{}\n", e), 1)),
            };
        } else {
            dt_utc = now;
        };

        Ok(match render(&dt_utc) {
            Ok(line) => ExecResult::ok(format!("{line}\n")),
            Err(message) => ExecResult::err(format!("{message}\n"), 1),
        })
    }
}

/// One date as `-R`, `-I` or `+FORMAT` ask for it.
fn render(
    dt_utc: &DateTime<Utc>,
    timezone: &SandboxTimezone,
    rfc2822: bool,
    iso8601: Option<&str>,
    format: Option<&str>,
) -> std::result::Result<String, String> {
    if rfc2822 {
        return Ok(format_rfc2822(dt_utc, timezone));
    }
    if let Some(precision) = iso8601 {
        return Ok(format_iso8601(dt_utc, timezone, precision));
    }
    let format = match format {
        Some(fmt) => strip_surrounding_quotes(&fmt[1..]), // Strip leading '+'
        None => "%a %b %e %H:%M:%S %Z %Y",
    };
    // Translate GNU-only fractional seconds to chrono's safe formatter.
    let format = translate_gnu_format(format);
    // SECURITY: Validate format string before use to prevent panics
    // THREAT[TM-INT-003]: Invalid format strings could cause chrono to panic
    validate_format(&format).map_err(|e| format!("date: {e}"))?;
    Ok(timezone.format(dt_utc, &format).to_string())
}

/// `date -f FILE`: one date per line. A line that is no date is reported and
/// the others still print.
async fn each_line(
    ctx: &Context<'_>,
    file: &str,
    render: impl Fn(&str) -> std::result::Result<String, String>,
) -> Result<ExecResult> {
    let text = if file == "-" {
        ctx.stdin.cloned().unwrap_or_default()
    } else {
        match ctx.fs.read_file(&resolve_path(ctx.cwd, file)).await {
            Ok(bytes) => {
                ctx.consume_budget_input(bytes.len())?;
                bytes.into()
            }
            Err(e) => {
                let reason = crate::error::io_error_reason(&e);
                return Ok(ExecResult::err(format!("date: {file}: {reason}\n"), 1));
            }
        }
    };
    let budget = ctx
        .execution_budget()
        .map(|budget| {
            budget
                .try_with(Clone::clone)
                .map_err(|_| crate::Error::Cancelled)
        })
        .transpose()?;
    // THREAT[TM-DOS-103]: a line of one byte prints 30, so the output is
    // charged as it grows, not only the input.
    let mut out = crate::limits::BudgetedBytes::new(budget.as_ref())?;
    let mut err = crate::limits::BudgetedBytes::new(budget.as_ref())?;
    for line in text.text_lossy().lines() {
        ctx.consume_budget_work(1)?;
        let (sink, message) = match render(line) {
            Ok(message) => (&mut out, message),
            Err(message) => (&mut err, super::cap_diagnostic(message, 1024)),
        };
        sink.try_extend_from_slice(message.as_bytes())?;
        sink.try_push(b'\n')?;
    }
    let failed = !err.is_empty();
    Ok(ExecResult {
        stdout: out.into_parts().0.into(),
        stderr: err.into_parts().0.into(),
        exit_code: i32::from(failed),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::InMemoryFs;

    async fn run_date(args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Date::default().execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_date_default() {
        let result = run_date(&[]).await;
        assert_eq!(result.exit_code, 0);
        // Just check it outputs something with a newline
        assert!(result.stdout.ends_with('\n'));
        assert!(result.stdout.len() > 10);
    }

    #[tokio::test]
    async fn test_date_invalid_option() {
        let result = run_date(&["-Q"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    /// TM-INF-018: fixed_epoch wins over real clock.
    #[test]
    fn date_fixed_epoch_returns_fixed_time() {
        let fixed = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
        let d = Date::with_clock(crate::time_compat::WallClock::fixed(fixed));
        assert_eq!(d.now(), fixed);
    }

    /// TM-INF-018: non-zero offset shifts the real clock without
    /// freezing it. Verify the offset is applied within a sub-second
    /// tolerance vs `Utc::now() + offset`.
    #[test]
    fn date_offset_seconds_shifts_real_clock() {
        let offset: i64 = 365 * 24 * 60 * 60; // +1 year
        let d = Date::with_clock(crate::time_compat::WallClock::offset(offset));
        let before = Utc::now(); // std-time-ok: test-only, runs natively
        let observed = d.now();
        let after = Utc::now(); // std-time-ok: test-only, runs natively
        let expected_low = before + chrono::Duration::seconds(offset);
        let expected_high = after + chrono::Duration::seconds(offset);
        assert!(
            observed >= expected_low && observed <= expected_high,
            "offset clock {observed} not in [{expected_low}, {expected_high}]"
        );
    }

    /// TM-INF-018: fixed_epoch takes priority if both modes are set
    /// (defensive — the builder enforces exclusivity but the struct
    /// fields are pub(crate)-ish and could be combined directly).
    #[test]
    fn date_fixed_epoch_overrides_offset() {
        let fixed = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
        let d = Date::with_clock(WallClock::resolve(Some(fixed.timestamp()), Some(99_999)));
        assert_eq!(d.now(), fixed);
    }

    /// TM-INF-018: zero offset = real clock (no allocation overhead path).
    #[test]
    fn date_zero_offset_uses_real_clock() {
        let d = Date::with_clock(crate::time_compat::WallClock::offset(0));
        let before = Utc::now(); // std-time-ok: test-only, runs natively
        let observed = d.now();
        let after = Utc::now(); // std-time-ok: test-only, runs natively
        assert!(observed >= before && observed <= after);
    }

    #[tokio::test]
    async fn test_date_format_year() {
        let result = run_date(&["+%Y"]).await;
        assert_eq!(result.exit_code, 0);
        // Should be a 4-digit year
        let year = result.stdout.trim();
        assert_eq!(year.len(), 4);
        assert!(year.chars().all(|c| c.is_ascii_digit()));
    }

    #[tokio::test]
    async fn test_date_format_iso() {
        let result = run_date(&["+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        // Should be like 2024-01-15
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
        assert!(date.chars().nth(4) == Some('-'));
        assert!(date.chars().nth(7) == Some('-'));
    }

    #[tokio::test]
    async fn test_date_epoch() {
        let result = run_date(&["+%s"]).await;
        assert_eq!(result.exit_code, 0);
        // Should be a valid unix timestamp (10 digits or more)
        let epoch = result.stdout.trim();
        assert!(epoch.len() >= 10);
        assert!(epoch.parse::<i64>().is_ok());
    }

    #[tokio::test]
    async fn test_date_utc() {
        let result = run_date(&["-u", "+%Z"]).await;
        assert_eq!(result.exit_code, 0);
        // Should show UTC timezone
        let tz = result.stdout.trim();
        assert!(tz.contains("UTC") || tz == "+0000" || tz == "+00:00");
    }

    #[tokio::test]
    async fn test_date_time_format() {
        let result = run_date(&["+%H:%M:%S"]).await;
        assert_eq!(result.exit_code, 0);
        // Should be like 12:34:56
        let time = result.stdout.trim();
        assert_eq!(time.len(), 8);
        let parts: Vec<&str> = time.split(':').collect();
        assert_eq!(parts.len(), 3);
    }

    // Tests from main: timezone handling
    #[tokio::test]
    async fn test_date_timezone_utc() {
        // %Z with UTC should always work and produce "UTC"
        let result = run_date(&["-u", "+%Z"]).await;
        assert_eq!(result.exit_code, 0);
        let tz = result.stdout.trim();
        assert!(tz.contains("UTC") || tz == "+0000" || tz == "+00:00");
    }

    #[tokio::test]
    async fn test_date_default_format_includes_timezone() {
        // The default format includes %Z - this tests that it doesn't panic
        let result = run_date(&[]).await;
        assert_eq!(result.exit_code, 0);
        // Default format: "%a %b %e %H:%M:%S %Z %Y"
        // Should contain a year
        let output = result.stdout.trim();
        assert!(
            output.len() > 15,
            "Default format should produce substantial output"
        );
    }

    #[tokio::test]
    async fn test_date_timezone_local() {
        // %Z with local time - this is the case that can fail in some environments
        // With our fix, it should either succeed or return a graceful error
        let result = run_date(&["+%Z"]).await;
        // Either succeeds with exit_code 0, or fails gracefully with exit_code 1
        if result.exit_code == 0 {
            // Successful: output should be non-empty
            assert!(!result.stdout.trim().is_empty());
        } else {
            // Failed gracefully: should have error message
            assert!(result.stderr.contains("date:"));
            assert!(result.stderr.contains("failed to format"));
        }
    }

    #[tokio::test]
    async fn test_date_combined_format_with_timezone() {
        // Test combination of formats including %Z
        let result = run_date(&["-u", "+%Y-%m-%d %H:%M:%S %Z"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        // Should have date, time, and timezone
        assert!(output.contains('-')); // Date separator
        assert!(output.contains(':')); // Time separator
    }

    #[tokio::test]
    async fn test_date_empty_format() {
        // Empty format string (just "+")
        let result = run_date(&["+"]).await;
        assert_eq!(result.exit_code, 0);
        // Should produce just a newline
        assert_eq!(result.stdout, "\n");
    }

    #[tokio::test]
    async fn test_date_literal_text_in_format() {
        // Format with literal text
        let result = run_date(&["+Today is %A"]).await;
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.starts_with("Today is "));
    }

    // Tests for invalid format validation (TM-INT-003)
    #[tokio::test]
    async fn test_date_invalid_format_specifier() {
        // Invalid format specifier should return error, not panic
        let result = run_date(&["+%Q"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid format string"));
        assert!(result.stdout.is_empty());
    }

    #[tokio::test]
    async fn test_date_incomplete_format_specifier() {
        // Incomplete specifier at end should return error, not panic
        let result = run_date(&["+%Y-%m-%"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid format string"));
    }

    #[tokio::test]
    async fn test_date_mixed_valid_invalid_format() {
        // Mix of valid and invalid should still error
        let result = run_date(&["+%Y-%Q-%d"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid format string"));
    }

    // === Tests for -d / --date flag ===

    #[tokio::test]
    async fn test_date_d_now() {
        let result = run_date(&["-d", "now", "+%Y"]).await;
        assert_eq!(result.exit_code, 0);
        let year = result.stdout.trim();
        assert_eq!(year.len(), 4);
    }

    #[tokio::test]
    async fn test_date_d_yesterday() {
        let result = run_date(&["-d", "yesterday", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    /// Relative offsets that overflow i64 or the chrono range must report an
    /// error, not panic (e.g. the years scaled to months, then base + offset).
    #[tokio::test]
    async fn test_date_d_relative_overflow_no_panic() {
        for spec in [
            "30000000000000000 years",
            "+9000000000000000000 days",
            "300000000000000000 months ago",
        ] {
            let result = run_date(&["-d", spec, "+%Y"]).await;
            assert_ne!(result.exit_code, 0, "spec '{spec}' should fail cleanly");
        }
    }

    #[tokio::test]
    async fn test_date_d_tomorrow() {
        let result = run_date(&["-d", "tomorrow", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    #[tokio::test]
    async fn test_date_d_days_ago() {
        let result = run_date(&["-d", "30 days ago", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    #[tokio::test]
    async fn test_date_d_epoch() {
        let result = run_date(&["-u", "-d", "@0", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "1970-01-01");
    }

    #[tokio::test]
    async fn test_date_d_epoch_defaults_to_utc() {
        let result = run_date(&["-d", "@0", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "1970-01-01");
    }

    #[tokio::test]
    async fn test_date_d_iso_date() {
        let result = run_date(&["-d", "2024-01-15", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2024-01-15");
    }

    #[tokio::test]
    async fn test_date_d_iso_datetime() {
        let result = run_date(&["-d", "2024-06-15 14:30:00", "+%H:%M"]).await;
        assert_eq!(result.exit_code, 0);
        // In UTC mode this is exact; in local mode it depends on timezone
        assert!(result.stdout.trim().contains(':'));
    }

    #[tokio::test]
    async fn test_date_d_invalid() {
        let result = run_date(&["-d", "not a date"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid date"));
    }

    /// Expected values match GNU date 9.12.
    #[tokio::test]
    async fn test_date_d_iso_times_and_zones() {
        for (input, expected) in [
            ("2026-10-08 14:30", "2026-10-08 14:30:00.000000000"),
            ("2026-10-08T14:30", "2026-10-08 14:30:00.000000000"),
            ("2026-10-08 14:30:15.25", "2026-10-08 14:30:15.250000000"),
            ("2026-10-08 14:30 UTC", "2026-10-08 14:30:00.000000000"),
            ("2026-10-08 14:30:15 gmt", "2026-10-08 14:30:15.000000000"),
            ("2026-10-08T14:30Z", "2026-10-08 14:30:00.000000000"),
            ("2026-10-08 14:30:15 +0200", "2026-10-08 12:30:15.000000000"),
            ("2026-10-08 14:30:15+02:00", "2026-10-08 12:30:15.000000000"),
            ("2026-10-08 14:30:15 -05", "2026-10-08 19:30:15.000000000"),
            ("2026-10-08 UTC", "2026-10-08 00:00:00.000000000"),
        ] {
            let result = run_date(&["-u", "-d", input, "+%F %T.%N"]).await;
            assert_eq!(result.stdout.trim(), expected, "{input}");
        }
    }

    #[tokio::test]
    async fn test_date_d_iso_invalid_fields() {
        for input in [
            "2026-02-30 10:00",
            "2026-10-08 24:00",
            "2026-10-08 12:60",
            "2026-10-08 -05",
            "2026-10-08 14:30 +2500",
        ] {
            let result = run_date(&["-d", input]).await;
            assert_eq!(result.exit_code, 1, "{input}");
            assert!(result.stderr.contains("invalid date"), "{input}");
        }
    }

    #[tokio::test]
    async fn test_date_d_relative_weeks() {
        let result = run_date(&["-d", "2 weeks ago", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    #[tokio::test]
    async fn test_date_d_plus_days() {
        let result = run_date(&["-d", "+7 days", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    /// An update of jiff-tzdb that jiff cannot read would turn zones into UTC.
    #[cfg(feature = "tzdata")]
    #[test]
    fn every_bundled_zone_is_readable() {
        for name in jiff_tzdb::available() {
            assert!(iana::Zone::from_tz(name).is_some(), "{name}");
        }
    }

    #[cfg(feature = "tzdata")]
    #[test]
    fn weekday_timezone_conversion_checks_range() {
        for (now, tz) in [
            (DateTime::<Utc>::MAX_UTC, "Etc/GMT-14"),
            (DateTime::<Utc>::MIN_UTC, "Etc/GMT+12"),
        ] {
            let tz = SandboxTimezone::Iana(iana::Zone::from_tz(tz).unwrap());
            assert!(parse_date_string("monday", now, &tz).is_err());
        }
    }

    #[test]
    fn weekday_calendar_arithmetic_checks_range() {
        let max = DateTime::<Utc>::MAX_UTC;
        let min = DateTime::<Utc>::MIN_UTC;
        assert!(
            parse_date_string(
                &format!("next {}", max.weekday()),
                max,
                &SandboxTimezone::Utc
            )
            .is_err()
        );
        assert!(
            parse_date_string(
                &format!("last {}", min.weekday()),
                min,
                &SandboxTimezone::Utc
            )
            .is_err()
        );
    }

    /// From Thursday 2026-10-08 12:00 UTC; expected days match GNU date.
    #[test]
    fn test_date_d_weekdays() {
        let now = DateTime::from_timestamp(1_791_460_800, 0).unwrap();
        for (input, expected) in [
            ("thursday", "2026-10-08"),
            ("next thursday", "2026-10-15"),
            ("last thursday", "2026-10-01"),
            ("monday", "2026-10-12"),
            ("next mon", "2026-10-12"),
            ("last  Fri", "2026-10-02"),
        ] {
            let dt = parse_date_string(input, now, &SandboxTimezone::Utc).unwrap();
            assert_eq!(
                dt.format("%F %T").to_string(),
                format!("{expected} 00:00:00"),
                "{input}"
            );
        }
        assert_eq!(
            parse_date_string("today", now, &SandboxTimezone::Utc),
            Ok(now)
        );
    }

    /// From Thursday 2026-12-31 12:00 UTC; expected dates match GNU date.
    #[test]
    fn test_date_d_calendar_units_from_now() {
        let now = DateTime::from_timestamp(1_798_718_400, 0).unwrap();
        for (input, expected) in [
            ("1 month ago", "2026-12-01"),
            ("6 months ago", "2026-07-01"),
            ("+2 months", "2027-03-03"),
            ("next month", "2027-01-31"),
            ("last month", "2026-12-01"),
            ("1 year ago", "2025-12-31"),
            ("next year", "2027-12-31"),
            ("yesterday", "2026-12-30"),
            ("tomorrow -1 year", "2026-01-01"),
        ] {
            let dt = parse_date_string(input, now, &SandboxTimezone::Utc).unwrap();
            assert_eq!(
                dt.format("%F %T").to_string(),
                format!("{expected} 12:00:00"),
                "{input}"
            );
        }
    }

    /// `next <word>` used to read an unknown word as a zero offset and
    /// print the current time.
    #[tokio::test]
    async fn test_date_d_unknown_word_is_invalid() {
        for input in ["next blursday", "last blah"] {
            let result = run_date(&["-d", input]).await;
            assert_eq!(result.exit_code, 1, "{input}");
            assert!(result.stderr.contains("invalid date"), "{input}");
        }
    }

    #[tokio::test]
    async fn test_date_long_date_flag() {
        let result = run_date(&["--date=yesterday", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    // === Compound date expression tests ===

    #[tokio::test]
    async fn test_date_d_compound_date_minus_days() {
        // GNU date supports: date -d "2024-06-15 - 30 days"
        let result = run_date(&["-d", "2024-06-15 - 30 days", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2024-05-16");
    }

    #[tokio::test]
    async fn test_date_d_compound_date_plus_days() {
        // GNU date supports: date -d "2024-01-15 + 30 days"
        let result = run_date(&["-d", "2024-01-15 + 30 days", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2024-02-14");
    }

    #[tokio::test]
    async fn test_date_d_compound_date_minus_months() {
        let result = run_date(&["-d", "2024-03-15 - 2 months", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
        assert!(date.starts_with("2024-01"));
    }

    #[tokio::test]
    async fn test_date_d_compound_epoch_minus_days() {
        // date -d "@1700000000 - 1 day"
        let result = run_date(&["-d", "@1700000000 - 1 day", "+%s"]).await;
        assert_eq!(result.exit_code, 0);
        let epoch: i64 = result.stdout.trim().parse().unwrap();
        assert_eq!(epoch, 1700000000 - 86400);
    }

    #[tokio::test]
    async fn test_date_d_compound_yesterday_plus_hours() {
        // date -d "yesterday + 12 hours"
        let result = run_date(&["-d", "yesterday + 12 hours", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    // === --date= quote stripping tests ===

    #[tokio::test]
    async fn test_date_long_date_with_double_quotes() {
        // Parser bug: --date="30 days ago" passes literal quotes
        // The date builtin should strip them
        let result = run_date(&["--date=\"30 days ago\"", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    #[tokio::test]
    async fn test_date_long_date_with_single_quotes() {
        let result = run_date(&["--date='yesterday'", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        assert_eq!(date.len(), 10);
    }

    #[tokio::test]
    async fn test_date_lone_single_quote_input_no_panic() {
        let result = run_date(&["-d", "'", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid date"));
    }

    #[tokio::test]
    async fn test_date_lone_double_quote_input_no_panic() {
        let result = run_date(&["-d", "\"", "+%Y-%m-%d"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid date"));
    }

    // === --date with RFC 2822 input ===

    #[tokio::test]
    async fn test_date_parse_rfc2822_input() {
        let result = run_date(&["+%B %d, %Y", "--date=Mon, 06 Apr 2026 12:00:00 +0000"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "April 06, 2026");
    }

    #[tokio::test]
    async fn test_date_parse_rfc2822_epoch_output() {
        let result = run_date(&["+%s", "--date=Wed, 01 Jan 2020 00:00:00 +0000"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "1577836800");
    }

    #[tokio::test]
    async fn test_date_parse_rfc2822_mismatched_dow() {
        // April 11, 2026 is Saturday, not Thursday — GNU date ignores wrong DOW
        let result = run_date(&["+%Y-%m-%d", "--date=Thu, 11 Apr 2026 12:00:00 +0000"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2026-04-11");
    }

    #[tokio::test]
    async fn test_date_parse_rfc3339_input() {
        let result = run_date(&["+%Y", "--date=2024-06-15T12:00:00+00:00"]).await;
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "2024");
    }

    // === -R (RFC 2822) tests ===

    #[tokio::test]
    async fn test_date_rfc2822() {
        let result = run_date(&["-R"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        // RFC 2822: "Mon, 15 Jan 2024 12:00:00 +0000"
        assert!(output.contains(','), "RFC 2822 should contain comma");
        assert!(output.len() > 20);
    }

    #[tokio::test]
    async fn test_date_rfc2822_utc() {
        let result = run_date(&["-u", "-R"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        assert!(output.ends_with("+0000"));
    }

    // === -I (ISO 8601) tests ===

    #[tokio::test]
    async fn test_date_iso8601_default() {
        let result = run_date(&["-I"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        // Just date: YYYY-MM-DD
        assert_eq!(output.len(), 10);
        assert!(output.contains('-'));
    }

    #[tokio::test]
    async fn test_date_iso8601_seconds() {
        let result = run_date(&["-Iseconds"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        assert!(output.contains('T'));
        assert!(output.contains(':'));
    }

    // === %N (nanoseconds) tests ===

    #[tokio::test]
    async fn test_date_nanoseconds() {
        let result = run_date(&["+%N"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        assert_eq!(output.len(), 9, "nanoseconds should be 9 digits");
        assert!(output.chars().all(|c| c.is_ascii_digit()));
    }

    #[tokio::test]
    async fn test_date_nanoseconds_in_format() {
        let result = run_date(&["+%S.%N"]).await;
        assert_eq!(result.exit_code, 0);
        let output = result.stdout.trim();
        assert!(output.contains('.'));
        let parts: Vec<&str> = output.split('.').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].len(), 9);
    }

    #[test]
    fn test_translate_gnu_nanoseconds() {
        assert_eq!(translate_gnu_format("%N"), "%9f");
        assert_eq!(translate_gnu_format("%3N"), "%3f");
        assert_eq!(translate_gnu_format("%S.%6N"), "%S.%6f");
    }

    #[test]
    fn test_translate_gnu_nanoseconds_double_percent() {
        // %%N should become %N (literal %) after chrono processes %%
        // We only expand single %N, not %%N
        assert_eq!(translate_gnu_format("%%N"), "%%N");
    }

    // Helper to run date with a pre-configured filesystem
    async fn run_date_with_fs(args: &[&str], fs: Arc<InMemoryFs>) -> ExecResult {
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Date::default().execute(ctx).await.unwrap()
    }

    // === -r / --reference (file mtime) tests ===

    #[tokio::test]
    async fn test_date_r_file_mtime() {
        use crate::fs::FileSystem;

        let fs = Arc::new(InMemoryFs::new());
        fs.mkdir(std::path::Path::new("/tmp"), true).await.unwrap();
        fs.write_file(std::path::Path::new("/tmp/test.txt"), b"hello")
            .await
            .unwrap();

        // -r should return the file's mtime, not an error
        let result = run_date_with_fs(&["-r", "/tmp/test.txt", "+%Y-%m-%d"], fs).await;
        assert_eq!(result.exit_code, 0);
        let date = result.stdout.trim();
        // Should be a valid date (YYYY-MM-DD)
        assert_eq!(date.len(), 10);
        assert!(date.contains('-'));
    }

    #[tokio::test]
    async fn test_date_r_file_not_found() {
        let fs = Arc::new(InMemoryFs::new());
        let result = run_date_with_fs(&["-r", "/nonexistent.txt"], fs).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("cannot stat"));
        assert!(result.stderr.contains("/nonexistent.txt"));
    }

    #[tokio::test]
    async fn test_date_r_with_format() {
        use crate::fs::FileSystem;

        let fs = Arc::new(InMemoryFs::new());
        fs.mkdir(std::path::Path::new("/tmp"), true).await.unwrap();
        fs.write_file(std::path::Path::new("/tmp/test.txt"), b"content")
            .await
            .unwrap();

        let result = run_date_with_fs(&["-r", "/tmp/test.txt", "+%B"], fs).await;
        assert_eq!(result.exit_code, 0);
        // Should be a month name, non-empty
        let month = result.stdout.trim();
        assert!(!month.is_empty());
    }

    #[tokio::test]
    async fn test_date_reference_long_flag() {
        use crate::fs::FileSystem;

        let fs = Arc::new(InMemoryFs::new());
        fs.mkdir(std::path::Path::new("/tmp"), true).await.unwrap();
        fs.write_file(std::path::Path::new("/tmp/test.txt"), b"content")
            .await
            .unwrap();

        let result = run_date_with_fs(&["--reference=/tmp/test.txt", "+%Y"], fs).await;
        assert_eq!(result.exit_code, 0);
        let year = result.stdout.trim();
        assert_eq!(year.len(), 4);
    }

    #[tokio::test]
    async fn test_date_r_with_utc() {
        use crate::fs::FileSystem;

        let fs = Arc::new(InMemoryFs::new());
        fs.mkdir(std::path::Path::new("/tmp"), true).await.unwrap();
        fs.write_file(std::path::Path::new("/tmp/test.txt"), b"content")
            .await
            .unwrap();

        let result = run_date_with_fs(&["-u", "-r", "/tmp/test.txt", "+%Z"], fs).await;
        assert_eq!(result.exit_code, 0);
        let tz = result.stdout.trim();
        assert!(tz.contains("UTC") || tz == "+0000" || tz == "+00:00");
    }

    // TM-INF-022: invalid-date stderr must not leak `chrono` Debug shapes.
    #[tokio::test]
    async fn no_leak_invalid_format() {
        let r =
            crate::builtins::debug_leak_check::run(r#"date -d 'not a date in any format'"#).await;
        crate::builtins::debug_leak_check::assert_no_leak(
            &r,
            "date_invalid_format",
            &["chrono::ParseError", "ParseError {"],
        );
    }
}
