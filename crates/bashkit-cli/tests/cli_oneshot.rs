// Decision: these tests spawn the real `bashkit` binary (CARGO_BIN_EXE_bashkit)
// instead of calling `build_bash()` + `bash.exec()` in-process like the unit
// tests in `src/main.rs`. Only a subprocess can observe the parts of the CLI
// contract that are the process itself: exit status, stream separation, the
// anyhow error path out of `main`, and argv shapes clap has to resolve.
//
// Decision: every child runs with `RUST_BACKTRACE` cleared. anyhow prints a
// backtrace on the `Error:` path when that variable is set, so leaving the
// ambient value in place would make assertions depend on the developer's shell.
// `no_backtrace_without_rust_backtrace_env` pins the cleared-env behavior
// deliberately (TM-INF-021).
//
// Decision: tests that document a divergence from bash rather than a
// guarantee say so in a comment and reference the limitation ID in
// `knowledge/operations/limitations.md`, so lifting one has to update the row
// and the test together.

use std::io::{Read, Write};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// A command with `--timeout 1` that still runs after this hangs. Coverage
/// builds on a busy runner can take several seconds to stop.
const HANG: Duration = Duration::from_secs(30);

const BIN: &str = env!("CARGO_BIN_EXE_bashkit");

fn cli() -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env_remove("RUST_BACKTRACE");
    // This binary is instrumented under coverage and several tests below kill
    // it mid-run; a SIGKILLed child leaves a truncated profraw, which fails
    // tarpaulin's merge step. See `bashkit::testing::child_profile_path`.
    cmd.env("LLVM_PROFILE_FILE", bashkit::testing::child_profile_path());
    cmd
}

/// Run the CLI with the given argv tail and no stdin.
fn run(args: &[&str]) -> Output {
    cli().args(args).output().expect("spawn bashkit")
}

/// Run the CLI with `input` written to the child's stdin.
fn run_with_stdin(args: &[&str], input: &str) -> Output {
    let mut child = cli()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bashkit");
    child
        .stdin
        .take()
        .expect("stdin piped")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait for bashkit")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("stdout is utf-8")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("stderr is utf-8")
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("child exited without a signal")
}

// ---------------------------------------------------------------------------
// Exit status
// ---------------------------------------------------------------------------

