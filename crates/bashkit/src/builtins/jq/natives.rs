//! jq's string formatting, math and UTC date natives.
//!
//! Adapted from jaq-std 3.0 (MIT, Michael Färber), see NOTICE. jaq-std stays
//! the source of the generic natives (`base_funs`) and of the jq definitions.
//!
//! Important decision: jaq-std's own copies of these sit behind features that
//! are all or nothing, and its `time` feature turns on jiff's defaults. On wasm
//! those bundle the IANA time zone database, about a quarter of a megabyte that
//! nothing reads, and natively they read the host's (TM-INF-018). So bashkit
//! builds jaq-std without the features and brings the natives itself.
//! `deny.toml` refuses the jiff features, so an update cannot bring them back.

use base64::Engine as _;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use jaq_core::native::{Filter, Fun, bome, run, unary, v};
use jaq_core::{DataT, Error, RunPtr, ValR};
use jaq_std::ValT;
use jiff::fmt::strtime;
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};

type Result<T, V> = std::result::Result<T, Error<V>>;

pub(super) fn funs<D: DataT>() -> impl Iterator<Item = Fun<D>>
where
    for<'a> D::V<'a>: ValT,
{
    [format(), math(), time()]
        .into_iter()
        .flat_map(|natives| natives.into_vec().into_iter().map(run))
}

fn text<V: ValT>(value: &V) -> Result<&str, V> {
    std::str::from_utf8(value.try_as_utf8_bytes()?).map_err(Error::str)
}

fn float<V: ValT>(value: &V) -> Result<f64, V> {
    value
        .as_f64()
        .ok_or_else(|| Error::typ(value.clone(), "number"))
}

fn int<V: ValT>(value: &V) -> Result<i32, V> {
    let int = value.as_isize();
    int.ok_or_else(|| Error::typ(value.clone(), "integer"))?
        .try_into()
        .map_err(Error::str)
}

const HTML_CHARS: [&str; 5] = ["<", ">", "&", "\'", "\""];
const HTML_ENTITIES: [&str; 5] = ["&lt;", "&gt;", "&amp;", "&apos;", "&quot;"];

fn replace<V: ValT>(value: &V, from: &[&str], to: &[&str]) -> ValR<V> {
    let bytes = value.try_as_utf8_bytes()?;
    let patterns = aho_corasick::AhoCorasick::new(from).map_err(Error::str)?;
    Ok(V::from_utf8_bytes(patterns.replace_all_bytes(bytes, to)))
}

/// jq accepts base64 with non-zero trailing bits ("YW" is "a").
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn format<D: DataT>() -> Box<[Filter<RunPtr<D>>]>
where
    for<'a> D::V<'a>: ValT,
{
    Box::new([
        ("escape_html", v(0), |cv| {
            bome(replace(&cv.1, &HTML_CHARS, &HTML_ENTITIES))
        }),
        ("unescape_html", v(0), |cv| {
            bome(replace(&cv.1, &HTML_ENTITIES, &HTML_CHARS))
        }),
        ("encode_uri", v(0), |cv| {
            bome(
                cv.1.try_as_utf8_bytes().map(|bytes| {
                    D::V::from_utf8_bytes(urlencoding::encode_binary(bytes).into_owned())
                }),
            )
        }),
        ("decode_uri", v(0), |cv| {
            bome(
                cv.1.try_as_utf8_bytes().map(|bytes| {
                    D::V::from_utf8_bytes(urlencoding::decode_binary(bytes).into_owned())
                }),
            )
        }),
        ("encode_base64", v(0), |cv| {
            bome(
                cv.1.try_as_utf8_bytes()
                    .map(|bytes| D::V::from_utf8_bytes(STANDARD.encode(bytes))),
            )
        }),
        ("decode_base64", v(0), |cv| {
            bome(cv.1.try_as_utf8_bytes().and_then(|bytes| {
                LENIENT
                    .decode(bytes)
                    .map(D::V::from_utf8_bytes)
                    .map_err(Error::str)
            }))
        }),
    ])
}

