//! THREAT[TM-INF-018]: everything that tells the time uses the clock and the
//! zone that `fixed_epoch`, `epoch_offset` and `TZ` give it.
//!
//! `host_state_isolation_tests` looks for leaks; these tests pin the values and
//! what must keep working under a clock that stands still.

use bashkit::{Bash, BashBuilder};

/// 2001-09-09T01:46:40Z.
const EPOCH: i64 = 1_000_000_000;

async fn stdout(builder: BashBuilder, script: &str) -> String {
    #[allow(unused_mut)]
    let mut builder = builder
        .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
        .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1");
    #[cfg(feature = "sqlite")]
    {
        builder = builder.sqlite();
    }
    #[cfg(feature = "git")]
    {
        builder = builder.git(bashkit::GitConfig::new());
    }
    #[cfg(feature = "cpython")]
    {
        builder = builder.cpython();
    }
    let result = builder.build().exec(script).await.expect("script runs");
    assert_eq!(result.stderr, "", "{script}");
    result.stdout.to_string()
}

async fn fixed(script: &str) -> String {
    stdout(Bash::builder().fixed_epoch(EPOCH), script).await
}

#[tokio::test]
async fn files_carry_the_sandbox_time() {
    let out = fixed(
        "echo a > w; echo a >> w; : > t; touch u; mkdir d; ln -s w s; mkfifo p; cp w c; mv t m; \
         sed -i s/a/b/ c; tee e < w > /dev/null; bash -c ': > k'; (: > l); chmod +x w
         stat -c %Y * ~ / /tmp /dev/null /etc/passwd /proc/version /usr/bin/env | sort -u
         date -r w; ls -l /etc/hostname | grep -c 2001-09-09",
    )
    .await;
    assert_eq!(out, "1000000000\nSun Sep  9 01:46:40 UTC 2001\n1\n");
}

#[tokio::test]
async fn mounted_files_carry_the_sandbox_time() {
    let bash = Bash::builder().fixed_epoch(EPOCH).mount_text("/m/f", "a");
    let out = stdout(bash, "stat -c %Y /m/f; echo b > /m/f; stat -c %Y /m/f /m").await;
    assert_eq!(out, "1000000000\n".repeat(3));
}

#[tokio::test]
async fn files_under_a_fixed_clock_keep_their_order() {
    let out = fixed(
        "echo a > a; echo b > b; [ b -nt a ] && echo newer; [ a -nt b ] || echo older
         touch a; [ a -nt b ] && echo touched
         echo c > c; find . -newer a -type f
         printf 'out: in\\n\\tcp in out; echo built\\n' > Makefile
         echo 1 > in; make -s; make -s; echo 2 > in; make -s; cat out",
    )
    .await;
    assert!(
        out.starts_with("newer\nolder\ntouched\n./c\nbuilt\n"),
        "{out}"
    );
    assert!(out.ends_with("built\n2\n"), "{out}");
    assert_eq!(out.matches("built").count(), 2, "{out}");
}

#[tokio::test]
async fn ages_are_measured_on_the_sandbox_clock() {
    for bash in [
        Bash::builder().fixed_epoch(EPOCH),
        Bash::builder().epoch_offset(-500_000_000),
        Bash::builder(),
    ] {
        let out = stdout(
            bash,
            "touch f; touch -d '2 days ago' g; find . -type f -mmin -5; find . -type f -mtime +0",
        )
        .await;
        assert_eq!(out, "./f\n./g\n");
    }
}

#[tokio::test]
async fn an_offset_moves_files_and_dates_together() {
    let script = "touch f; a=$(date +%s); b=$(stat -c %Y f); echo $(( a - b >= 0 && a - b < 60 ))
                  echo $(( a / 86400 ))";
    let shifted = stdout(Bash::builder().epoch_offset(-86_400 * 1000), script).await;
    let real = stdout(Bash::builder(), script).await;
    let day = |out: &str| out.lines().nth(1).unwrap().parse::<i64>().unwrap();
    assert!(shifted.starts_with("1\n") && real.starts_with("1\n"));
    assert!((999..=1001).contains(&(day(&real) - day(&shifted))));
}

#[tokio::test]
async fn touch_fills_in_the_year_of_the_sandbox() {
    assert_eq!(
        fixed("touch -t 03040506 f; date -r f +%F").await,
        "2001-03-04\n"
    );
}

#[tokio::test]
async fn history_is_dated_by_the_sandbox() {
    let builder = Bash::builder().fixed_epoch(EPOCH).history_file("/history");
    let mut bash = builder.build();
    bash.exec("echo a").await.expect("runs");
    let saved = bash.exec("cat /history").await.expect("runs").stdout;
    assert!(saved.contains("1000000000"), "{saved}");
    let recent = bash.exec("history --since 1s").await.expect("runs").stdout;
    assert!(recent.contains("echo a"), "{recent}");
}

