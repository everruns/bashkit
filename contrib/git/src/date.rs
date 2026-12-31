//! Dates as git prints and reads them.

use crate::error::{Res, bail};
use crate::object::{parse_zone, zone_text};
use crate::repo::Repo;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Civil {
    pub(crate) year: i64,
    /// From 1.
    pub(crate) month: i64,
    pub(crate) day: i64,
    pub(crate) hour: i64,
    pub(crate) minute: i64,
    pub(crate) second: i64,
}

/// Days since 1970-01-01.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

impl Civil {
    pub(crate) fn from_epoch(time: i64) -> Self {
        let day = time.div_euclid(86400);
        let second = time.rem_euclid(86400);
        let z = day + 719_468;
        let era = z.div_euclid(146_097);
        let of_era = z.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let m = (5 * of_year + 2) / 153;
        let month = if m < 10 { m + 3 } else { m - 9 };
        Self {
            year: year + era * 400 + i64::from(month <= 2),
            month,
            day: of_year - (153 * m + 2) / 5 + 1,
            hour: second / 3600,
            minute: second / 60 % 60,
            second: second % 60,
        }
    }

    pub(crate) fn epoch(&self) -> i64 {
        days(self.year, self.month, self.day) * 86400
            + self.hour * 3600
            + self.minute * 60
            + self.second
    }
}

/// Minutes east of UTC at `time`, from the script's `TZ`.
pub(crate) fn local_zone(repo: &Repo, time: i64) -> i32 {
    zone_of(repo.host.var_set("TZ"), time)
}

pub(crate) fn zone_of(tz: Option<&str>, time: i64) -> i32 {
    let Some(tz) = tz else { return 0 };
    let tz = tz.strip_prefix(':').unwrap_or(tz);
    // The data that is built in, never a zone file of the host.
    let zone = match jiff_tzdb::get(tz) {
        Some((name, data)) => jiff::tz::TimeZone::tzif(name, data).ok(),
        None => jiff::tz::TimeZone::posix(tz).ok(),
    };
    match (zone, jiff::Timestamp::from_second(time)) {
        (Some(zone), Ok(at)) => zone.to_offset(at).seconds() / 60,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    Default,
    Iso,
    IsoStrict,
    Rfc,
    Short,
    Raw,
    Unix,
    Relative,
    Human,
    Format(String),
}

/// How to print dates: the style, and whether in the script's time zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) style: Style,
    pub(crate) local: bool,
}

impl Format {
    pub(crate) const DEFAULT: Self = Self {
        style: Style::Default,
        local: false,
    };

    pub(crate) fn parse(text: &str) -> Res<Self> {
        let text = text.strip_prefix("auto:").map_or(text, |_| "default");
        for (name, local) in [("format:", false), ("format-local:", true)] {
            if let Some(format) = text.strip_prefix(name) {
                return Ok(Self {
                    style: Style::Format(format.into()),
                    local,
                });
            }
        }
        let (name, local) = match text.strip_suffix("-local") {
            Some(name) => (name, true),
            None => (text, false),
        };
        let style = match name {
            "local" => {
                return Ok(Self {
                    style: Style::Default,
                    local: true,
                });
            }
            "default" | "normal" => Style::Default,
            "iso" | "iso8601" => Style::Iso,
            "iso-strict" | "iso8601-strict" => Style::IsoStrict,
            "rfc" | "rfc2822" => Style::Rfc,
            "short" => Style::Short,
            "raw" => Style::Raw,
            "unix" => Style::Unix,
            "relative" => Style::Relative,
            "human" => Style::Human,
            _ => bail!("unknown date format {text}"),
        };
        Ok(Self { style, local })
    }

    pub(crate) fn show(&self, repo: &Repo, time: i64, zone: i32) -> String {
        let zone = if self.local {
            local_zone(repo, time)
        } else {
            zone
        };
        let now = repo.host.now();
        show(self, time, zone, now, local_zone(repo, now))
    }
}

/// `2005-04-07T22:13:13Z`
pub(crate) fn utc(time: i64) -> String {
    show(
        &Format {
            style: Style::IsoStrict,
            local: false,
        },
        time,
        0,
        time,
        0,
    )
}