#[test]
fn success_exits_zero() {
    let out = run(&["-c", "echo hi"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "hi\n");
}

#[test]
fn explicit_exit_code_propagates_to_process_status() {
    let out = run(&["-c", "exit 3"]);
    assert_eq!(code(&out), 3);
}

#[test]
fn failing_command_exits_one() {
    let out = run(&["-c", "false"]);
    assert_eq!(code(&out), 1);
}

#[test]
fn last_command_determines_exit_status() {
    let out = run(&["-c", "false; true"]);
    assert_eq!(code(&out), 0);

    let out = run(&["-c", "true; exit 42"]);
    assert_eq!(code(&out), 42);
}

#[test]
fn command_not_found_exits_127() {
    let out = run(&["-c", "definitely-not-a-command"]);
    assert_eq!(code(&out), 127);
    assert!(
        stderr(&out).contains("command not found"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn script_mode_propagates_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("s.sh");
    std::fs::write(&script, "echo scripted\nexit 7\n").unwrap();

    let out = run(&[script.to_str().unwrap()]);
    assert_eq!(code(&out), 7);
    assert_eq!(stdout(&out), "scripted\n");
}

// THREAT[TM-DOS-020]: run in a child so a stack-overflow regression fails
// this test instead of aborting the entire Rust test process.
#[cfg(unix)]
fn run_with_two_mib_stack(script: &str) -> Output {
    Command::new("sh")
        .args([
            "-c",
            "set -e; ulimit -s 2048; exec \"$1\" --profile standard --no-stdin -c \"$2\"",
            "sh",
            BIN,
            script,
        ])
        .env_remove("RUST_BACKTRACE")
        .output()
        .expect("spawn bashkit with small stack")
}

#[cfg(unix)]
#[test]
fn function_recursion_is_bounded_on_a_two_mib_stack() {
    for script in ["f() { f; }; f", "f() { g; }; g() { f; }; f"] {
        let out = run_with_two_mib_stack(script);
        assert_eq!(out.status.code(), Some(1), "{script}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("maximum function depth exceeded"),
            "{script}: {}",
            stderr(&out)
        );
    }
}

// Decision: hostile-recursion probes run through this fail-closed launcher,
// not plain `.output()`. One absolute deadline covers execution plus a
// documented cleanup grace (20 s execution + 5 s grace for trap probes; the
// suite never claims a strict 20 s bound): reader threads drain both pipes
// concurrently with byte caps, oversize and read errors are reported live
// while the child runs, the poll loop kills on oversize/timeout, and reaping
// plus reader completion are bounded by the remaining grace. Unfinished
// cleanup or readers yield truthful failure flags instead of hanging. A
// child abort surfaces as its real exit status, never as a passing test.
struct ProbeRun {
    exit_code: Option<i32>,
    signaled: bool,
    timed_out: bool,
    oversized: bool,
    read_error: bool,
    incomplete_readers: bool,
    cleanup_failed: bool,
    elapsed: Duration,
    max_rss_kb: Option<u64>,
    limits_note: String,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct ProbeLimits {
    exec_secs: u64,
    grace_secs: u64,
    stream_cap: usize,
}

/// Reaps the child if it has ended, with its peak RSS in KiB.
///
/// Decision: the kernel reports the peak when it reaps the child. Sampling a
/// live child with `ps` found nothing when the child was faster than `ps`.
#[cfg(unix)]
fn try_reap(
    child: &mut std::process::Child,
) -> std::io::Result<Option<(std::process::ExitStatus, Option<u64>)>> {
    use std::os::unix::process::ExitStatusExt;
    let mut status = 0;
    // SAFETY: `rusage` is plain integers, so zeroes are a valid value.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals, and the PID is our own child,
    // which nothing else reaps: callers stop asking once it has ended.
    let reaped = unsafe {
        libc::wait4(
            child.id() as libc::pid_t,
            &mut status,
            libc::WNOHANG,
            &mut usage,
        )
    };
    match reaped {
        0 => Ok(None),
        -1 => Err(std::io::Error::last_os_error()),
        _ => {
            let peak = usage.ru_maxrss as u64;
            // macOS counts bytes, the others KiB.
            let peak_kb = if cfg!(target_os = "macos") {
                peak / 1024
            } else {
                peak
            };
            let status = std::process::ExitStatus::from_raw(status);
            Ok(Some((status, Some(peak_kb))))
        }
    }
}

/// No RSS readback off unix; the deadline/kill/cap bounds are platform-wide.
#[cfg(not(unix))]
fn try_reap(
    child: &mut std::process::Child,
) -> std::io::Result<Option<(std::process::ExitStatus, Option<u64>)>> {
    Ok(child.try_wait()?.map(|status| (status, None)))
}

/// Portable signal-death readback (`ExitStatusExt::signal` is unix-only).
#[cfg(unix)]
fn status_signaled(status: &std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.signal().is_some()
}

/// No signal concept off unix; exit codes carry the outcome there.
#[cfg(not(unix))]
fn status_signaled(_status: &std::process::ExitStatus) -> bool {
    false
}

/// Bounds for jq error-preview probes: fail-closed on wall, pipes, cleanup.
const JQ_PREVIEW_LIMITS: ProbeLimits = ProbeLimits {
    exec_secs: 20,
    grace_secs: 5,
    stream_cap: 64 * 1024,
};

const TRAP_PROBE_LIMITS: ProbeLimits = ProbeLimits {
    exec_secs: 20,
    grace_secs: 5,
    stream_cap: 64 * 1024,
};

enum ReaderLive {
    Oversize,
    ReadError,
}

enum ReaderMsg {
    Live(ReaderLive),
    Finished {
        stream_stdout: bool,
        buf: Vec<u8>,
        oversized: bool,
        read_error: bool,
    },
}

/// Drain a pipe keeping at most `cap` bytes. Returns the retained bytes,
/// whether more input existed, and any genuine read error. `Interrupted` is
/// retried; any other error stops the reader and is reported instead of
/// being mistaken for EOF. Exactly-at-cap EOF is admitted, not oversized: a
/// single-byte sentinel decides, and the sentinel byte itself is discarded
/// so no more than `cap` bytes are ever retained. `live` reports oversize
/// and read errors the moment they are proven, while the child may still run.
fn drain_capped(
    pipe: &mut dyn Read,
    cap: usize,
    mut live: impl FnMut(ReaderLive),
) -> (Vec<u8>, bool, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if buf.len() >= cap {
            let mut sentinel = [0u8; 1];
            match pipe.read(&mut sentinel) {
                Ok(0) => return (buf, false, false),
                Ok(_) => {
                    live(ReaderLive::Oversize);
                    return (buf, true, false);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    live(ReaderLive::ReadError);
                    return (buf, false, true);
                }
            }
        }
        // Cap-before-copy: never ask for more than the remaining allowance.
        let allowance = (cap - buf.len()).min(chunk.len());
        match pipe.read(&mut chunk[..allowance]) {
            Ok(0) => return (buf, false, false),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                live(ReaderLive::ReadError);
                return (buf, false, true);
            }
        }
    }
}

fn spawn_pipe_reader(
    pipe: Box<dyn Read + Send>,
    is_stdout: bool,
    cap: usize,
    tx: mpsc::Sender<ReaderMsg>,
) {
    thread::spawn(move || {
        let mut pipe = pipe;
        let (buf, oversized, read_error) = drain_capped(&mut *pipe, cap, |live| {
            let _ = tx.send(ReaderMsg::Live(live));
        });
        let _ = tx.send(ReaderMsg::Finished {
            stream_stdout: is_stdout,
            buf,
            oversized,
            read_error,
        });
    });
}

fn run_bounded_child(argv: &[&str], limits: &ProbeLimits) -> ProbeRun {
    let start = Instant::now();
    let exec_deadline = start + Duration::from_secs(limits.exec_secs);
    let absolute_deadline = exec_deadline + Duration::from_secs(limits.grace_secs);
    let mut cmd = Command::new(argv[0]);
    cmd.args(&argv[1..]);
    let mut child = cmd
        .env_remove("RUST_BACKTRACE")
        // Killed by the bound below when it overruns; keep its truncated
        // profraw out of tarpaulin's merge set.
        .env("LLVM_PROFILE_FILE", bashkit::testing::child_profile_path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bounded probe child");
    let mut max_rss_kb: Option<u64> = None;
    let stdout_pipe: Box<dyn Read + Send> = Box::new(child.stdout.take().expect("probe stdout"));
    let stderr_pipe: Box<dyn Read + Send> = Box::new(child.stderr.take().expect("probe stderr"));
    let (tx, rx) = mpsc::channel::<ReaderMsg>();
    spawn_pipe_reader(stdout_pipe, true, limits.stream_cap, tx.clone());
    spawn_pipe_reader(stderr_pipe, false, limits.stream_cap, tx.clone());
    drop(tx);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut timed_out = false;
    let mut oversized = false;
    let mut read_error = false;
    let mut exit_status = None;
    let mut killed = false;
    let mut finals = 0;
    let kill = |child: &mut std::process::Child, killed: &mut bool| {
        if !*killed {
            *killed = true;
            let _ = child.kill();
        }
    };
    // Execution phase: reap promptly on exit, kill on live oversize, error,
    // or exec-deadline expiry. The timeout decision is recorded before the
    // kill so cleanup outcome cannot rewrite it.
    loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                ReaderMsg::Live(ReaderLive::Oversize) => {
                    oversized = true;
                    kill(&mut child, &mut killed);
                }
                ReaderMsg::Live(ReaderLive::ReadError) => {
                    read_error = true;
                    kill(&mut child, &mut killed);
                }
                ReaderMsg::Finished {
                    stream_stdout,
                    buf,
                    oversized: over,
                    read_error: err,
                } => {
                    if stream_stdout {
                        stdout = buf;
                    } else {
                        stderr = buf;
                    }
                    oversized |= over;
                    read_error |= err;
                    finals += 1;
                }
            }
        }
        match try_reap(&mut child) {
            Ok(Some((status, peak))) => {
                exit_status = Some(status);
                max_rss_kb = peak;
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if Instant::now() >= exec_deadline {
            timed_out = true;
            kill(&mut child, &mut killed);
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    // Cleanup phase: bounded reap, then bounded reader completion. No fresh
    // waits start past the absolute deadline; whatever is unfinished at that
    // point is reported truthfully instead of hanging the suite.
    let mut cleanup_failed = false;
    while exit_status.is_none() {
        match try_reap(&mut child) {
            Ok(Some((status, peak))) => {
                exit_status = Some(status);
                max_rss_kb = peak;
                break;
            }
            Ok(None) => {
                if Instant::now() >= absolute_deadline {
                    cleanup_failed = true;
                    let _ = child.kill();
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                cleanup_failed = true;
                break;
            }
        }
    }
    let mut incomplete_readers = false;
    while finals < 2 {
        let remaining = absolute_deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(ReaderMsg::Finished {
                stream_stdout,
                buf,
                oversized: over,
                read_error: err,
            }) => {
                if stream_stdout {
                    stdout = buf;
                } else {
                    stderr = buf;
                }
                oversized |= over;
                read_error |= err;
                finals += 1;
            }
            Ok(ReaderMsg::Live(ReaderLive::Oversize)) => oversized = true,
            Ok(ReaderMsg::Live(ReaderLive::ReadError)) => read_error = true,
            // Timeout: readers did not finish inside the absolute deadline.
            // Disconnected: a reader died without its final message. Both
            // are reported truthfully instead of hanging the suite.
            Err(_) => {
                incomplete_readers = true;
                break;
            }
        }
    }
    let (exit_code, signaled) = match exit_status {
        Some(status) => (status.code(), status_signaled(&status)),
        None => (None, false),
    };
    let stderr_text = String::from_utf8_lossy(&stderr).into_owned();
    let limits_note = stderr_text
        .lines()
        .find(|line| line.starts_with("harness-limits:"))
        .unwrap_or("")
        .to_owned();
    ProbeRun {
        exit_code,
        signaled,
        timed_out,
        oversized,
        read_error,
        incomplete_readers,
        cleanup_failed,
        elapsed: start.elapsed(),
        max_rss_kb,
        limits_note,
        stdout,
        stderr,
    }
}

#[cfg(unix)]
fn run_bounded_probe(script: &str) -> ProbeRun {
    run_bounded_child(
        &[
            "sh",
            "-c",
            "ulimit -s 2048 || exit 99; ulimit -t 10 || exit 99; echo \"harness-limits: stack=$(ulimit -s) cpu=$(ulimit -t)\" >&2; exec \"$1\" --no-stdin --max-commands 64 -c \"$2\"",
            "sh",
            BIN,
            script,
        ],
        &TRAP_PROBE_LIMITS,
    )
}

#[cfg(unix)]
fn dump_probe_logs(case: &str, run: &ProbeRun) -> (String, String) {
    let safe: String = case
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(32)
        .collect();
    let dir = std::env::temp_dir();
    let out_path = dir.join(format!("bashkit-signal-probe-{safe}.stdout"));
    let err_path = dir.join(format!("bashkit-signal-probe-{safe}.stderr"));
    let _ = std::fs::write(&out_path, &run.stdout);
    let _ = std::fs::write(&err_path, &run.stderr);
    (
        out_path.display().to_string(),
        err_path.display().to_string(),
    )
}

// Signal-trap self-delivery (`kill -USR1 $$` from inside a USR1 handler)
// recurses through the interpreter instead of returning to the host loop.
// The dedicated nesting cap plus the shared depth budget stop
// direct/mutual/function/source cycles with a resource-limit error instead
// of overflowing the child stack, and finite nesting keeps working. Each
// hostile shape runs in a fail-closed child (2 MiB stack, CPU/wall/output
// caps); an abort is never a passing test. See TM-DOS-020 and
// `signal_trap_depth_tests`.
#[cfg(unix)]
#[test]
fn signal_trap_recursion_is_bounded_on_a_two_mib_stack() {
    for (case, script) in [
        (
            "direct",
            "trap 'echo ENTRY; kill -USR1 $$' USR1; kill -USR1 $$",
        ),
        (
            "mutual",
            "trap 'echo ENTRY; kill -USR2 $$' USR1; trap 'echo ENTRY; kill -USR1 $$' USR2; kill -USR1 $$",
        ),
        (
            "function",
            "f() { echo ENTRY; kill -USR1 $$; }; trap 'f' USR1; kill -USR1 $$",
        ),
        (
            "source",
            "echo 'echo ENTRY; kill -USR1 $$' > /handler; trap 'source /handler' USR1; kill -USR1 $$",
        ),
    ] {
        let run = run_bounded_probe(script);
        // The dedicated cap admits exactly three handler executions, then
        // trips the fourth entry: stdout is exactly three ENTRY lines.
        if run.timed_out
            || run.oversized
            || run.read_error
            || run.incomplete_readers
            || run.cleanup_failed
            || run.signaled
            || run.exit_code != Some(1)
            || run.limits_note != "harness-limits: stack=2048 cpu=10"
            || run.stdout != b"ENTRY\nENTRY\nENTRY\n"
            || !String::from_utf8_lossy(&run.stderr).contains("depth exceeded")
        {
            let (out_path, err_path) = dump_probe_logs(case, &run);
            panic!(
                "{case}: fail-closed probe violated: exit={:?} signaled={} timed_out={} oversized={} incomplete_readers={} limits={:?} stdout={:?} stderr={:?} logs={out_path} {err_path}",
                run.exit_code,
                run.signaled,
                run.timed_out,
                run.oversized,
                run.incomplete_readers,
                run.limits_note,
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr),
            );
        }
    }
}

// Bounded-launcher self-tests: force every lifecycle path deterministically.
// Reader-core tests use in-memory readers (exact cap, excess, genuine
// errors, Interrupted); launcher tests use tiny real children with short
// explicit bounds (overflow, timeout/kill/reap, incomplete pipes, fast exit).
#[cfg(unix)]
struct FailAfter {
    data: Vec<u8>,
    fail_at: usize,
    pos: usize,
}

#[cfg(unix)]
impl Read for FailAfter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.fail_at {
            return Err(std::io::Error::other("boom"));
        }
        let n = (self.fail_at - self.pos)
            .min(buf.len())
            .min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(unix)]
struct Flaky {
    interrupts: usize,
    data: Vec<u8>,
    pos: usize,
}

#[cfg(unix)]
impl Read for Flaky {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.interrupts > 0 {
            self.interrupts -= 1;
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "retry",
            ));
        }
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(unix)]
#[test]
fn capped_reader_admits_exact_cap_eof() {
    let mut cursor = std::io::Cursor::new(vec![b'x'; 1024]);
    let live: Vec<bool> = Vec::new();
    let (buf, oversized, read_error) = drain_capped(&mut cursor, 1024, |_| {});
    assert_eq!(buf.len(), 1024);
    assert!(!oversized);
    assert!(!read_error);
    assert!(live.is_empty());
}