/// A native from a libm function. The arguments name how to read each operand
/// (`float` or `int`): one operand is the input, more are jq arguments.
macro_rules! math {
    ($name:literal, $f:ident(float)) => {
        math!($name, $f(float), D::V::from)
    };
    ($name:literal, $f:ident(float), $out:expr) => {
        ($name, v(0), |cv| bome(float(&cv.1).map(libm::$f).map($out)))
    };
    ($name:literal, $f:ident($x:ident, $y:ident)) => {
        ($name, v(2), |mut cv| {
            let (y, x) = (cv.0.pop_var(), cv.0.pop_var());
            bome($x(&x).and_then(|x| Ok(D::V::from(libm::$f(x, $y(&y)?)))))
        })
    };
    ($name:literal, $f:ident($x:ident, $y:ident, $z:ident)) => {
        ($name, v(3), |mut cv| {
            let (z, y, x) = (cv.0.pop_var(), cv.0.pop_var(), cv.0.pop_var());
            bome($x(&x).and_then(|x| Ok(D::V::from(libm::$f(x, $y(&y)?, $z(&z)?)))))
        })
    };
}

/// jaq-std's definitions bring `logb`, `pow10`, `significand`, `drem`,
/// `nexttoward`, `scalb` and `gamma`.
fn math<D: DataT>() -> Box<[Filter<RunPtr<D>>]>
where
    for<'a> D::V<'a>: ValT,
{
    Box::new([
        math!("acos", acos(float)),
        math!("acosh", acosh(float)),
        math!("asin", asin(float)),
        math!("asinh", asinh(float)),
        math!("atan", atan(float)),
        math!("atanh", atanh(float)),
        math!("cbrt", cbrt(float)),
        math!("cos", cos(float)),
        math!("cosh", cosh(float)),
        math!("erf", erf(float)),
        math!("erfc", erfc(float)),
        math!("exp", exp(float)),
        math!("exp10", exp10(float)),
        math!("exp2", exp2(float)),
        math!("expm1", expm1(float)),
        math!("fabs", fabs(float)),
        math!("frexp", frexp(float), |(x, exp)| {
            [D::V::from(x), D::V::from(exp as isize)]
                .into_iter()
                .collect()
        }),
        math!("ilogb", ilogb(float), |exp| D::V::from(exp as isize)),
        math!("j0", j0(float)),
        math!("j1", j1(float)),
        math!("lgamma", lgamma(float)),
        math!("log", log(float)),
        math!("log10", log10(float)),
        math!("log1p", log1p(float)),
        math!("log2", log2(float)),
        math!("modf", modf(float), |(fract, whole)| {
            [D::V::from(fract), D::V::from(whole)].into_iter().collect()
        }),
        math!("nearbyint", round(float)),
        math!("rint", rint(float)),
        math!("sin", sin(float)),
        math!("sinh", sinh(float)),
        math!("sqrt", sqrt(float)),
        math!("tan", tan(float)),
        math!("tanh", tanh(float)),
        math!("tgamma", tgamma(float)),
        math!("trunc", trunc(float)),
        math!("y0", y0(float)),
        math!("y1", y1(float)),
        math!("atan2", atan2(float, float)),
        math!("copysign", copysign(float, float)),
        math!("fdim", fdim(float, float)),
        math!("fmax", fmax(float, float)),
        math!("fmin", fmin(float, float)),
        math!("fmod", fmod(float, float)),
        math!("hypot", hypot(float, float)),
        math!("jn", jn(int, float)),
        math!("ldexp", ldexp(float, int)),
        math!("nextafter", nextafter(float, float)),
        math!("pow", pow(float, float)),
        math!("remainder", remainder(float, float)),
        math!("scalbln", scalbn(float, int)),
        math!("yn", yn(int, float)),
        math!("fma", fma(float, float, float)),
    ])
}