fn show(format: &Format, time: i64, zone: i32, now: i64, local: i32) -> String {
    let c = Civil::from_epoch(time.saturating_add(zone as i64 * 60));
    let day = &DAYS[(days(c.year, c.month, c.day) + 4).rem_euclid(7) as usize][..3];
    let month = &MONTHS[(c.month - 1).clamp(0, 11) as usize][..3];
    let z = zone_text(zone);
    let clock = format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second);
    match &format.style {
        Style::Default => {
            let base = format!("{day} {month} {} {clock} {}", c.day, c.year);
            if format.local {
                base
            } else {
                format!("{base} {z}")
            }
        }
        Style::Iso => format!("{:04}-{:02}-{:02} {clock} {z}", c.year, c.month, c.day),
        Style::IsoStrict => {
            let z = if zone == 0 {
                "Z".to_string()
            } else {
                format!("{}:{}", &z[..3], &z[3..])
            };
            format!("{:04}-{:02}-{:02}T{clock}{z}", c.year, c.month, c.day)
        }
        Style::Rfc => format!("{day}, {} {month} {} {clock} {z}", c.day, c.year),
        Style::Short => format!("{:04}-{:02}-{:02}", c.year, c.month, c.day),
        Style::Raw => format!("{time} {z}"),
        Style::Unix => time.to_string(),
        Style::Relative => relative(time, now),
        Style::Human => human(time, zone, now, local),
        Style::Format(pattern) => strftime(pattern, &c, zone, time),
    }
}

fn plural(n: i64, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn relative(time: i64, now: i64) -> String {
    if time > now {
        return "in the future".into();
    }
    let seconds = now - time;
    if seconds < 90 {
        return format!("{} ago", plural(seconds, "second"));
    }
    let minutes = (seconds + 30) / 60;
    if minutes < 90 {
        return format!("{} ago", plural(minutes, "minute"));
    }
    let hours = (minutes + 30) / 60;
    if hours < 36 {
        return format!("{} ago", plural(hours, "hour"));
    }
    let days = (hours + 12) / 24;
    if days < 14 {
        return format!("{} ago", plural(days, "day"));
    }
    if days < 70 {
        return format!("{} ago", plural((days + 3) / 7, "week"));
    }
    if days < 365 {
        return format!("{} ago", plural((days + 15) / 30, "month"));
    }
    if days < 1825 {
        let months = (days * 12 * 2 + 365) / (365 * 2);
        let (years, months) = (months / 12, months % 12);
        return if months > 0 {
            format!("{}, {} ago", plural(years, "year"), plural(months, "month"))
        } else {
            format!("{} ago", plural(years, "year"))
        };
    }
    format!("{} ago", plural((days + 183) / 365, "year"))
}

fn human(time: i64, zone: i32, now: i64, local: i32) -> String {
    let c = Civil::from_epoch(time + zone as i64 * 60);
    let n = Civil::from_epoch(now + local as i64 * 60);
    let day_of = |c: &Civil| days(c.year, c.month, c.day);
    let age = day_of(&n) - day_of(&c);
    let same_year = c.year == n.year;
    if same_year && age == 0 && time <= now {
        return relative(time, now);
    }
    let day = &DAYS[(day_of(&c) + 4).rem_euclid(7) as usize][..3];
    let month = &MONTHS[(c.month - 1).clamp(0, 11) as usize][..3];
    let recent = same_year && c.month == n.month && c.day < n.day && c.day + 5 > n.day;
    let zone = if zone != local {
        format!(" {}", zone_text(zone))
    } else {
        String::new()
    };
    if recent {
        return format!("{day} {:02}:{:02}{zone}", c.hour, c.minute);
    }
    if same_year {
        return format!(
            "{day} {month} {} {:02}:{:02}{zone}",
            c.day, c.hour, c.minute
        );
    }
    format!("{month} {} {}", c.day, c.year)
}

fn strftime(pattern: &str, c: &Civil, zone: i32, time: i64) -> String {
    let day_number = days(c.year, c.month, c.day);
    let weekday = (day_number + 4).rem_euclid(7);
    let day = DAYS[weekday as usize];
    let month = MONTHS[(c.month - 1).clamp(0, 11) as usize];
    let yday = day_number - days(c.year, 1, 1);
    let hour12 = if c.hour % 12 == 0 { 12 } else { c.hour % 12 };
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(code) = chars.next() else {
            out.push('%');
            break;
        };
        let text = match code {
            'a' => day[..3].into(),
            'A' => day.into(),
            'b' | 'h' => month[..3].into(),
            'B' => month.into(),
            'c' => format!(
                "{} {} {:2} {:02}:{:02}:{:02} {}",
                &day[..3],
                &month[..3],
                c.day,
                c.hour,
                c.minute,
                c.second,
                c.year
            ),
            'C' => format!("{:02}", c.year / 100),
            'd' => format!("{:02}", c.day),
            'D' | 'x' => format!("{:02}/{:02}/{:02}", c.month, c.day, c.year % 100),
            'e' => format!("{:2}", c.day),
            'F' => format!("{}-{:02}-{:02}", c.year, c.month, c.day),
            'H' => format!("{:02}", c.hour),
            'I' => format!("{hour12:02}"),
            'j' => format!("{:03}", yday + 1),
            'k' => format!("{:2}", c.hour),
            'l' => format!("{hour12:2}"),
            'm' => format!("{:02}", c.month),
            'M' => format!("{:02}", c.minute),
            'n' => "\n".into(),
            'p' => if c.hour < 12 { "AM" } else { "PM" }.into(),
            'P' => if c.hour < 12 { "am" } else { "pm" }.into(),
            'r' => format!(
                "{hour12:02}:{:02}:{:02} {}",
                c.minute,
                c.second,
                if c.hour < 12 { "AM" } else { "PM" }
            ),
            'R' => format!("{:02}:{:02}", c.hour, c.minute),
            's' => time.to_string(),
            'S' => format!("{:02}", c.second),
            't' => "\t".into(),
            'T' | 'X' => format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second),
            'u' => if weekday == 0 { 7 } else { weekday }.to_string(),
            'U' => format!("{:02}", (yday + 7 - weekday) / 7),
            'w' => weekday.to_string(),
            'W' => format!("{:02}", (yday + 7 - (weekday + 6) % 7) / 7),
            'y' => format!("{:02}", c.year.rem_euclid(100)),
            'Y' => c.year.to_string(),
            'z' => zone_text(zone),
            'Z' => {
                if zone == 0 {
                    "UTC".into()
                } else {
                    String::new()
                }
            }
            '%' => "%".into(),
            other => format!("%{other}"),
        };
        out.push_str(&text);
    }
    out
}

