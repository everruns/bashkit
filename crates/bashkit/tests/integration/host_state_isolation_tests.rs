//! Generated guard for THREAT[TM-INF-018] and THREAT[TM-INF-013]: with a
//! virtual clock, no script can tell which machine it runs on or when.
//!
//! Tests of one command only cover the leaks somebody thought of, and a library
//! can read the clock, the time zone or a variable by itself (jq and sqlite
//! did). These tests look for the next one:
//!
//! - `scripts_see_the_same_on_every_host`: child processes with different
//!   variables, time zones, locales and working directories run every spec case
//!   and [`PROBES`]. All must print the same, without the real date.
//! - `builtins_never_read_the_host_clock_or_environment`: a source scan for code
//!   that reads them, for what no spec case shows.
//!
//! New commands are covered by the spec cases that they come with. Add to
//! `PROBES` what a spec case cannot expect: output that depends on the clock.

use super::spec_runner::load_spec_tests;
use bashkit::{Bash, ExecutionLimits};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 2001-09-09T01:46:40Z.
const EPOCH: i64 = 1_000_000_000;

/// Selects the child: the file that it writes its results to.
const CHILD: &str = "BASHKIT_HOST_STATE_CHILD";

/// Part of every value that a child gets from its host.
const CANARY: &str = "hostcanary";

/// Ways to ask for the time, a zone or the machine.
const PROBES: &[&str] = &[
    "date; date +%s; date -u; date -R; date -Is; date -d 'next monday'; date -d yesterday",
    "printf '%(%F %T %Z)T\\n' -1; echo $EPOCHSECONDS ${EPOCHREALTIME%.*}; PS1='\\D{%F} \\t \\d'; echo \"${PS1@P}\"",
    // Times on files, however the file came to be
    "echo a > f; ls -l f; stat -c %Y f; date -r f; find f -printf '%t %T@\\n'",
    "touch f; touch -t 01020304 g; touch -d '1 day ago' h; stat -c '%n %Y' f g h",
    "echo a > f; cp f c; mv f m; mkdir d; ln -s c s; mkfifo p; tee t < c; sed -i s/a/b/ c; stat -c '%n %Y' *",
    "ls -la / /tmp /home /etc /dev /proc /usr/bin | head -200",
    "stat -c '%n %Y' /dev/null /dev/fd /etc/passwd /proc/uptime /usr/bin/env /proc/self/fd/0 ~ .",
    "echo a > f; tar cf t.tar f; tar tvf t.tar; tar czf t.tgz f; gzip -k f; od -An -tx1 f.gz t.tgz | head -3",
    "echo a > f; zip z.zip f; unzip -l z.zip",
    "echo a > f; echo b > g; diff -u f g; pr f | head -4; find . -mmin -5; find . -newermt 2001-09-09",
    "echo a > f; bash -c 'echo b > g'; (echo c > h); echo d > i & wait; stat -c '%n %Y' f g h i",
    // Languages with their own clock
    "awk 'BEGIN{print systime(), strftime(\"%F %Z\"), srand(), srand(), ENVIRON[\"HOME\"]}'",
    "jq -n 'now|todate, (localtime|mktime), strflocaltime(\"%H %Z\"), $ENV.HOME, (env|keys)'",
    "echo 'all:; @date +%F' > Makefile; make; echo 'a: 1' | yq 'now'",
    "python3 -c 'import datetime, time; print(datetime.date.today())'",
    "python3 -c 'import datetime; print(datetime.datetime.now(datetime.timezone.utc).isoformat()[:10])'",
    "python3 -c 'import os; print(sorted(os.environ), os.getcwd())'",
    "node -e 'console.log(typeof Date, typeof process, typeof performance)'",
    "node -e 'console.log(Date.now())'",
    "node -e 'console.log(String(new Date()), new Date(0).getHours())'",
    // sqlite, with every spelling of the current time
    "sqlite3 :memory: \"select datetime('now'), date(), time('NOW'), strftime('%s','now'), strftime('%s'), unixepoch(), julianday('now'), timediff('now','2001-01-01')\"",
    "sqlite3 :memory: \"select current_timestamp, CURRENT_DATE, Current_Time; select datetime(x'6e6f77'), datetime('subsec'), date('now','start of month')\"",
    "sqlite3 :memory: \"select datetime(0,'unixepoch','localtime'), datetime('2001-01-01 00:00','utc'), datetime('now','localtime')\"",
    "sqlite3 a.db \"create table t(a, b default current_timestamp, c default (date('now'))); insert into t(a) values(1); select * from t\"; sqlite3 a.db \"insert into t(a) values(2); select * from t\"",
    "sqlite3 a.db \"create table t(a, b); create trigger g after insert on t begin update t set b = current_timestamp; end; insert into t values(1, 2); select * from t; create view v as select current_date; select * from v\"",
    // Records of what ran when
    "git init -q r; cd r; echo a > f; git add f; git commit -m one; echo b > f; git add f; git commit -m two; git log",
    "set -o history; HISTTIMEFORMAT='%F %T '; echo a; history",
    // The machine
    "uname -a; hostname; whoami; id; nproc; free; df; uptime -s; who; tty; locale; ulimit -a; ps",
    "cat /proc/cpuinfo /proc/meminfo /proc/version /proc/loadavg /etc/hostname /etc/passwd /etc/timezone",
    "env; set; declare -p; echo ~ ~root $PPID $$ $UID $HOSTNAME $OSTYPE $MACHTYPE $LANG $LC_ALL $TERM $COLUMNS",
    "ls --color=auto /; ls -C /usr/bin | head; printf 'b\\nA\\na\\n' | sort; printf '%.2f\\n' 1,5; bash --version; man ls | head -3",
];