#[cfg(unix)]
#[test]
fn capped_reader_flags_one_byte_excess_live() {
    let mut cursor = std::io::Cursor::new(vec![b'x'; 1025]);
    let mut live_oversize = false;
    let (buf, oversized, read_error) = drain_capped(&mut cursor, 1024, |ev| {
        if matches!(ev, ReaderLive::Oversize) {
            live_oversize = true;
        }
    });
    // Exactly the cap is retained; the sentinel byte proves excess.
    assert_eq!(buf.len(), 1024);
    assert!(oversized);
    assert!(!read_error);
    assert!(live_oversize);
}

#[cfg(unix)]
#[test]
fn capped_reader_reports_genuine_error_not_eof() {
    let mut pipe = FailAfter {
        data: vec![b'y'; 100],
        fail_at: 10,
        pos: 0,
    };
    let mut live_error = false;
    let (buf, oversized, read_error) = drain_capped(&mut pipe, 1024, |ev| {
        if matches!(ev, ReaderLive::ReadError) {
            live_error = true;
        }
    });
    assert_eq!(buf.len(), 10);
    assert!(!oversized);
    assert!(read_error);
    assert!(live_error);
}

#[cfg(unix)]
#[test]
fn capped_reader_retries_interrupted() {
    let mut pipe = Flaky {
        interrupts: 2,
        data: vec![b'z'; 50],
        pos: 0,
    };
    let (buf, oversized, read_error) = drain_capped(&mut pipe, 1024, |_| {});
    assert_eq!(buf.len(), 50);
    assert!(!oversized);
    assert!(!read_error);
}

