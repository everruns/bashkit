//! `date` timezone compatibility and information-disclosure tests.

use bashkit::Bash;

const WINTER_EPOCH: i64 = 1_705_315_200; // 2024-01-15 10:40:00 UTC

async fn fixed_date(tz: Option<&str>, script: &str) -> bashkit::ExecResult {
    let mut builder = Bash::builder().fixed_epoch(WINTER_EPOCH);
    if let Some(tz) = tz {
        builder = builder.env("TZ", tz);
    }
    builder.build().exec(script).await.unwrap()
}

#[tokio::test]
async fn unset_timezone_is_utc() {
    let result = fixed_date(None, "date '+%Y-%m-%d %H:%M:%S %Z %z'").await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.trim(), "2024-01-15 10:40:00 UTC +0000");
}

#[tokio::test]
async fn iana_timezone_controls_display_and_naive_parsing() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date '+%Y-%m-%d %H:%M:%S %Z %z'; date -d '2024-01-15 10:40:00' +%s",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, "2024-01-15 04:40:00 CST -0600\n1705336800\n");
}

#[tokio::test]
async fn utc_flag_only_overrides_display_timezone() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date -u -d '2024-01-15 10:40:00' '+%s %H:%M %Z %z'",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.trim(), "1705336800 16:40 UTC +0000");
}

#[tokio::test]
async fn explicit_input_offset_remains_authoritative() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date -d '2024-01-15T12:00:00+02:00' '+%H:%M %Z %z %s'",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.trim(), "04:00 CST -0600 1705312800");
}

#[tokio::test]
async fn invalid_timezone_fails_closed_without_echoing_host_state() {
    for tz in [
        "../../etc/localtime",
        ":/etc/localtime",
        "Not/A_Real_Zone",
        ":CET-1",
        "CET-1x",
        "CET-1CEST,M13.1.0,M3.1.0",
        // chrono cannot hold an offset of a day.
        "XYZ-24",
        "XYZ-23CEST",
        "XYZ-20DDD-24,M3.2.0,M11.1.0",
    ] {
        let result = fixed_date(Some(tz), "date '+%Y-%m-%d %H:%M:%S %Z %z'").await;
        assert_eq!(result.exit_code, 0, "TZ={tz}: {}", result.stderr);
        assert_eq!(
            result.stdout.trim(),
            "2024-01-15 10:40:00 UTC +0000",
            "TZ={tz}"
        );
        assert!(!result.stdout.contains(tz), "TZ value leaked to stdout");
        assert!(!result.stderr.contains(tz), "TZ value leaked to stderr");
    }
}

#[tokio::test]
async fn empty_and_iana_fixed_offset_zones_are_deterministic() {
    let empty = fixed_date(Some(""), "date '+%F %T %Z %z'").await;
    assert_eq!(empty.stdout.trim(), "2024-01-15 10:40:00 UTC +0000");

    let fixed = fixed_date(Some("Etc/GMT+6"), "date '+%F %T %Z %z'").await;
    assert_eq!(fixed.stdout.trim(), "2024-01-15 04:40:00 -06 -0600");
}

#[tokio::test]
async fn dst_transition_uses_zone_rules_and_rejects_gap() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date -d @1710057599 '+%H:%M:%S %Z %z'; date -d @1710057600 '+%H:%M:%S %Z %z'",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, "01:59:59 CST -0600\n03:00:00 CDT -0500\n");

    let gap = fixed_date(Some("America/Chicago"), "date -d '2024-03-10 02:30:00' +%s").await;
    assert_eq!(gap.exit_code, 1);
    assert!(gap.stdout.is_empty());
    assert_eq!(gap.stderr, "date: invalid date '2024-03-10 02:30:00'\n");
}

#[tokio::test]
async fn repeated_dst_wall_time_chooses_earlier_instant() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date -d '2024-11-03 01:30:00' '+%s %Z %z'",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.trim(), "1730615400 CDT -0500");
}

#[tokio::test]
async fn z_suffix_remains_authoritative() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date -d '2024-01-15T12:00:00Z' '+%s %H:%M %Z %z'",
    )
    .await;
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout.trim(), "1705320000 06:00 CST -0600");
}