/// Output that differs from run to run by design. Checked only for the real
/// date and the canary.
const RANDOM: &[&str] = &[
    "RANDOM", "SRANDOM", "mktemp", "shuf", "uuid", "sort -R", "random", "openssl", "rand",
    "--salt", "time", "TIME", "SECONDS", "uptime", "REALTIME", "%N", "sleep", "timeout", "&\n",
    "& ", "wait", "coproc", "<(", ">(",
];

fn shell() -> Bash {
    #[allow(unused_mut)]
    let mut builder = Bash::builder()
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(60)))
        .fixed_epoch(EPOCH)
        .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
        .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1");
    #[cfg(feature = "cpython")]
    {
        builder = builder.cpython();
    }
    #[cfg(all(feature = "python", not(feature = "cpython")))]
    {
        builder = builder.python();
    }
    #[cfg(feature = "typescript")]
    {
        builder = builder.typescript();
    }
    #[cfg(feature = "sqlite")]
    {
        builder = builder.sqlite();
    }
    #[cfg(feature = "git")]
    {
        builder = builder.git(bashkit::GitConfig::new());
    }
    builder.build()
}

struct Script {
    text: String,
    /// What the spec case says it prints. A date in here is computed from the
    /// script, so it is no leak on the day that it names.
    expected: String,
}

/// Every script, by a name for messages.
fn scripts() -> BTreeMap<String, Script> {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spec_cases");
    let mut scripts = BTreeMap::new();
    for language in ["bash", "awk", "grep", "sed", "jq", "yq"] {
        for (file, tests) in load_spec_tests(&cases.join(language)) {
            // Generated from templates: thousands of cases of a few commands.
            if file.starts_with("matrix-") {
                continue;
            }
            for test in tests.into_iter().filter(|t| !t.skip) {
                let script = Script {
                    text: test.script,
                    expected: test.expected_stdout,
                };
                scripts.insert(format!("{language}/{file}/{}", test.name), script);
            }
        }
    }
    assert!(scripts.len() > 3000, "spec cases not found");
    for (i, probe) in PROBES.iter().enumerate() {
        let script = Script {
            text: (*probe).to_string(),
            expected: String::new(),
        };
        scripts.insert(format!("probe/{i:02}"), script);
    }
    scripts
}