/// A complete date, as in `GIT_AUTHOR_DATE`: the time and its zone.
pub(crate) fn parse_exact(repo: &Repo, text: &str) -> Option<(i64, i32)> {
    let parsed = scan(text)?;
    parsed.complete(|t| local_zone(repo, t))
}

#[derive(Default, Debug)]
struct Scanned {
    date: Option<(i64, i64, i64)>,
    clock: Option<(i64, i64, i64)>,
    zone: Option<i32>,
    raw: Option<i64>,
}

impl Scanned {
    fn complete(&self, zone_at: impl Fn(i64) -> i32) -> Option<(i64, i32)> {
        if let Some(raw) = self.raw {
            return Some((raw, self.zone.unwrap_or(0)));
        }
        let (year, month, day) = self.date?;
        let (hour, minute, second) = self.clock?;
        let civil = Civil {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
        .epoch();
        let zone = self
            .zone
            .unwrap_or_else(|| zone_at(civil - zone_at(civil) as i64 * 60));
        Some((civil - zone as i64 * 60, zone))
    }
}

fn month_number(word: &str) -> Option<i64> {
    let word = word.to_ascii_lowercase();
    if word.len() < 3 {
        return None;
    }
    MONTHS
        .iter()
        .position(|m| m.to_ascii_lowercase().starts_with(&word))
        .map(|n| n as i64 + 1)
}

fn parse_clock(word: &str) -> Option<(i64, i64, i64)> {
    let word = word.split('.').next()?;
    let mut parts = word.split(':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    let second = match parts.next() {
        Some(s) => s.parse().ok()?,
        None => 0,
    };
    let fine = parts.next().is_none()
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..=60).contains(&second);
    fine.then_some((hour, minute, second))
}

fn valid_day(year: i64, month: i64, day: i64) -> Option<(i64, i64, i64)> {
    let year = match year {
        0..=37 => year + 2000,
        70..=99 => year + 1900,
        _ => year,
    };
    ((1..=12).contains(&month) && (1..=31).contains(&day) && (1969..=9999).contains(&year))
        .then_some((year, month, day))
}