#[cfg(unix)]
#[test]
fn launcher_flags_output_overflow_with_cap_retained() {
    let limits = ProbeLimits {
        exec_secs: 10,
        grace_secs: 5,
        stream_cap: 4096,
    };
    let run = run_bounded_child(&["sh", "-c", "head -c 200000 /dev/zero"], &limits);
    assert!(run.oversized, "overflow must be flagged");
    assert_eq!(run.stdout.len(), 4096, "retain exactly the cap");
    assert!(!run.timed_out);
    assert!(!run.read_error);
    assert!(!run.cleanup_failed);
    assert!(!run.incomplete_readers);
}

#[cfg(unix)]
#[test]
fn launcher_times_out_kills_and_reaps() {
    let limits = ProbeLimits {
        exec_secs: 1,
        grace_secs: 3,
        stream_cap: 4096,
    };
    // `exec` forces no-fork on every platform: the kill reaps the only
    // process and the pipes close, so this exercises timeout plus reap.
    // (A forked grandchild would hold the pipes open; that orphan case is
    // covered deliberately by launcher_reports_incomplete_pipes.)
    let run = run_bounded_child(&["sh", "-c", "exec sleep 30"], &limits);
    assert!(run.timed_out, "wall deadline must fire");
    assert!(run.signaled, "SIGKILL must land for the reap proof");
    assert_eq!(run.exit_code, None, "signal death has no exit code");
    assert!(!run.oversized);
    assert!(!run.cleanup_failed, "kill plus reap must complete");
    assert!(!run.incomplete_readers, "pipes close after reap");
}

#[cfg(unix)]
#[test]
fn launcher_reports_incomplete_pipes_truthfully() {
    // A grandchild inherits stdout and outlives the grace period, so the
    // direct child reaps cleanly but readers cannot finish.
    let limits = ProbeLimits {
        exec_secs: 1,
        grace_secs: 2,
        stream_cap: 4096,
    };
    let run = run_bounded_child(&["sh", "-c", "(sleep 8 &)"], &limits);
    assert!(!run.timed_out, "direct child exits immediately");
    assert!(!run.cleanup_failed, "direct reap succeeds");
    assert_eq!(run.exit_code, Some(0));
    assert!(
        run.incomplete_readers,
        "open grandchild pipes must be reported, not hung on"
    );
}

#[cfg(unix)]
#[test]
fn launcher_reaps_fast_child_with_real_exit() {
    let limits = ProbeLimits {
        exec_secs: 10,
        grace_secs: 5,
        stream_cap: 4096,
    };
    let run = run_bounded_child(&["sh", "-c", "exit 3"], &limits);
    assert_eq!(run.exit_code, Some(3), "raw child exit is distinct");
    assert!(!run.signaled);
    assert!(!run.timed_out);
    assert!(!run.oversized);
    assert!(!run.read_error);
    assert!(!run.cleanup_failed);
    assert!(!run.incomplete_readers);
}
#[cfg(unix)]
#[test]
fn function_nesting_below_limit_works_on_a_two_mib_stack() {
    let out = run_with_two_mib_stack(
        "f() { if [ \"$1\" -eq 0 ]; then echo ok; else f \"$(( $1 - 1 ))\"; fi; }; f 8",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "ok\n");
}