/// `super::time` has the natives that need the sandbox's clock or `TZ`.
fn time<D: DataT>() -> Box<[Filter<RunPtr<D>>]>
where
    for<'a> D::V<'a>: ValT,
{
    Box::new([
        ("fromdateiso8601", v(0), |cv| {
            bome(text(&cv.1).and_then(|date| {
                let at: Timestamp = date.parse().map_err(Error::str)?;
                epoch(at, date.contains('.'))
            }))
        }),
        ("todateiso8601", v(0), |cv| {
            bome(match cv.1.as_isize() {
                Some(seconds) => Timestamp::from_second(seconds as i64)
                    .map_err(Error::str)
                    .map(|at| D::V::from(at.to_string())),
                None => timestamp(&cv.1).map(|at| D::V::from(at.to_string())),
            })
        }),
        ("strftime", v(1), |cv| {
            unary(cv, |time, format| {
                strftime(&time, text(&format)?, TimeZone::UTC)
            })
        }),
        ("gmtime", v(0), |cv| {
            bome(
                timestamp(&cv.1)
                    .and_then(|at| fields(at.to_zoned_datetime(TimeZone::UTC).datetime())),
            )
        }),
        ("mktime", v(0), |cv| {
            bome(civil(&cv.1).and_then(|wall| {
                let at = wall
                    .to_zoned_datetime(TimeZone::UTC)
                    .map_err(Error::str)?
                    .timestamp();
                epoch(at, at.subsec_nanosecond() > 0)
            }))
        }),
    ])
}

/// The instant of a number of seconds since the epoch.
pub(super) fn timestamp<V: ValT>(value: &V) -> Result<Timestamp, V> {
    let micros = match value.as_isize() {
        Some(seconds) => (seconds as i64).saturating_mul(1_000_000),
        None => (float(value)? * 1e6) as i64,
    };
    Timestamp::from_microsecond(micros).map_err(Error::str)
}

/// The number of seconds since the epoch, with a fraction if asked for.
pub(super) fn epoch<V: ValT>(at: Timestamp, fraction: bool) -> ValR<V> {
    if fraction {
        return Ok(V::from(at.as_microsecond() as f64 / 1e6));
    }
    // `isize` has 32 bits on wasm.
    match isize::try_from(at.as_second()) {
        Ok(seconds) => Ok(V::from(seconds)),
        Err(_) => V::from_num(&at.as_second().to_string()),
    }
}

/// Formats seconds since the epoch, or a "broken down time" of `zone`.
pub(super) fn strftime<V: ValT>(time: &V, format: &str, zone: TimeZone) -> ValR<V> {
    let zoned = match time.clone().into_seq::<Vec<V>>() {
        Ok(_) => civil(time)?.to_zoned_datetime(zone).map_err(Error::str)?,
        Err(_) => timestamp(time)?.to_zoned_datetime(zone),
    };
    strtime::format(format, &zoned)
        .map(V::from)
        .map_err(Error::str)
}

/// Reads jq's "broken down time": year, month from 0, day, hour, minute, seconds.
fn civil<V: ValT>(time: &V) -> Result<DateTime, V> {
    let small = |v: &V| -> Option<i8> { v.as_isize()?.try_into().ok() };
    let read = |fields: &[V]| {
        let [year, month, day, hour, minute, seconds] = fields.get(..6)? else {
            return None;
        };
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
    };
    let array = time.clone().into_seq::<Vec<V>>();
    read(&array.map_err(|other| Error::typ(other, "array"))?)
        .ok_or_else(|| Error::str(format_args!("cannot convert {time} to time")))?
        .map_err(Error::str)
}

/// jq's "broken down time" with the day of the week and of the year.
fn fields<V: ValT>(wall: DateTime) -> ValR<V> {
    let seconds = match wall.subsec_nanosecond() {
        0 => V::from(wall.second() as isize),
        nanos => V::from(f64::from(wall.second()) + f64::from(nanos) / 1e9),
    };
    let int = |field: i16| V::from(field as isize);
    Ok([
        int(wall.year()),
        int(i16::from(wall.month()) - 1),
        int(i16::from(wall.day())),
        int(i16::from(wall.hour())),
        int(i16::from(wall.minute())),
        seconds,
        int(i16::from(wall.weekday().to_sunday_zero_offset())),
        int(wall.day_of_year() - 1),
    ]
    .into_iter()
    .collect())
}