/// The child: runs all scripts and writes what each printed. Does nothing in a
/// normal test run.
#[tokio::test(flavor = "multi_thread")]
async fn host_state_child() {
    let Some(report) = std::env::var_os(CHILD) else {
        return;
    };
    let queue = Arc::new(Mutex::new(scripts().into_iter()));
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..std::thread::available_parallelism().map_or(2, usize::from) {
        let queue = queue.clone();
        workers.spawn(async move {
            let mut seen = BTreeMap::new();
            loop {
                let next = queue.lock().expect("lock").next();
                let Some((name, script)) = next else {
                    return seen;
                };
                let output = match shell().exec(&script.text).await {
                    Ok(r) => format!("{}\n{}\n{}", r.exit_code, r.stdout, r.stderr),
                    Err(e) => format!("error: {e}"),
                };
                seen.insert(name, output);
            }
        });
    }
    let mut all = BTreeMap::new();
    while let Some(seen) = workers.join_next().await {
        all.extend(seen.expect("no script panics the shell"));
    }
    let report_text = serde_json::to_string(&all).expect("json");
    std::fs::write(report, report_text).expect("write report");
}

struct Host {
    vars: &'static [(&'static str, &'static str)],
    cwd: PathBuf,
}

fn on_host(host: &Host, report: &Path) -> std::process::Child {
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args([
            "--exact",
            "host_state_isolation_tests::host_state_child",
            "--test-threads=1",
        ])
        .current_dir(&host.cwd)
        .env(CHILD, report)
        .env("LLVM_PROFILE_FILE", bashkit::testing::child_profile_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in host.vars {
        command.env(name, value);
    }
    command.spawn().expect("spawn child")
}

/// The real date in the forms that commands print, for a day around now.
fn real_dates() -> Vec<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64;
    let mut found = Vec::new();
    for day in [-1, 0, 1] {
        let at = chrono::DateTime::from_timestamp(now + day * 86_400, 0).expect("valid time");
        for format in ["%Y-%m-%d", "%b %e %H", "%d %b %Y"] {
            found.push(at.format(format).to_string());
        }
    }
    // Epoch seconds, for about 28 hours: the first five digits of ten.
    found.push(format!("{}", now / 100_000));
    found
}