#[tokio::test]
async fn extreme_clocks_do_not_panic() {
    for epoch in [i64::MIN, -62_167_219_201, -1, 0, 253_402_300_800, i64::MAX] {
        for bash in [
            Bash::builder().fixed_epoch(epoch),
            Bash::builder().epoch_offset(epoch),
        ] {
            #[cfg(feature = "sqlite")]
            let bash = bash.sqlite();
            let _ = bash
                .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
                .env("TZ", "Asia/Tokyo")
                .build()
                .exec(
                    "date; touch f; ls -l f; find . -mmin -1; echo $EPOCHREALTIME
                     sqlite3 :memory: \"select datetime('now','localtime'), current_timestamp\"",
                )
                .await
                .expect("runs");
        }
    }
}

#[cfg(feature = "git")]
#[tokio::test]
async fn commits_are_dated_by_the_sandbox_and_have_their_own_ids() {
    let out = fixed(
        "git init -q r; cd r; for m in one two two; do echo $m >> f; git add f; git commit -q -m $m; done
         git log",
    )
    .await;
    assert_eq!(out.matches("Sun Sep 09 01:46:40 2001").count(), 3, "{out}");
    let ids: std::collections::BTreeSet<&str> =
        out.lines().filter(|l| l.starts_with("commit ")).collect();
    assert_eq!(ids.len(), 3, "{out}");
}