/// `2020-01-31`, `2020/01/31`, `2020.01.31`, `01/31/2020`, `31.01.2020`
fn parse_day(word: &str) -> Option<(i64, i64, i64)> {
    let sep = word.chars().find(|c| !c.is_ascii_digit())?;
    if !matches!(sep, '-' | '/' | '.') {
        return None;
    }
    let parts: Vec<i64> = word
        .split(sep)
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [a, b, c] = parts[..] else { return None };
    if word.find(sep)? >= 3 {
        return valid_day(a, b, c).or_else(|| valid_day(a, c, b));
    }
    match sep {
        '/' => valid_day(c, a, b).or_else(|| valid_day(c, b, a)),
        '.' => valid_day(c, b, a),
        _ => valid_day(a, b, c).or_else(|| valid_day(c, b, a)),
    }
}

/// Zones by name are few in git; these are the ones that still appear.
fn named_zone(word: &str) -> Option<i32> {
    Some(match word.to_ascii_uppercase().as_str() {
        "Z" | "UTC" | "GMT" | "UT" => 0,
        "EST" => -300,
        "EDT" => -240,
        "CST" => -360,
        "CDT" => -300,
        "MST" => -420,
        "MDT" => -360,
        "PST" => -480,
        "PDT" => -420,
        "CET" | "BST" => 60,
        "CEST" | "EET" => 120,
        "EEST" => 180,
        "JST" => 540,
        _ => return None,
    })
}

fn zone_word(word: &str) -> Option<i32> {
    let plain = word.replace(':', "");
    match plain.len() {
        3 => parse_zone(&format!("{plain}00")),
        _ => parse_zone(&plain),
    }
}

/// Read a date where every part is recognized, or nothing.
fn scan(text: &str) -> Option<Scanned> {
    let text = text.trim();
    let mut out = Scanned::default();
    if let Some(rest) = text.strip_prefix('@') {
        let mut words = rest.split_whitespace();
        out.raw = Some(words.next()?.parse().ok()?);
        out.zone = match words.next() {
            Some(zone) => Some(zone_word(zone)?),
            None => None,
        };
        return Some(out);
    }
    let mut words: Vec<&str> = text
        .split([' ', ',', '\t'])
        .filter(|w| !w.is_empty())
        .collect();
    if let [first, rest @ ..] = &words[..]
        && first.len() >= 9
        && first.bytes().all(|b| b.is_ascii_digit())
    {
        out.raw = first.parse().ok();
        out.zone = match rest {
            [] => None,
            [zone] => Some(zone_word(zone)?),
            _ => return None,
        };
        return Some(out);
    }
    // `2020-01-31T10:00:00+02:00` holds three words.
    let split;
    if let [first, rest @ ..] = &words[..]
        && let Some((day, clock)) = first.split_once('T')
        && parse_day(day).is_some()
    {
        let zone_at = clock.find(['+', '-', 'Z']).unwrap_or(clock.len());
        split = [day, &clock[..zone_at], &clock[zone_at..]];
        words = split
            .iter()
            .copied()
            .filter(|w| !w.is_empty())
            .chain(rest.iter().copied())
            .collect();
    }
    let (mut year, mut month, mut day) = (None, None, None);
    for word in words {
        if word.starts_with(['+', '-'])
            && let Some(zone) = zone_word(word)
        {
            out.zone = Some(zone);
        } else if let Some(clock) = word.contains(':').then(|| parse_clock(word)).flatten() {
            out.clock = Some(clock);
        } else if let Some(date) = parse_day(word) {
            out.date = Some(date);
        } else if let Ok(n) = word.parse::<i64>() {
            if word.len() == 4 {
                year = Some(n);
            } else {
                day = Some(n);
            }
        } else if let Some(m) = month_number(word) {
            month = Some(m);
        } else if let Some(zone) = named_zone(word) {
            out.zone = Some(zone);
        } else if !weekday(word).is_some() {
            return None;
        }
    }
    if let (Some(year), Some(month), Some(day)) = (year, month, day) {
        out.date = valid_day(year, month, day);
    }
    Some(out)
}

fn weekday(word: &str) -> Option<i64> {
    let word = word.to_ascii_lowercase();
    if word.len() < 3 {
        return None;
    }
    DAYS.iter()
        .position(|d| d.to_ascii_lowercase().starts_with(&word))
        .map(|n| n as i64)
}