#[tokio::test]
async fn command_scoped_timezone_assignment_is_honored() {
    let mut bash = Bash::builder().fixed_epoch(WINTER_EPOCH).build();
    let result = bash
        .exec("TZ=America/Chicago date '+%H:%M %Z %z'; date '+%H:%M %Z %z'")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, "04:40 CST -0600\n10:40 UTC +0000\n");
}

#[tokio::test]
async fn useful_gnu_strftime_specifiers_are_supported() {
    let result = fixed_date(
        Some("America/Chicago"),
        "date '+%C %D %F %G %g %h %I %j %k %l %p %P %r %R %T %u %V %w %x %X %z %:z %::z %:::z %N'",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(
        result.stdout.trim(),
        "20 01/15/24 2024-01-15 2024 24 Jan 04 015  4  4 AM am 04:40:00 AM 04:40 04:40:00 1 03 1 01/15/24 04:40:00 -0600 -06:00 -06:00:00 -06 000000000"
    );
}

#[tokio::test]
async fn gnu_nanosecond_precision_uses_validated_formatter() {
    let result = fixed_date(Some("UTC"), "date '+%3N %6N %9N'").await;
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(result.stdout.trim(), "000 000000 000000000");
}

#[tokio::test]
async fn shared_iso_date_parsing_preserves_instants_across_builtins() {
    for (input, expected) in [
        ("2024-01-15 10:40", "2024-01-15 16:40:00.000000000"),
        ("2024-01-15 10:40 UTC", "2024-01-15 10:40:00.000000000"),
        ("2024-01-15 10:40 gmt", "2024-01-15 10:40:00.000000000"),
        ("2024-01-15T10:40Z", "2024-01-15 10:40:00.000000000"),
        (
            "2024-01-15 10:40:00.5 +0200",
            "2024-01-15 08:40:00.500000000",
        ),
        ("2024-01-15 10:40 -05", "2024-01-15 15:40:00.000000000"),
    ] {
        let script = format!(
            "date -u -d '{input}' '+%F %T.%N'; \
             touch -d '{input}' /tmp/stamp && date -u -r /tmp/stamp '+%F %T.%N'; \
             find /tmp/stamp -newermt '{input}'; \
             find /tmp/stamp -newermt '{input} + 1 second'; \
             find /tmp/stamp -newermt '{input} - 1 second'"
        );
        let result = fixed_date(Some("America/Chicago"), &script).await;
        assert_eq!(result.exit_code, 0, "{input}: {}", result.stderr);
        assert!(result.stderr.is_empty(), "{input}: {}", result.stderr);
        assert_eq!(
            result.stdout,
            format!("{expected}\n{expected}\n/tmp/stamp\n"),
            "{input}"
        );
    }
}

#[tokio::test]
async fn shared_iso_date_parsing_rejects_invalid_inputs_before_file_effects() {
    for input in [
        "2024-03-10 02:30", // DST gap in the sandbox timezone.
        "2024-02-30 10:40",
        "2024-07-15 24:00",
        "2024-07-15 10:40 +2500",
        "2024-07-15 10:40 +0260",
        "2024-07-15 10:40 UTC trailing",
        "2024-07-15 10:40 /etc/localtime",
    ] {
        let mut bash = Bash::builder().env("TZ", "America/Chicago").build();
        for script in [
            format!("date -d '{input}' +%s"),
            format!("touch -d '{input}' /tmp/rejected"),
            format!("find /tmp -newermt '{input}'"),
        ] {
            let result = bash.exec(&script).await.unwrap();
            assert_eq!(result.exit_code, 1, "{script}: {}", result.stderr);
            assert!(result.stdout.is_empty(), "{script}: {}", result.stdout);
            assert!(!result.stderr.is_empty(), "{script}");
        }
        let result = bash.exec("test -e /tmp/rejected").await.unwrap();
        assert_eq!(result.exit_code, 1, "invalid touch created a file: {input}");
    }
}

#[tokio::test]
async fn shared_weekday_parsing_uses_sandbox_calendar_and_clock() {
    // Monday in UTC and Sydney, still Sunday in Chicago.
    const EPOCH: i64 = 1_705_277_400; // 2024-01-15 00:10 UTC
    for (tz, input, expected) in [
        ("UTC", "monday", "2024-01-15 00:00:00 +0000"),
        ("UTC", "this Mon", "2024-01-15 00:00:00 +0000"),
        ("UTC", "next monday", "2024-01-22 00:00:00 +0000"),
        ("UTC", "last monday", "2024-01-08 00:00:00 +0000"),
        ("America/Chicago", "sunday", "2024-01-14 00:00:00 -0600"),
        ("America/Chicago", "next sun", "2024-01-21 00:00:00 -0600"),
        ("America/Chicago", "last  SUN", "2024-01-07 00:00:00 -0600"),
        ("Australia/Sydney", "MONDAY", "2024-01-15 00:00:00 +1100"),
    ] {
        let mut bash = Bash::builder().fixed_epoch(EPOCH).env("TZ", tz).build();
        let result = bash.exec(&format!(
            "date -d '{input}' '+%F %T %z'; touch -d '{input}' /tmp/stamp; date -r /tmp/stamp '+%F %T %z'; find /tmp/stamp -newermt '{input} - 1 second'; find /tmp/stamp -newermt '{input}'"
        )).await.unwrap();
        assert_eq!(result.exit_code, 0, "TZ={tz} {input}: {}", result.stderr);
        assert_eq!(
            result.stdout,
            format!("{expected}\n{expected}\n/tmp/stamp\n")
        );
        assert!(result.stderr.is_empty());
    }
    let mut bash = Bash::builder()
        .fixed_epoch(EPOCH)
        .env("TZ", "America/Chicago")
        .build();
    let result = bash
        .exec("date -d today +%s; touch -d today /tmp/stamp; date -r /tmp/stamp +%s")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, format!("{EPOCH}\n{EPOCH}\n"));
}

