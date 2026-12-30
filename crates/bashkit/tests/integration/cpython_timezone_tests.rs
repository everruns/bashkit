// Time zones in the CPython guest (#3304): `TZ`, `time.tzset()` and `zoneinfo`.
//
// The guest has no zones of its own; the host answers from the code behind
// `date`. Expected values are from CPython 3.13 on Linux.

#![cfg(all(feature = "cpython", feature = "tzdata"))]

use bashkit::Bash;

const EPOCH: i64 = 1_719_792_000; // 2024-07-01T00:00:00Z

async fn python(tz: Option<&str>, code: &str) -> String {
    let mut builder = Bash::builder().fixed_epoch(EPOCH).cpython();
    if let Some(tz) = tz {
        builder = builder.env("TZ", tz);
    }
    let mut bash = builder.build();
    let result = bash
        .exec(&format!("python3 - <<'EOF'\n{code}\nEOF"))
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0, "{tz:?}\n{}", result.stderr);
    result.stdout.to_string()
}

#[tokio::test]
async fn tz_sets_the_local_zone_of_time_and_datetime() {
    let code = "
import time
from datetime import datetime, timezone
print(time.tzname, time.timezone, time.altzone, time.daylight)
print(time.strftime('%F %T %Z %z'), time.localtime(0).tm_hour)
print(datetime.now(), datetime.now().astimezone().isoformat())
print(datetime.fromtimestamp(1704067200, timezone.utc).astimezone().tzname())
print(datetime(2024, 1, 1).timestamp(), int(time.mktime((2024, 1, 1, 0, 0, 0, 0, 0, -1))))
print(time.strftime('%Z', (2024, 7, 1, 0, 0, 0, 0, 183, 1)))";
    assert_eq!(
        python(Some("America/New_York"), code).await,
        "('EST', 'EDT') 18000 14400 1\n\
         2024-06-30 20:00:00 EDT -0400 19\n\
         2024-06-30 20:00:00 2024-06-30T20:00:00-04:00\n\
         EST\n\
         1704085200.0 1704085200\n\
         EDT\n"
    );
    let utc = "('UTC', 'UTC') 0 0 0\n\
         2024-07-01 00:00:00 UTC +0000 0\n\
         2024-07-01 00:00:00 2024-07-01T00:00:00+00:00\n\
         UTC\n\
         1704067200.0 1704067200\n\
         UTC\n";
    // As for `date`: not a name that the sandbox has is UTC.
    for tz in [
        None,
        Some(""),
        Some("UTC"),
        Some("Nope/Zone"),
        Some("america/new_york"),
        Some(":America/New_York"),
        Some("../../etc/localtime"),
        Some("/usr/share/zoneinfo/America/New_York"),
    ] {
        assert_eq!(python(tz, code).await, utc, "{tz:?}");
    }
    let long = "A/".repeat(100_000);
    assert_eq!(python(Some(&long), code).await, utc);
}

/// `TZ` can be a rule instead of a name.
#[tokio::test]
async fn a_posix_rule_sets_the_zone() {
    let code = "
import time
print(time.tzname, time.timezone, time.altzone)
print(*(time.strftime('%H:%M %Z', time.localtime(t)) for t in (1705315200, 1721040000)))";
    assert_eq!(
        python(Some("CET-1CEST"), code).await,
        "('CET', 'CEST') -3600 -7200\n11:40 CET 12:40 CEST\n"
    );
}