/// A date as people write it: `yesterday`, `2 weeks ago`, `last friday`.
/// What is not said comes from now.
pub(crate) fn parse_loose(repo: &Repo, text: &str) -> (i64, i32) {
    let now = repo.host.now();
    let zone = local_zone(repo, now);
    let time = loose(text, now, zone);
    (time, local_zone(repo, time))
}

/// The same, but `None` for a text that says nothing about time.
pub(crate) fn parse_careful(host: &crate::host::Host, text: &str) -> Option<i64> {
    let now = host.now();
    let zone = zone_of(host.var("TZ"), now);
    let says = |w: &str| {
        let unit = w.strip_suffix('s').unwrap_or(w);
        month_number(w).is_some()
            || weekday(w).is_some()
            || [
                "now",
                "never",
                "today",
                "yesterday",
                "noon",
                "midnight",
                "tea",
                "am",
                "pm",
                "second",
                "sec",
                "minute",
                "hour",
                "day",
                "week",
                "month",
                "year",
            ]
            .contains(&unit)
    };
    let lower = text.to_ascii_lowercase();
    let known = lower.contains(|c: char| c.is_ascii_digit())
        || lower.split(|c: char| !c.is_ascii_alphabetic()).any(says);
    known.then(|| loose(text, now, zone))
}