#[tokio::test]
async fn shared_weekday_parsing_rejects_unknown_words_before_file_effects() {
    for input in [
        "next blursday",
        "last blah",
        "next mins",
        "this nonsense",
        "next monday trailing",
        "next /etc/localtime",
    ] {
        let mut bash = Bash::builder().fixed_epoch(WINTER_EPOCH).build();
        for script in [
            format!("date -d '{input}' +%s"),
            format!("touch -d '{input}' /tmp/rejected"),
            format!("find /tmp -newermt '{input}'"),
        ] {
            let result = bash.exec(&script).await.unwrap();
            assert_eq!(result.exit_code, 1, "{script}: {}", result.stderr);
            assert!(result.stdout.is_empty(), "{script}: {}", result.stdout);
            assert!(!result.stderr.is_empty());
        }
        assert_eq!(
            bash.exec("test -e /tmp/rejected").await.unwrap().exit_code,
            1
        );
    }
}

#[tokio::test]
async fn weekday_midnight_observes_dst_rules() {
    let mut bash = Bash::builder()
        .fixed_epoch(1_710_093_600)
        .env("TZ", "America/Chicago")
        .build(); // 2024-03-10 18:00 UTC
    let result = bash
        .exec("date -d sunday '+%F %T %z'; date -d 'next sunday' '+%F %T %z'")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0);
    assert_eq!(
        result.stdout,
        "2024-03-10 00:00:00 -0600\n2024-03-17 00:00:00 -0500\n"
    );
    // Sao Paulo skipped midnight on this date: reject instead of inventing an instant.
    let mut bash = Bash::builder()
        .fixed_epoch(1_541_332_800)
        .env("TZ", "America/Sao_Paulo")
        .build(); // 2018-11-04 12:00 UTC
    let result = bash.exec("date -d sunday +%s").await.unwrap();
    assert_eq!(result.exit_code, 1);
    assert!(result.stdout.is_empty());
}