#[cfg(feature = "cpython")]
#[tokio::test]
async fn python_sees_the_sandbox_time() {
    let out = fixed(
        "python3 -c '
import os, time
print(time.time())
open(\"f\", \"w\").write(\"a\")
print(int(os.stat(\"f\").st_mtime))
os.utime(\"f\")
print(int(os.stat(\"f\").st_mtime))
'; stat -c %Y f",
    )
    .await;
    assert_eq!(out, "1000000000.0\n1000000000\n1000000000\n1000000000\n");
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;

    async fn sql(sql: &str) -> String {
        fixed(&format!("sqlite3 :memory: <<'SQL'\n{sql}\nSQL\n")).await
    }

    #[tokio::test]
    async fn every_spelling_of_now() {
        let out = sql("select datetime('now'), datetime(), datetime('NOW'), datetime(x'6e6f77');
             select date(), time('now'), strftime('%s'), strftime('%s', 'now'), unixepoch();
             select datetime('subsec'), datetime('now', 'subsec'), unixepoch('now', '+1 day');
             select timediff('now', '2001-09-08 01:46:40'), julianday('now') = julianday(1000000000, 'unixepoch');
             select current_timestamp, CURRENT_DATE, Current_Time;")
        .await;
        assert_eq!(
            out,
            "2001-09-09 01:46:40|2001-09-09 01:46:40|2001-09-09 01:46:40|2001-09-09 01:46:40\n\
             2001-09-09|01:46:40|1000000000|1000000000|1000000000\n\
             2001-09-09 01:46:40.000|2001-09-09 01:46:40.000|1000086400\n\
             +0000-00-01 00:00:00.000|1\n\
             2001-09-09 01:46:40|2001-09-09|01:46:40\n"
        );
    }

    #[tokio::test]
    async fn arithmetic_is_unchanged() {
        let out = sql("select date('2024-01-31', '+1 month'), date('2024-02-29', 'start of month', '-1 day');
             select datetime(0, 'unixepoch'), datetime(1.5e9, 'auto'), strftime('%Y-%j-%W', '2024-05-06');
             select date(null) is null, date('x') is null, strftime(null) is null, date('now', 'x') is null;
             select strftime('%s', '2024-01-01T00:00:00+02:00'), typeof(julianday('2024-01-01')), typeof(unixepoch(0));
             select datetime('2024-01-01 12:00:00.5', 'subsec', 'weekday 0');")
        .await;
        assert_eq!(
            out,
            "2024-03-02|2024-01-31\n\
             1970-01-01 00:00:00|2017-07-14 02:40:00|2024-127-19\n\
             1|1|1|1\n\
             1704060000|real|integer\n\
             2024-01-07 12:00:00.500\n"
        );
    }

    #[cfg(feature = "tzdata")]
    #[tokio::test]
    async fn local_time_follows_the_sandbox_zone() {
        let out = fixed(
            "q=\"select datetime(0,'unixepoch','localtime'), datetime('1970-01-01 09:00','utc')\"
             sqlite3 :memory: \"$q\"
             export TZ=Asia/Tokyo; sqlite3 :memory: \"$q\"
             sqlite3 a.db \"$q\"; TZ=America/New_York sqlite3 a.db \"$q\"
             sqlite3 a.db \"select datetime('now','localtime','localtime'), datetime('now','utc'),
                 datetime('now','localtime','utc'), date('now','localtime','start of day','-1 day'),
                 datetime('2024-07-01 00:00Z','utc')\"
             TZ=America/New_York sqlite3 a.db \"select datetime('2024-01-15 12:00','localtime'),
                 datetime('2024-07-15 12:00','localtime'), datetime('2024-07-15 08:00','utc')\"",
        )
        .await;
        assert_eq!(
            out,
            "1970-01-01 00:00:00|1970-01-01 09:00:00\n\
             1970-01-01 09:00:00|1970-01-01 00:00:00\n\
             1970-01-01 09:00:00|1970-01-01 00:00:00\n\
             1969-12-31 19:00:00|1970-01-01 14:00:00\n\
             2001-09-09 10:46:40|2001-09-09 01:46:40|2001-09-09 01:46:40|2001-09-08|2024-07-01 00:00:00\n\
             2024-01-15 07:00:00|2024-07-15 08:00:00|2024-07-15 12:00:00\n"
        );
    }

    #[tokio::test]
    async fn stored_defaults_views_and_triggers() {
        let out = fixed(
            "sqlite3 a.db <<'SQL'
create table t(a, b text default current_timestamp, c default (date('now')), d check (d <> current_date));
insert into t(a) values(1);
create view v as select current_date, a from t;
create trigger g after insert on t begin update t set b = current_time where a = new.a; end;
SQL
             sqlite3 a.db \"insert into t(a) values(2); select * from t;\" 'select * from v limit 1'
             sqlite3 a.db .schema | grep -ci 'default current_timestamp'",
        )
        .await;
        assert_eq!(
            out,
            "1|2001-09-09 01:46:40|2001-09-09|\n2|01:46:40|2001-09-09|\n2001-09-09|1\n1\n"
        );
    }

    #[tokio::test]
    async fn keywords_are_left_alone_where_they_are_text_or_names() {
        let out = sql("select 'current_timestamp', \"current_date\" from (select 1 as current_date); -- current_time
             create table n(current_date, x); insert into n values(1, current_date); select n.current_date, x from n;
             .headers on
             select current_timestamp, 1 as current_time;")
        .await;
        assert_eq!(
            out,
            "current_timestamp|1\n1|2001-09-09\n\
             current_timestamp|current_time\n2001-09-09 01:46:40|1\n"
        );
    }

    #[tokio::test]
    async fn indexes_do_not_take_the_current_time() {
        for sql in [
            "create index i on t(datetime('now'))",
            "create index i on t(date(a, 'localtime'))",
            "create index i on t(a) where a < strftime('%s')",
        ] {
            let mut bash = Bash::builder()
                .sqlite()
                .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
                .build();
            let script = format!("sqlite3 :memory: \"create table t(a); {sql}\"");
            let result = bash.exec(&script).await.expect("runs");
            assert_ne!(result.exit_code, 0, "{sql}");
        }
        let out = sql("create table t(a); create index i on t(date(a)); insert into t values('2024-01-02 03:04'); \
             select a from t where date(a) = '2024-01-02';").await;
        assert_eq!(out, "2024-01-02 03:04\n");
    }

    /// A file from elsewhere can hold what our parser would have replaced.
    #[tokio::test]
    async fn a_database_that_would_show_the_host_time_is_refused() {
        let run = |builder: BashBuilder| async move {
            let mut bash = builder
                .sqlite()
                .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
                .build();
            let path = std::path::Path::new("/tmp/a.db");
            bash.exec("sqlite3 /tmp/a.db \"create view v as select 'CURRENT_TIMESTAMP' x\"")
                .await
                .expect("runs");
            let mut file = bash.fs().read_file(path).await.expect("database");
            // Padded alike, so that the pages stay valid.
            let at = file
                .windows(19)
                .position(|text| text == b"'CURRENT_TIMESTAMP'")
                .expect("stored view");
            (file[at], file[at + 18]) = (b' ', b' ');
            bash.fs().write_file(path, &file).await.expect("written");
            bash.exec("sqlite3 /tmp/a.db 'select x from v'")
                .await
                .expect("runs")
        };
        let hidden = run(Bash::builder().fixed_epoch(EPOCH)).await;
        assert_eq!(hidden.stdout, "");
        assert!(hidden.stderr.contains("sandbox clock"), "{}", hidden.stderr);
        // A host that does not hide its clock keeps full compatibility.
        let open = run(Bash::builder()).await;
        assert_eq!(open.exit_code, 0, "{}", open.stderr);
        assert!(open.stdout.starts_with("20"), "{}", open.stdout);
    }
}