fn loose(text: &str, now: i64, zone: i32) -> i64 {
    if let Some(scanned) = scan(text)
        && let Some((time, _)) = scanned.complete(|_| zone)
    {
        return time;
    }
    let shift = zone as i64 * 60;
    let mut c = Civil::from_epoch(now + shift);
    let mut set_clock = false;
    let mut number: Option<i64> = None;
    let mut back = 0i64;
    let number_word = |w: &str| {
        [
            "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        ]
        .iter()
        .position(|n| *n == w)
        .map(|n| n as i64)
    };
    let text = text.to_ascii_lowercase();
    let mut words: Vec<String> = Vec::new();
    // `2.weeks.ago` and `10am` are several words; dates and clocks are one.
    for word in text.split([' ', ',', '\t', '_']).filter(|w| !w.is_empty()) {
        if parse_day(word).is_some() || parse_clock(word).is_some() {
            words.push(word.into());
            continue;
        }
        let mut current = String::new();
        for ch in word.chars() {
            let cut = matches!(ch, '.' | '-' | '/')
                || current.chars().last().is_some_and(|l| {
                    l.is_ascii_digit() != ch.is_ascii_digit() && l != ':' && ch != ':'
                });
            if cut && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            if !matches!(ch, '.' | '-' | '/') {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
    }
    let midnight = |c: &mut Civil, hour: i64| {
        (c.hour, c.minute, c.second) = (hour, 0, 0);
    };
    for word in &words {
        let w = word.as_str();
        if let Some((year, month, day)) = parse_day(w) {
            (c.year, c.month, c.day) = (year, month, day);
        } else if let Some(clock) = parse_clock(w).filter(|_| w.contains(':')) {
            (c.hour, c.minute, c.second) = clock;
            set_clock = true;
        } else if let Ok(n) = w.parse::<i64>() {
            if w.len() == 4 && (1970..2100).contains(&n) {
                c.year = n;
            } else {
                number = Some(n);
            }
            continue;
        } else if let Some(n) = number_word(w) {
            number = Some(n);
            continue;
        } else if w == "last" {
            number = Some(1);
            continue;
        } else if let Some(month) = month_number(w).filter(|_| w != "sec") {
            c.month = month;
            if let Some(day) = number.take().filter(|d| (1..=31).contains(d)) {
                c.day = day;
            }
            continue;
        } else if let Some(day) = weekday(w).filter(|_| w != "second") {
            let time = c.epoch() - back;
            let today = (time.div_euclid(86400) + 4).rem_euclid(7);
            let mut n = number.take().unwrap_or(0).max(1) - 1;
            let mut diff = today - day;
            if diff <= 0 {
                n += 1;
            }
            diff += 7 * n;
            c = Civil::from_epoch(time - diff * 86400);
            back = 0;
        } else {
            let unit = w.strip_suffix('s').unwrap_or(w);
            match unit {
                "now" => {}
                "never" => return 0,
                "today" => {}
                "yesterday" => back += 86400,
                "noon" | "midnight" | "tea" => {
                    let hour = match unit {
                        "noon" => 12,
                        "tea" => 17,
                        _ => 0,
                    };
                    if c.hour < hour && !set_clock && back == 0 {
                        back += 86400;
                    }
                    midnight(&mut c, hour);
                    set_clock = true;
                }
                "am" | "pm" => {
                    if let Some(hour) = number.take() {
                        c.minute = 0;
                        c.second = 0;
                        c.hour = hour;
                    }
                    c.hour = c.hour % 12 + if unit == "pm" { 12 } else { 0 };
                    set_clock = true;
                }
                "second" | "sec" => back += number.take().unwrap_or(1),
                "minute" | "min" => back += number.take().unwrap_or(1) * 60,
                "hour" => back += number.take().unwrap_or(1) * 3600,
                "day" => back += number.take().unwrap_or(1) * 86400,
                "week" => back += number.take().unwrap_or(1) * 7 * 86400,
                "month" => {
                    let months = c.year * 12 + c.month - 1 - number.take().unwrap_or(1);
                    c.year = months.div_euclid(12);
                    c.month = months.rem_euclid(12) + 1;
                }
                "year" => c.year -= number.take().unwrap_or(1),
                // `12th of` waits for its month.
                _ => continue,
            }
        }
        if set_clock || back > 0 {
            number = None;
        }
    }
    if let Some(day) = number.filter(|d| (1..=31).contains(d)) {
        c.day = day;
    }
    c.epoch() - shift - back
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000; // Tue 2023-11-14 22:13:20 UTC

    fn exact(text: &str) -> Option<(i64, i32)> {
        scan(text)?.complete(|_| 0)
    }

    #[test]
    fn exact_dates() {
        let want = Some((1_112_904_793, 120));
        for text in [
            "Thu Apr 7 22:13:13 2005 +0200",
            "Thu, 07 Apr 2005 22:13:13 +0200",
            "2005-04-07T22:13:13+02:00",
            "2005-04-07T22:13:13+0200",
            "2005-04-07 22:13:13 +0200",
            "2005/04/07 22:13:13 +0200",
            "1112904793 +0200",
            "@1112904793 +0200",
            "4/7/2005 22:13:13 +0200",
            "7.4.2005 22:13:13 +0200",
        ] {
            assert_eq!(exact(text), want, "{text}");
        }
        assert_eq!(exact("2005-04-07T22:13:13Z"), Some((1_112_911_993, 0)));
        assert_eq!(exact("soon"), None);
        assert_eq!(exact("2005-04-07"), None);
    }

    #[test]
    fn loose_dates() {
        let ago = |text| NOW - loose(text, NOW, 0);
        assert_eq!(ago("now"), 0);
        assert_eq!(ago("5 minutes ago"), 300);
        assert_eq!(ago("2.weeks.ago"), 14 * 86400);
        assert_eq!(ago("yesterday"), 86400);
        assert_eq!(ago("3 days ago"), 3 * 86400);
        assert_eq!(ago("1 month ago"), 31 * 86400);
        assert_eq!(ago("last monday"), 86400);
        assert_eq!(loose("2005-04-07", NOW, 0), 1_112_911_200 + 800);
        assert_eq!(loose("never", NOW, 0), 0);
    }

    #[test]
    fn styles() {
        let show = |text: &str| super::show(&Format::parse(text).unwrap(), NOW, -330, NOW + 100, 0);
        assert_eq!(show("default"), "Tue Nov 14 16:43:20 2023 -0530");
        assert_eq!(show("iso"), "2023-11-14 16:43:20 -0530");
        assert_eq!(show("iso-strict"), "2023-11-14T16:43:20-05:30");
        assert_eq!(show("rfc"), "Tue, 14 Nov 2023 16:43:20 -0530");
        assert_eq!(show("short"), "2023-11-14");
        assert_eq!(show("raw"), "1700000000 -0530");
        assert_eq!(show("relative"), "2 minutes ago");
        assert_eq!(show("format:%Y/%m/%d %H%%"), "2023/11/14 16%");
        assert!(Format::parse("nope").is_err());
        for days in (-200_000..200_000).step_by(37) {
            let c = Civil::from_epoch(days * 86400 + 5);
            assert_eq!(c.epoch(), days * 86400 + 5);
        }
    }
}