/// A compiled zone file (RFC 8536) with one offset, seven hours east of UTC.
fn host_zone_file() -> Vec<u8> {
    let mut block = b"TZif2".to_vec();
    block.extend([0; 15]);
    for count in [0u32, 0, 0, 0, 1, 5] {
        block.extend(count.to_be_bytes());
    }
    block.extend((7 * 3600i32).to_be_bytes());
    block.extend(b"\0\0HOST\0");
    [&block[..], &block, b"\nHOST-7\n"].concat()
}

/// THREAT[TM-INF-018]: named zones come from the data in the binary, whatever
/// zoneinfo the host has. In a child process, because `TZDIR` belongs to the
/// whole process.
#[test]
fn host_zoneinfo_is_never_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Europe")).unwrap();
    for name in ["Europe/Berlin", "Europe/Host_Only"] {
        std::fs::write(dir.path().join(name), host_zone_file()).unwrap();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg("date_timezone_tests::host_zoneinfo_is_never_read_child")
        .env("TZDIR", dir.path())
        .env("TZ", "Europe/Host_Only")
        .env("BASHKIT_DATE_TZDIR_CHILD", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn host_zoneinfo_is_never_read_child() {
    if std::env::var_os("BASHKIT_DATE_TZDIR_CHILD").is_none() {
        return;
    }
    for (tz, expected) in [
        (None, "10:40 UTC +0000\n"),
        (Some("Europe/Berlin"), "11:40 CET +0100\n"),
        (Some("Europe/Host_Only"), "10:40 UTC +0000\n"),
    ] {
        let result = fixed_date(tz, "date '+%H:%M %Z %z'").await;
        assert_eq!(result.stdout, expected, "TZ={tz:?}");
    }
}

#[tokio::test]
async fn zone_names_are_case_sensitive_and_must_exist() {
    for tz in [
        "europe/berlin",
        "EUROPE/BERLIN",
        "etc/gmt-5",
        "Etc/Unknown",
        "posixrules",
    ] {
        let result = fixed_date(Some(tz), "date '+%H:%M %Z %z'").await;
        assert_eq!(result.stdout, "10:40 UTC +0000\n", "TZ={tz}");
    }
}

/// The zone used last is remembered, which must not show.
#[tokio::test]
async fn zones_can_alternate_in_one_script() {
    let result = fixed_date(
        None,
        "for z in Europe/Berlin Asia/Tokyo Europe/Berlin europe/berlin Asia/Tokyo; do
             TZ=$z date '+%H:%M %Z'
         done",
    )
    .await;
    assert_eq!(
        result.stdout,
        "11:40 CET\n19:40 JST\n11:40 CET\n10:40 UTC\n19:40 JST\n"
    );
}

#[tokio::test]
async fn zones_cover_history_the_far_future_and_the_clock_extremes() {
    for (epoch, expected) in [
        // Local mean time has seconds in its offset.
        (-5_364_662_400i64, "1799-12-31 19:03:58 LMT -0456\n"),
        (-880_218_000, "1942-02-09 03:00:00 EWT -0400\n"),
        (3_550_000_000, "2082-06-29 19:06:40 EDT -0400\n"),
        (4_118_000_000, "2100-06-29 20:53:20 EDT -0400\n"),
        // Years that chrono can print and jiff cannot reach.
        (300_000_000_000, "+11476-08-15 00:20:00 EST -0500\n"),
        (-400_000_000_000, "-10706-07-03 03:57:18 LMT -0456\n"),
    ] {
        let script = format!("date -d @{epoch} '+%Y-%m-%d %H:%M:%S %Z %z'");
        let result = fixed_date(Some("America/New_York"), &script).await;
        assert_eq!(result.stdout, expected, "{epoch}");
    }
}

/// `date` followed `TZ`, but `ls -l`, `touch -t` and `uptime` used UTC (#3304).
#[tokio::test]
async fn every_command_that_shows_or_reads_local_time_follows_tz() {
    let script = "
touch -d @1705315200 a && ls -l a | cut -d' ' -f2-
ls -l | grep -o '20[0-9-]* [0-9:]*'
stat a | grep Modify; stat -c %y a
touch -t 202401151040 b && stat -c %Y b
touch -t 01151040.30 b && stat -c %Y b
touch -d '2024-07-01 12:00' b && stat -c %Y b
uptime | cut -d' ' -f2
uptime -s
printf '%(%H:%M)T\\n' 1705315200
echo | awk '{ print strftime(\"%H:%M\", 1705315200) }'
find a -printf '%TH:%TM\\n'";
    let utc = "       0 2024-01-15 10:40 a\n2024-01-15 10:40\n\
         Modify: 2024-01-15 10:40:00.000000000 +0000\n2024-01-15 10:40:00.000000000 +0000\n\
         1705315200\n1705315230\n1719835200\n10:40:00\n2024-01-15 10:40:00\n10:40\n10:40\n10:40\n";
    let chicago = "       0 2024-01-15 04:40 a\n2024-01-15 04:40\n\
         Modify: 2024-01-15 04:40:00.000000000 -0600\n2024-01-15 04:40:00.000000000 -0600\n\
         1705336800\n1705336830\n1719853200\n04:40:00\n2024-01-15 04:40:00\n04:40\n04:40\n04:40\n";
    let script = format!("mkdir -p /tmp/z; cd /tmp/z{script}");
    for (tz, expected) in [
        (None, utc),
        (Some("America/Chicago"), chicago),
        (Some("CST6CDT5,M3.2.0,M11.1.0"), chicago),
        (Some("CCC6DDD"), chicago),
        (Some(":America/Chicago"), utc),
    ] {
        let result = fixed_date(tz, &script).await;
        assert_eq!(result.stdout, expected, "{tz:?} {}", result.stderr);
    }
    // A time that the zone skips.
    let result = fixed_date(Some("America/New_York"), "touch -t 202403100230 x").await;
    assert_eq!(result.exit_code, 1);
    assert_eq!(result.stderr, "touch: invalid date format '202403100230'\n");
}

/// glibc takes these dates when `TZ` has no rule and the host no `posixrules`.
/// Recorded from GNU date 9.12 without that file.
#[tokio::test]
async fn daylight_saving_time_without_a_rule_has_the_dates_of_the_usa() {
    let script = "for t in 1710032399 1710032400 1730591999 1730592000; do
        date -d @$t '+%F %T %Z'; done; date -d '2024-03-10 02:30' +%s";
    let result = fixed_date(Some("CET-1CEST"), script).await;
    assert_eq!(
        result.stdout,
        "2024-03-10 01:59:59 CET\n2024-03-10 03:00:00 CEST\n\
         2024-11-03 01:59:59 CEST\n2024-11-03 01:00:00 CET\n"
    );
    assert_eq!(result.stderr, "date: invalid date '2024-03-10 02:30'\n");
}

/// Local mean time has seconds in its offset. Recorded from GNU date 9.4.
#[tokio::test]
async fn an_offset_with_seconds_is_cut_not_rounded() {
    let mut bash = Bash::builder().build();
    let script = "for z in Africa/Monrovia America/New_York; do for t in 0 -3000000000; do
        TZ=$z date -d @$t '+%F %T %z %:z %::z %:::z %Z %%z %%:z é%z'; done; done
        TZ=Africa/Monrovia date -R -d @0; TZ=Africa/Monrovia date -Iseconds -d @0";
    let result = bash.exec(script).await.unwrap();
    assert_eq!(
        result.stdout,
        "1969-12-31 23:15:30 -0044 -00:44 -00:44:30 -00:44:30 MMT %z %:z é-0044\n\
         1874-12-07 17:56:52 -0043 -00:43 -00:43:08 -00:43:08 LMT %z %:z é-0043\n\
         1969-12-31 19:00:00 -0500 -05:00 -05:00:00 -05 EST %z %:z é-0500\n\
         1874-12-07 13:43:58 -0456 -04:56 -04:56:02 -04:56:02 LMT %z %:z é-0456\n\
         Wed, 31 Dec 1969 23:15:30 -0044\n\
         1969-12-31T23:15:30-00:44\n"
    );
}