#[test]
fn scripts_see_the_same_on_every_host() {
    let dir = tempfile::tempdir().expect("temp dir");
    let hosts = [
        Host {
            vars: &[
                ("TZ", "Asia/Tokyo"),
                ("LANG", "de_DE.UTF-8"),
                ("LC_ALL", "de_DE.UTF-8"),
                ("COLUMNS", "133"),
                ("TERM", "hostcanary-term"),
                ("HOME", "/hostcanary/home"),
                ("USER", "hostcanary-user"),
                ("LOGNAME", "hostcanary-user"),
                ("HOSTNAME", "hostcanary-host"),
                ("EDITOR", "hostcanary-editor"),
                ("PAGER", "hostcanary-pager"),
                ("TIME_STYLE", "+hostcanary"),
                ("LS_COLORS", "di=hostcanary"),
                ("GREP_COLORS", "ms=hostcanary"),
                ("BLOCK_SIZE", "1M"),
                ("TABSIZE", "3"),
                ("POSIXLY_CORRECT", "1"),
                ("CLICOLOR_FORCE", "1"),
                ("RIPGREP_CONFIG_PATH", "/hostcanary/rg"),
                ("JQ_COLORS", "4;31"),
                ("PYTHONPATH", "/hostcanary/py"),
                ("GIT_AUTHOR_NAME", "hostcanary-git"),
                ("SOURCE_DATE_EPOCH", "1234567890"),
            ],
            cwd: dir.path().to_path_buf(),
        },
        Host {
            vars: &[
                ("TZ", "America/New_York"),
                ("LANG", "C"),
                ("LC_ALL", "C"),
                ("COLUMNS", "40"),
                ("NO_COLOR", "1"),
            ],
            cwd: std::env::temp_dir(),
        },
    ];
    let reports: Vec<PathBuf> = (0..hosts.len())
        .map(|i| dir.path().join(format!("{CANARY}-{i}.json")))
        .collect();
    let mut printed: Vec<BTreeMap<String, String>> = Vec::new();
    // One after the other: a clock that only counts seconds moves in between.
    for (host, report) in hosts.iter().zip(&reports) {
        let status = on_host(host, report).wait().expect("child ends");
        assert!(status.success(), "child failed: {status}");
        let text = std::fs::read_to_string(report).expect("child ran and wrote its report");
        printed.push(serde_json::from_str(&text).expect("json"));
    }

    let scripts = scripts();
    let dates = real_dates();
    let mut leaks = Vec::new();
    for (name, case) in &scripts {
        let script = &case.text;
        let [a, b] = [&printed[0][name], &printed[1][name]];
        if a.contains(CANARY) && !script.contains(CANARY) {
            leaks.push(format!("{name}: a value of the host\n{script}\n{a}"));
        } else if let Some(date) = dates.iter().find(|date| {
            a.contains(*date) && !script.contains(*date) && !case.expected.contains(*date)
        }) {
            leaks.push(format!("{name}: the real date ({date})\n{script}\n{a}"));
        } else if a != b && !RANDOM.iter().any(|word| script.contains(word)) {
            leaks.push(format!(
                "{name}: differs between hosts\n{script}\n--- {a}\n--- {b}"
            ));
        }
    }
    assert!(
        leaks.is_empty(),
        "{} of {} scripts show the host they run on:\n{}",
        leaks.len(),
        scripts.len(),
        leaks.join("\n\n")
    );
}

/// A builtin takes the time from `Context::clock` or the `Date` that it was
/// built with, and variables from its `Context`. Other reads need a reason, on
/// the same line or the next: `// host-state-ok: <reason>`.
#[test]
fn builtins_never_read_the_host_clock_or_environment() {
    const READS: &[&str] = &[
        "SystemTime::now()",
        "now_utc()",
        "Utc::now()",
        "Local::now()",
        "Local.",
        "Zoned::now()",
        "Timestamp::now()",
        "TimeZone::system()",
        "OffsetDateTime::now",
        "env::var(",
        "env::var_os(",
        "env::vars(",
        "env::vars_os(",
        "env::temp_dir(",
        "env::current_dir(",
        "env::home_dir(",
        "process::id()",
    ];
    fn scan(dir: &Path, root: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("source dir") {
            let path = entry.expect("entry").path();
            let name = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            // The clock itself, and tests.
            if name == "time_compat" || name.ends_with("tests.rs") || name == "testing.rs" {
                continue;
            }
            // Vendored, so no marker fits in it. Its spans go to the host.
            if name == "zapcode_vendor/trace.rs" {
                continue;
            }
            if path.is_dir() {
                scan(&path, root, found);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("source file");
            let lines: Vec<&str> = source.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if line.starts_with("#[cfg(test)]") || line.starts_with("mod tests") {
                    break;
                }
                let code = line.trim_start();
                let next = lines.get(i + 1).copied().unwrap_or_default();
                let allowed = [code, next]
                    .iter()
                    .any(|line| line.contains("// host-state-ok:"));
                if !code.starts_with("//")
                    && !allowed
                    && READS.iter().any(|read| code.contains(read))
                {
                    found.push(format!("{name}:{}: {code}", i + 1));
                }
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    assert!(root.join("builtins/date.rs").exists(), "source not found");
    let mut found = Vec::new();
    scan(&root, &root, &mut found);
    assert!(
        found.is_empty(),
        "these lines read the host's clock or environment, which scripts must not see \
         (TM-INF-013, TM-INF-018); use `ctx.clock()` or `ctx.env`:\n{}",
        found.join("\n")
    );
}