/// Daylight saving time that starts and ends, offsets of half an hour, one
/// below zero (Dublin), a skipped day (Apia), and times far away.
#[tokio::test]
async fn changes_of_the_offset_are_those_of_the_real_python() {
    let code = "
import os, time
from datetime import datetime
def zone(name):
    os.environ['TZ'] = name
    time.tzset()
    print(name, time.tzname, time.timezone, time.altzone)
def at(*seconds):
    print(*(datetime.fromtimestamp(s).astimezone().strftime('%y%m%dT%H%M%z') for s in seconds))
def wall(*t):
    print(*(int(time.mktime(t + (0, 0, 0, dst))) for dst in (-1, 0, 1)), int(datetime(*t).timestamp()), int(datetime(*t, fold=1).timestamp()))
zone('America/New_York')
at(1710053999, 1710054000, 1730613599, 1730613600, -3155760000 // 2, 4102444800)
wall(2024, 3, 10, 2, 30)
wall(2024, 11, 3, 1, 30)
wall(2024, 7, 1, 0, 0)
wall(2024, 1, 1, 0, 0)
zone('Europe/Dublin')
wall(2024, 3, 31, 1, 30)
wall(2024, 7, 1, 0, 0)
zone('Australia/Lord_Howe')
at(1712415599, 1712415600)
zone('Pacific/Apia')
at(1325239199, 1325239200)
zone('Asia/Kathmandu')
at(0, 1719792000)
del os.environ['TZ']
time.tzset()
print(time.tzname, time.localtime(0).tm_gmtoff)";
    assert_eq!(
        python(None, code).await,
        "America/New_York ('EST', 'EDT') 18000 14400\n\
         240310T0159-0500 240310T0300-0400 241103T0159-0400 241103T0100-0500 200101T0700-0500 991231T1900-0500\n\
         1710055800 1710055800 1710052200 1710055800 1710052200\n\
         1730611800 1730615400 1730611800 1730611800 1730615400\n\
         1719806400 1719810000 1719806400 1719806400 1719806400\n\
         1704085200 1704085200 1704081600 1704085200 1704085200\n\
         Europe/Dublin ('GMT', 'IST') 0 -3600\n\
         1711848600 1711848600 1711845000 1711848600 1711845000\n\
         1719788400 1719792000 1719788400 1719788400 1719788400\n\
         Australia/Lord_Howe ('+1030', '+11') -37800 -39600\n\
         240407T0159+1100 240407T0130+1030\n\
         Pacific/Apia ('+13', '+13') -46800 -46800\n\
         111229T2359-1000 111231T0000+1400\n\
         Asia/Kathmandu ('+0545', '+0545') -20700 -20700\n\
         700101T0530+0530 240701T0545+0545\n\
         ('UTC', 'UTC') 0\n"
    );
}

#[tokio::test]
async fn python_and_date_agree_in_every_zone() {
    let mut bash = Bash::builder()
        .fixed_epoch(EPOCH)
        .limits(bashkit::ExecutionLimits::new().timeout(std::time::Duration::from_secs(120)))
        .cpython()
        .build();
    let script = r#"
python3 - > py <<'EOF'
import os, time, zoneinfo
from datetime import datetime
names = sorted(zoneinfo.available_timezones())
assert len(names) > 500 and "Europe/Kyiv" in names, len(names)
for name in names[::7]:
    os.environ["TZ"] = name
    time.tzset()
    for at in (0, 1000000000, 1719792000):
        local = time.localtime(at)
        text = time.strftime("%F %T %z %Z", local)
        # Not %z, which has the seconds of an old offset in datetime only.
        same = datetime.fromtimestamp(at, zoneinfo.ZoneInfo(name)).strftime("%F %T %Z")
        assert time.strftime("%F %T %Z", local) == same, name
        print(name, at, text)
EOF
while read -r name at text; do
  [ "$(TZ=$name date -d "@$at" '+%F %T %z %Z')" = "$text" ] || echo "$name $at: $text"
done < py
wc -l < py
"#;
    let result = bash.exec(script).await.unwrap();
    assert_eq!(result.stderr, "");
    let lines = result.stdout.trim().parse::<usize>();
    assert!(lines.is_ok_and(|n| n > 200), "{}", result.stdout);
}

#[tokio::test]
async fn zoneinfo_finds_zones_and_refuses_what_is_none() {
    let code = "
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError, available_timezones
ny = ZoneInfo('America/New_York')
print(datetime(2024, 3, 9, 12, tzinfo=ny) + timedelta(days=1), ny, datetime(2060, 7, 1, tzinfo=ny).tzname())
for name in ('Nope', 'america/new_york', 'America', 'ü', '\\ud800', 'x' * 100000, '../etc/passwd', '/etc/passwd'):
    try:
        print('found', ZoneInfo(name))
    except (ZoneInfoNotFoundError, ValueError) as e:
        print(type(e).__name__, end=' ')
print('' in available_timezones(), 'UTC' in available_timezones())";
    assert_eq!(
        python(None, code).await,
        "2024-03-10 12:00:00-04:00 America/New_York EDT\n\
         ZoneInfoNotFoundError ZoneInfoNotFoundError ZoneInfoNotFoundError ZoneInfoNotFoundError \
         ZoneInfoNotFoundError ZoneInfoNotFoundError ValueError ValueError False True\n"
    );
}

/// One call's zone is not there in the next, and nothing about zones is a file.
#[tokio::test]
async fn a_zone_lasts_for_one_call() {
    let mut bash = Bash::builder().cpython().build();
    let result = bash
        .exec(
            "TZ=Asia/Tokyo python3 -c 'import time; print(time.tzname)'\n\
             python3 -c 'import time, os; print(time.tzname, os.path.exists(\"/usr/share/zoneinfo\"))'",
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "('JST', 'JST')\n('UTC', 'UTC') False\n");
}