// ---------------------------------------------------------------------------
// Stream routing
// ---------------------------------------------------------------------------

#[test]
fn stdout_and_stderr_are_separate_streams() {
    let out = run(&["-c", "echo to-out; echo to-err >&2"]);
    assert_eq!(code(&out), 0);
    assert_eq!(stdout(&out), "to-out\n");
    assert_eq!(stderr(&out), "to-err\n");
}

#[test]
fn silent_command_writes_nothing() {
    let out = run(&["-c", ":"]);
    assert_eq!(stdout(&out), "");
    assert_eq!(stderr(&out), "");
    assert_eq!(code(&out), 0);
}

#[test]
fn stdout_is_written_verbatim_without_added_newline() {
    // `print!` is used for stdout, so a script that emits no trailing newline
    // must not get one from the CLI.
    let out = run(&["-c", "printf no-newline"]);
    assert_eq!(stdout(&out), "no-newline");
}

#[test]
fn large_stdout_is_not_truncated() {
    let out = run(&["-c", "for i in $(seq 1 5000); do echo line$i; done"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert_eq!(text.lines().count(), 5000);
    assert!(text.starts_with("line1\n"));
    assert!(text.ends_with("line5000\n"));
}

#[test]
fn stdout_survives_a_nonzero_exit() {
    // Output is buffered until the end of the run and printed before
    // `process::exit`; a failing script must not lose what it already wrote.
    let out = run(&["-c", "echo before-failure; exit 9"]);
    assert_eq!(code(&out), 9);
    assert_eq!(stdout(&out), "before-failure\n");
}

// ---------------------------------------------------------------------------
// Error path out of `main`
// ---------------------------------------------------------------------------

#[test]
fn parse_error_reports_on_stderr_and_exits_nonzero() {
    let out = run(&["-c", "if ["]);
    // bash exits 2 on a syntax error.
    assert_eq!(code(&out), 2);
    // Worded and numbered like bash: input ran out, so the line after the last.
    assert_eq!(
        stderr(&out),
        "bash: -c: line 2: syntax error: unexpected end of file\n"
    );
    assert_eq!(stdout(&out), "", "parse errors must not write to stdout");
}

#[test]
fn script_parse_error_exits_2_with_or_without_earlier_commands() {
    let dir = tempfile::tempdir().unwrap();
    for (body, want_stdout, line) in [
        ("[[ abc =~ ( ]]\n", "", 1),
        ("echo ok\n[[ abc =~ ( ]]\n", "ok\n", 2),
    ] {
        let script = dir.path().join("bad.sh");
        std::fs::write(&script, body).unwrap();
        let path = script.to_str().unwrap();
        let out = run(&[path]);
        assert_eq!(code(&out), 2, "{body:?}");
        assert_eq!(stdout(&out), want_stdout, "{body:?}");
        // bash's two diagnostics, named by the script path.
        assert_eq!(
            stderr(&out),
            format!(
                "{path}: line {line}: unexpected EOF while looking for matching `)'\n\
                 {path}: line {}: unexpected argument to conditional binary operator\n",
                line + 1
            ),
            "{body:?}"
        );
    }
}

#[test]
fn missing_script_file_reports_the_path() {
    let out = run(&["/definitely/missing/script.sh"]);
    assert_ne!(code(&out), 0);
    let err = stderr(&out);
    assert!(err.contains("Failed to read script"), "stderr: {err}");
    assert!(
        err.contains("/definitely/missing/script.sh"),
        "stderr: {err}"
    );
}

#[test]
fn no_backtrace_without_rust_backtrace_env() {
    // THREAT[TM-INF-021]: the anyhow error path must not print dependency
    // paths, crate versions, or rustc hashes when the operator has not asked
    // for a backtrace.
    let out = run(&["-c", "if ["]);
    let err = stderr(&out);
    assert!(!err.contains("Stack backtrace"), "stderr: {err}");
    assert!(!err.contains(".cargo/registry"), "stderr: {err}");
    assert!(!err.contains("/rustc/"), "stderr: {err}");
}

// ---------------------------------------------------------------------------
// Resource-limit flags
// ---------------------------------------------------------------------------

#[test]
fn default_limits_bound_an_infinite_loop() {
    // One-shot mode uses sandboxed defaults (not `ExecutionLimits::cli()`), so
    // this must terminate on its own rather than hang the test run.
    let out = run(&["-c", "while true; do :; done"]);
    assert_ne!(code(&out), 0);
    let err = stderr(&out);
    assert!(
        err.contains("maximum command count")
            || err.contains("maximum loop iterations")
            || err.contains("maximum total loop iterations"),
        "stderr: {err}"
    );
}

#[test]
fn max_commands_flag_is_enforced() {
    let out = run(&["--max-commands", "2", "-c", "echo a; echo b; echo c"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("maximum command count exceeded (2)"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn max_loop_iterations_flag_is_enforced() {
    let out = run(&[
        "--max-loop-iterations",
        "3",
        "-c",
        "for i in 1 2 3 4 5 6 7 8 9; do echo $i; done",
    ]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("maximum loop iterations exceeded (3)"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn max_live_intermediate_bytes_flag_is_enforced() {
    let script = "seq 1 20000 | sort | tail -n 1";
    let out = run(&["--max-live-intermediate-bytes", "50000", "-c", script]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("live intermediate bytes"),
        "stderr: {}",
        stderr(&out)
    );
    assert_eq!(code(&run(&["-c", script])), 0);
}

#[test]
fn max_total_loop_iterations_flag_is_enforced() {
    let out = run(&[
        "--max-total-loop-iterations",
        "4",
        "-c",
        "for i in 1 2 3; do echo $i; done; for j in 1 2 3; do echo $j; done",
    ]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("maximum total loop iterations exceeded (4)"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn filesystem_limit_flags_are_enforced() {
    for (flag, value, script) in [
        ("--max-file-size", "10", "printf %011d 0 > f"),
        ("--max-total-file-bytes", "0", "echo a > f"),
        ("--max-file-count", "0", "echo a > f"),
    ] {
        let out = run(&[flag, value, "-c", script]);
        assert_ne!(code(&out), 0, "{flag}: {}", stderr(&out));
        assert!(!stderr(&out).is_empty(), "{flag}");
    }
}

/// One setting for what a script writes and what it reads from the host (#3305).
/// `sort` needs the whole file; `head` reads a large one in parts.
#[cfg(feature = "realfs")]
#[test]
fn max_file_size_flag_bounds_reads_from_mounts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("big"), vec![b'x'; 10_000_001]).unwrap();
    let mount = format!("{}:/data", dir.path().display());
    let read = |limit: &[&str], script: &str| {
        let mut args = limit.to_vec();
        args.extend(["--mount-ro", &mount, "-c", script]);
        run(&args)
    };
    for script in ["head -c 3 /data/big", "head -c 3 < /data/big"] {
        let out = read(&[], script);
        assert_eq!((code(&out), &*stdout(&out)), (0, "xxx"), "{}", stderr(&out));
    }
    let out = read(&[], "sort -o /tmp/sorted /data/big");
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("exceeds read limit"),
        "{}",
        stderr(&out)
    );
    let out = read(
        &["--max-file-size", "20000000"],
        "sort /data/big | head -c 3",
    );
    assert_eq!((code(&out), &*stdout(&out)), (0, "xxx"), "{}", stderr(&out));
}

#[test]
fn timeout_flag_is_enforced() {
    let out = run(&["--timeout", "1", "-c", "sleep 30"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("execution timeout"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn generous_limits_do_not_trip() {
    let out = run(&[
        "--max-commands",
        "10000",
        "--max-loop-iterations",
        "10000",
        "--timeout",
        "60",
        "-c",
        "for i in $(seq 1 200); do echo $i; done",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).lines().count(), 200);
}

// ---------------------------------------------------------------------------
// Capability flags, observed through the real binary
// ---------------------------------------------------------------------------

#[test]
fn http_is_denied_by_default() {
    let out = run(&["-c", "curl https://example.com"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("network access not configured"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn no_http_and_http_allow_all_conflict() {
    let out = run(&["--no-http", "--http-allow-all", "-c", "echo hi"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("cannot be used with"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn git_is_enabled_by_default() {
    let out = run(&["-c", "git init /repo && echo ok"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("ok"));
}

#[test]
fn no_git_disables_git() {
    let out = run(&["--no-git", "-c", "git init /repo"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("command not found"),
        "stderr: {}",
        stderr(&out)
    );
}

#[cfg(feature = "markkit")]
#[test]
fn add_on_markkit_converts_a_document() {
    let out = run(&["-c", "printf '<h1>Hi</h1>' | markkit extract - | cat"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim_end(), "# Hi");
}

#[cfg(feature = "fetchkit")]
#[test]
fn add_on_fetchkit_has_no_network_by_default() {
    for args in [vec![], vec!["--no-http"]] {
        let out = run(&[&args[..], &["-c", "fetchkit fetch https://example.com"]].concat());
        assert_ne!(code(&out), 0);
        assert!(
            stderr(&out).contains("network access not configured"),
            "stderr: {}",
            stderr(&out)
        );
    }
}

#[cfg(not(any(feature = "markkit", feature = "fetchkit")))]
#[test]
fn add_ons_are_not_in_a_default_build() {
    let out = run(&["-c", "markkit --help; fetchkit --help"]);
    assert_eq!(code(&out), 127);
}

#[cfg(feature = "python")]
#[test]
fn python_is_enabled_by_default() {
    let out = run(&["-c", "python -c 'print(2 + 2)'"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "4\n");
}

#[cfg(feature = "python")]
#[test]
fn no_python_disables_the_python_builtin() {
    let out = run(&["--no-python", "-c", "python --version"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("command not found"),
        "stderr: {}",
        stderr(&out)
    );
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_is_enabled_by_default() {
    let out = run(&["-c", "sqlite :memory: 'SELECT 1'"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "1");
}

#[cfg(feature = "sqlite")]
#[test]
fn no_sqlite_disables_the_sqlite_builtin() {
    let out = run(&["--no-sqlite", "-c", "sqlite :memory: 'SELECT 1'"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("command not found"),
        "stderr: {}",
        stderr(&out)
    );
}

// ---------------------------------------------------------------------------
// argv shapes
// ---------------------------------------------------------------------------

#[test]
fn empty_command_string_is_a_no_op() {
    let out = run(&["-c", ""]);
    assert_eq!(code(&out), 0);
    assert_eq!(stdout(&out), "");
}

#[test]
fn command_string_may_start_with_a_dash() {
    // clap must treat the `-c` value as data, not as more flags.
    let out = run(&["-c", "echo -n dashed"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "dashed");
}

#[test]
fn multiline_command_string_runs_every_line() {
    let out = run(&["-c", "echo one\necho two\n"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "one\ntwo\n");
}

#[test]
fn version_flag_prints_version_and_exits_zero() {
    let out = run(&["--version"]);
    assert_eq!(code(&out), 0);
    assert!(stdout(&out).starts_with("bashkit "), "{}", stdout(&out));
}

#[test]
fn help_flag_exits_zero_and_documents_c() {
    let out = run(&["--help"]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(text.contains("-c"), "{text}");
    assert!(text.contains("--timeout"), "{text}");
}

#[test]
fn unknown_flag_is_rejected() {
    let out = run(&["--not-a-flag", "-c", "echo hi"]);
    assert_ne!(code(&out), 0);
    assert!(
        stderr(&out).contains("unexpected argument"),
        "stderr: {}",
        stderr(&out)
    );
}

// ---------------------------------------------------------------------------
// Positional parameters
// ---------------------------------------------------------------------------

#[test]
fn trailing_args_become_positional_params() {
    // Bash semantics: after `-c 'script'` the first trailing argument is `$0`
    // and the rest are `$1`...
    let out = run(&[
        "-c",
        "echo \"0=$0 1=$1 2=$2 count=$#\"",
        "myname",
        "foo",
        "bar",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "0=myname 1=foo 2=bar count=2\n");
}

#[test]
fn dollar_zero_defaults_when_no_trailing_args() {
    let out = run(&["-c", "echo \"0=$0 count=$#\""]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "0=bash count=0\n");
}

#[test]
fn positional_params_preserve_arguments_with_spaces() {
    let out = run(&[
        "-c",
        "for a in \"$@\"; do echo \"[$a]\"; done",
        "n0",
        "sp ace",
        "b",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "[sp ace]\n[b]\n");
}

#[test]
fn script_mode_exposes_args_and_uses_the_path_as_dollar_zero() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("args.sh");
    std::fs::write(
        &script,
        "echo \"count=$# first=$1 all=$@\"\nbasename \"$0\"\n",
    )
    .unwrap();

    let out = run(&[script.to_str().unwrap(), "alpha", "beta"]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "count=2 first=alpha all=alpha beta\nargs.sh\n"
    );
}

#[test]
fn script_can_shift_and_reset_positional_params() {
    let out = run(&[
        "-c",
        "shift; echo \"$# $1\"; set -- z; echo \"$# $1 $0\"",
        "n0",
        "a",
        "b",
    ]);
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "1 b\n1 z n0\n");
}

// ---------------------------------------------------------------------------
// Stdin forwarding
// ---------------------------------------------------------------------------

#[test]
fn piped_stdin_reaches_the_script() {
    let out = run_with_stdin(&["-c", "cat"], "piped-in\nsecond\n");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "piped-in\nsecond\n");
}

#[test]
fn read_consumes_piped_stdin() {
    let out = run_with_stdin(
        &["-c", "read -r line; echo \"got=[$line]\""],
        "hello\nrest\n",
    );
    assert_eq!(stdout(&out), "got=[hello]\n", "stderr: {}", stderr(&out));
}

#[test]
fn piped_stdin_feeds_a_filter() {
    let out = run_with_stdin(&["-c", "grep -c line"], "one line\ntwo line\nnope\n");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "2");
}

#[test]
fn no_stdin_flag_suppresses_forwarding() {
    let out = run_with_stdin(&["--no-stdin", "-c", "cat"], "ignored\n");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "");
}

#[test]
fn an_inline_pipe_still_wins_over_host_stdin() {
    let out = run_with_stdin(&["-c", "echo inline | cat"], "outer\n");
    assert_eq!(stdout(&out), "inline\n", "stderr: {}", stderr(&out));
}

#[test]
fn stdin_is_consumed_even_when_the_script_ignores_it() {
    // L-CLI-002: stdin is read to EOF before execution rather than lazily, so
    // a script that never reads still drains a writer that finishes.
    let out = run_with_stdin(&["-c", "echo hi"], "unread\n");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "hi\n");
}

#[test]
fn empty_stdin_is_harmless() {
    let out = run_with_stdin(&["-c", "cat; echo done"], "");
    assert_eq!(code(&out), 0, "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "done\n");
}

#[test]
fn timeout_bounds_an_idle_open_stdin_pipe() {
    let mut child = cli()
        .args(["--timeout", "1", "-c", "echo unreachable"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bashkit");
    let open_stdin = child.stdin.take().expect("stdin piped");
    let deadline = Instant::now() + HANG;

    while child.try_wait().expect("poll bashkit").is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().expect("final poll bashkit").is_none() {
        child.kill().expect("kill hung bashkit");
        drop(open_stdin);
        let _ = child.wait();
        panic!("bashkit did not apply --timeout to the pre-execution stdin read");
    }

    drop(open_stdin);
    let out = child.wait_with_output().expect("collect bashkit output");
    assert_ne!(code(&out), 0);
    assert_eq!(stdout(&out), "");
    assert!(
        stderr(&out).contains("stdin read timed out"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn jq_recursive_filters_stop_without_host_abort_or_hang() {
    for filter in ["def f: f; f", "def f: (def g: f; g); f", "def f: 1 + f; f"] {
        let mut child = cli()
            .args([
                "--no-stdin",
                "--timeout",
                "1",
                "-c",
                &format!("jq -n '{filter}'"),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn bashkit");
        let deadline = Instant::now() + HANG;
        while child.try_wait().expect("poll bashkit").is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if child.try_wait().expect("final poll bashkit").is_none() {
            child.kill().expect("kill hung bashkit");
            let _ = child.wait();
            panic!("jq filter hung: {filter}");
        }
        let out = child.wait_with_output().expect("collect bashkit output");
        assert_ne!(code(&out), 0, "filter: {filter}");
        // A stalled runner reports the outer limit of the same deadline (#3227).
        assert!(
            ["jq: ", "execution timeout (1s)"]
                .iter()
                .any(|message| stderr(&out).contains(message)),
            "filter: {filter}; stderr: {}",
            stderr(&out)
        );
    }
}

#[cfg(unix)]
#[test]
fn jq_non_tail_recursion_is_bounded_on_a_two_mib_stack() {
    let mut child = Command::new("sh")
        .args([
            "-c",
            "ulimit -s 2048; exec \"$1\" --no-stdin --timeout 1 -c \"$2\"",
            "sh",
            BIN,
            "jq -n 'def f: 1 + f; f'",
        ])
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bashkit with small stack");
    let deadline = Instant::now() + HANG;
    while child.try_wait().expect("poll bashkit").is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if child.try_wait().expect("final poll bashkit").is_none() {
        child.kill().expect("kill hung bashkit");
        let _ = child.wait();
        panic!("non-tail jq recursion hung on a 2 MiB stack");
    }
    let out = child.wait_with_output().expect("collect bashkit output");
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stderr(&out).contains("recursion limit (2000) exceeded"));
}

#[test]
fn jq_math_error_on_shared_tree_stays_bounded() {
    // Exact filter from the security finding: `reduce` over `range(0; 40)`
    // builds a shared structure whose naive error dump would expand ~2^40
    // elements. The preview budget must bound both allocation and traversal.
    // Fail-closed harness: concurrent capped drains on both pipes, one
    // shared absolute deadline, owned kill/reap, truthful flags. Raw jq
    // exits 5 on runtime errors; the harness itself exits 0. The child runs
    // on the default main-thread stack (deep-call discipline is covered by
    // the two_mib_stack tests); elapsed/RSS readback is asserted below.
    let run = run_bounded_child(
        &[
            BIN,
            "--no-stdin",
            "--timeout",
            "10",
            "-c",
            "jq -n 'reduce range(0; 40) as $i (1; [., .]) | . + 1'",
        ],
        &JQ_PREVIEW_LIMITS,
    );
    assert!(
        !run.timed_out,
        "preview exceeded {}ms wall",
        run.elapsed.as_millis()
    );
    assert!(
        !run.cleanup_failed && !run.incomplete_readers && !run.read_error && !run.oversized,
        "harness flags fired: cleanup_failed={} incomplete_readers={} read_error={} oversized={}",
        run.cleanup_failed,
        run.incomplete_readers,
        run.read_error,
        run.oversized
    );
    assert!(!run.signaled, "child died by signal");
    assert_eq!(
        run.exit_code,
        Some(5),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&run.stdout)
    );
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(
        err.len() < 1024,
        "math error on shared tree leaked {} bytes",
        err.len()
    );
    assert!(err.contains("cannot be added"), "stderr: {err}");
    assert!(
        err.contains("..."),
        "shared-tree preview should truncate: {err}"
    );
    assert!(
        run.elapsed < Duration::from_secs(JQ_PREVIEW_LIMITS.exec_secs),
        "effective CPU/wall readback: {}ms exceeds exec budget",
        run.elapsed.as_millis()
    );
    #[cfg(unix)]
    {
        let rss = run.max_rss_kb.unwrap_or(u64::MAX);
        assert!(
            rss < 512 * 1024,
            "peak child RSS {rss} KiB exceeds 512 MiB bound"
        );
    }
}

#[test]
fn shell_recovers_after_huge_operand_math_error() {
    // True same-session recovery through the bounded harness: one shell hits
    // a truncated huge-operand math error, then the SAME session runs on.
    let run = run_bounded_child(
        &[
            BIN,
            "--no-stdin",
            "-c",
            "jq -n 'try ([range(0;200000)] + 1) catch .'; echo RECOVERED",
        ],
        &JQ_PREVIEW_LIMITS,
    );
    assert!(
        !run.timed_out,
        "session exceeded {}ms wall",
        run.elapsed.as_millis()
    );
    assert!(
        !run.cleanup_failed && !run.incomplete_readers && !run.read_error && !run.oversized,
        "harness flags fired: cleanup_failed={} incomplete_readers={} read_error={} oversized={}",
        run.cleanup_failed,
        run.incomplete_readers,
        run.read_error,
        run.oversized
    );
    assert_eq!(
        run.exit_code,
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let body = String::from_utf8_lossy(&run.stdout);
    assert!(
        body.len() < 1024,
        "in-session math error leaked {} bytes",
        body.len()
    );
    assert!(
        body.contains("..."),
        "huge operand preview should truncate: {body}"
    );
    assert!(
        body.ends_with(
            "RECOVERED
"
        ),
        "session did not continue: {body}"
    );
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

#[test]
fn output_produced_before_an_abort_is_kept() {
    // Streaming writes each chunk through as it is produced, so a run killed
    // by a resource limit keeps what it already printed.
    let out = run(&["--timeout", "1", "-c", "echo early-output; sleep 30"]);
    assert_ne!(code(&out), 0);
    assert_eq!(stdout(&out), "early-output\n");
    assert!(
        stderr(&out).contains("execution timeout"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn output_before_a_limit_abort_is_kept() {
    let out = run(&[
        "--max-commands",
        "2",
        "-c",
        "echo one; echo two; echo three; echo four",
    ]);
    assert_ne!(code(&out), 0);
    assert!(
        stdout(&out).starts_with("one\n"),
        "stdout: {:?}",
        stdout(&out)
    );
}

#[test]
fn stdout_is_capped_at_the_default_limit() {
    let chunk = "x".repeat(1_000);
    let script = format!("for i in $(seq 1 1100); do printf '{chunk}'; done");
    let out = run(&["-c", &script]);
    assert_eq!(code(&out), 0);
    assert_eq!(out.stdout.len(), 1_048_576);
}

#[test]
fn streamed_output_is_not_printed_twice() {
    let out = run(&["-c", "echo once; echo twice >&2"]);
    assert_eq!(stdout(&out), "once\n");
    assert_eq!(stderr(&out), "twice\n");
}

#[cfg(feature = "realfs")]
#[test]
fn output_without_a_newline_arrives_before_the_script_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let mount = format!("{}:/gate", dir.path().display());
    // Through `cli()`: it carries the backtrace scrub and the coverage
    // profile redirect every spawn of this binary needs.
    let mut child = cli()
        .args([
            "--no-stdin",
            "--timeout",
            "5",
            "--mount-ro",
            &mount,
            "-c",
            "printf first; while [ ! -e /gate/release ]; do sleep 0.01; done; printf last",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut first = [0; 5];
        let read = stdout.read_exact(&mut first);
        let _ = tx.send(read.map(|()| first));
        let mut rest = Vec::new();
        stdout.read_to_end(&mut rest).unwrap();
        rest
    });
    let first = rx.recv_timeout(Duration::from_secs(2));
    let still_running = child.try_wait().unwrap().is_none();
    // Always release the producer, including a failed first-output check.
    std::fs::write(dir.path().join("release"), b"").unwrap();
    let status = child.wait().unwrap();
    let rest = reader.join().unwrap();
    assert_eq!(first.unwrap().unwrap(), *b"first");
    assert!(still_running);
    assert!(status.success());
    assert_eq!(rest, b"last");
}
