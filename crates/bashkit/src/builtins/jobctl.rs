//! Job control and process builtins over the virtual job table:
//! `kill`, `jobs`, `disown`, `bg`, `fg`, `ps`, `pgrep`, `pkill`.
//!
//! Decisions:
//! - The process table is the shell (`$$` = 1, command `bash`) plus its
//!   background jobs (virtual PIDs from `interpreter/jobs.rs`). Nothing is
//!   read from the host (TM-INF-014).
//! - `kill` delivers a signal by dropping the job's future; the job's status
//!   becomes 128 + signal. Signals to the shell itself (`kill $$`) and
//!   `-0` probes succeed without effect.
//! - Jobs never stop, so `bg` is a no-op on a running job and `fg` waits for
//!   it (printing its command first, as bash does).

use crate::shared_sort::SharedSort as _;
use async_trait::async_trait;

use super::{Builtin, BuiltinSideEffect, Context};
use crate::error::Result;
use crate::interpreter::{ExecResult, JobInfo, JobState, SHELL_PID};

const SIGNALS: &[(&str, i32)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("BUS", 7),
    ("FPE", 8),
    ("KILL", 9),
    ("USR1", 10),
    ("SEGV", 11),
    ("USR2", 12),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("STKFLT", 16),
    ("CHLD", 17),
    ("CONT", 18),
    ("STOP", 19),
    ("TSTP", 20),
    ("TTIN", 21),
    ("TTOU", 22),
    ("URG", 23),
    ("XCPU", 24),
    ("XFSZ", 25),
    ("VTALRM", 26),
    ("PROF", 27),
    ("WINCH", 28),
    ("IO", 29),
    ("PWR", 30),
    ("SYS", 31),
];

/// Signal number for `9`, `KILL`, `SIGKILL`, `kill` (case-insensitive).
pub(super) fn parse_signal(spec: &str) -> Option<i32> {
    if let Ok(n) = spec.parse::<i32>() {
        return (0..=64).contains(&n).then_some(n);
    }
    let upper = spec.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    SIGNALS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

pub(crate) fn signal_name(n: i32) -> Option<&'static str> {
    SIGNALS.iter().find(|(_, v)| *v == n).map(|(name, _)| *name)
}

/// The `kill` builtin.
pub struct Kill;

#[async_trait]
impl Builtin for Kill {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: kill [-s SIGNAL | -SIGNAL] PID|%JOB...\n       kill -l [SIGNAL]\nSend a signal to a job.\n\n  -s SIGNAL\tspecify the signal to send\n  -n NUM\tspecify the signal number\n  -l, -L\tlist signal names\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("kill (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let mut signal = 15;
        let mut targets: Vec<&str> = Vec::new();
        let mut args = ctx.args.iter().peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-l" | "-L" => {
                    // `kill -l 143 15` → names, `kill -l USR1` → number,
                    // `0` is EXIT; bare → list. A bad one fails the status
                    // but the others still print.
                    if args.peek().is_some() {
                        let mut out = String::new();
                        let mut err = String::new();
                        for v in args.by_ref() {
                            if let Ok(n) = v.parse::<i32>() {
                                let n = if n > 128 { n - 128 } else { n };
                                let name = if n == 0 { Some("EXIT") } else { signal_name(n) };
                                if let Some(name) = name {
                                    out.push_str(name);
                                    out.push('\n');
                                    continue;
                                }
                            } else if let Some(n) = parse_signal(v).filter(|n| *n != 0) {
                                out.push_str(&format!("{n}\n"));
                                continue;
                            }
                            err.push_str(&format!(
                                "bash: kill: {v}: invalid signal specification\n"
                            ));
                        }
                        let code = i32::from(!err.is_empty());
                        let mut result = ExecResult::ok(out);
                        result.stderr = err.into();
                        result.exit_code = code;
                        return Ok(result);
                    }
                    let list: Vec<String> = SIGNALS
                        .iter()
                        .map(|(n, v)| format!("{v:2}) SIG{n}"))
                        .collect();
                    return Ok(ExecResult::ok(format!("{}\n", list.join("\n"))));
                }
                "-s" | "-n" => {
                    let Some(spec) = args.next() else {
                        return Ok(ExecResult::err(
                            format!("bash: kill: {arg}: option requires an argument\n"),
                            2,
                        ));
                    };
                    match parse_signal(spec) {
                        Some(n) => signal = n,
                        None => {
                            return Ok(ExecResult::err(
                                format!("bash: kill: {spec}: invalid signal specification\n"),
                                1,
                            ));
                        }
                    }
                }
                "--" => targets.extend(args.by_ref().map(String::as_str)),
                a if a.starts_with('-') && targets.is_empty() && a.len() > 1 => {
                    match parse_signal(&a[1..]) {
                        Some(n) => signal = n,
                        None => {
                            return Ok(ExecResult::err(
                                format!("bash: kill: {}: invalid signal specification\n", &a[1..]),
                                1,
                            ));
                        }
                    }
                }
                a => targets.push(a),
            }
        }

        if targets.is_empty() {
            return Ok(ExecResult::err(
                "kill: usage: kill [-s sigspec | -n signum | -sigspec] pid | jobspec ... or kill -l [sigspec]\n",
                2,
            ));
        }

        let mut stderr = String::new();
        let mut exit_code = 0;
        let mut side_effects = Vec::new();
        for target in targets {
            let own_pids = ctx
                .shell
                .as_ref()
                .map_or([SHELL_PID; 3], |s| [SHELL_PID, s.shell_pid, s.bashpid]);
            if target
                .parse::<u32>()
                .is_ok_and(|pid| pid != 0 && own_pids.contains(&pid))
            {
                // `kill -SIG $$`: the interpreter runs the trap, or ends the
                // script with 128 + signal. `-0` only tests for the process.
                if signal != 0 {
                    side_effects.push(BuiltinSideEffect::SignalSelf(signal));
                }
                continue;
            }
            let resolved = ctx.shell.as_ref().and_then(|shell| {
                let jobs = shell.jobs();
                let mut table = jobs.lock();
                let id = table.resolve(target)?;
                let running = table
                    .list_all()
                    .iter()
                    .any(|j| j.pid as usize == id && j.state == JobState::Running)
                    || table.substitution_runs(target);
                if signal != 0 && running {
                    table.kill(id, signal);
                }
                Some(running)
            });
            match resolved {
                Some(true) => {}
                // Finished but not reaped: bash reports no such process.
                Some(false) | None => {
                    exit_code = 1;
                    if target.starts_with('%') && resolved.is_none() {
                        stderr.push_str(&format!("bash: kill: {target}: no such job\n"));
                    } else if target.parse::<u32>().is_ok() {
                        stderr.push_str(&format!("bash: kill: ({target}) - No such process\n"));
                    } else if resolved.is_none() {
                        stderr.push_str(&format!(
                            "bash: kill: {target}: arguments must be process or job IDs\n"
                        ));
                    } else {
                        stderr.push_str(&format!("bash: kill: {target}: no such job\n"));
                    }
                }
            }
        }
        Ok(ExecResult {
            stderr: stderr.into(),
            exit_code,
            side_effects,
            ..Default::default()
        })
    }
}

fn job_marker(idx: usize, len: usize) -> char {
    if idx + 1 == len {
        '+'
    } else if idx + 2 == len {
        '-'
    } else {
        ' '
    }
}

fn state_text(state: &JobState) -> String {
    match state {
        JobState::Running => "Running".to_string(),
        JobState::Done(0) => "Done".to_string(),
        JobState::Done(c) if *c > 128 => match signal_name(c - 128) {
            Some("TERM") => "Terminated".to_string(),
            Some("KILL") => "Killed".to_string(),
            Some("INT") => "Interrupt".to_string(),
            Some(name) => name.to_string(),
            None => format!("Exit {c}"),
        },
        JobState::Done(c) => format!("Exit {c}"),
    }
}

/// The `jobs` builtin: `jobs [-l|-p|-r|-s] [JOBSPEC...]`.
pub struct Jobs;

#[async_trait]
impl Builtin for Jobs {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let Some(shell) = ctx.shell.as_ref() else {
            return Ok(ExecResult::ok(String::new()));
        };
        let (mut long, mut pids_only, mut running_only, mut stopped_only) =
            (false, false, false, false);
        let mut specs = Vec::new();
        for arg in ctx.args {
            match arg.as_str() {
                "-l" => long = true,
                "-p" => pids_only = true,
                "-r" => running_only = true,
                "-s" => stopped_only = true,
                "-n" => {}
                a if a.starts_with('-') => {
                    return Ok(ExecResult::err(
                        format!(
                            "bash: jobs: {a}: invalid option\njobs: usage: jobs [-lnprs] [jobspec ...]\n"
                        ),
                        2,
                    ));
                }
                a => specs.push(a.to_string()),
            }
        }
        let jobs = shell.jobs();
        let table = jobs.lock();
        // Non-interactive bash forgets finished jobs, so `jobs` lists only
        // running ones (by job number); `+` is the newest, `-` the one before.
        let mut running: Vec<JobInfo> = table
            .list()
            .into_iter()
            .filter(|j| j.state == JobState::Running)
            .collect();
        running.shared_sort_by_key(|j| j.number);
        let selected: Vec<usize> = if specs.is_empty() {
            (0..running.len()).collect()
        } else {
            let mut out = Vec::new();
            for spec in &specs {
                let pos = table
                    .resolve(spec)
                    .and_then(|id| running.iter().position(|j| j.pid as usize == id));
                match pos {
                    Some(pos) => out.push(pos),
                    None => {
                        return Ok(ExecResult::err(
                            format!("bash: jobs: {spec}: no such job\n"),
                            1,
                        ));
                    }
                }
            }
            out
        };
        let mut output = String::new();
        for pos in selected {
            let job = &running[pos];
            if stopped_only {
                continue;
            }
            let _ = running_only;
            if pids_only {
                output.push_str(&format!("{}\n", job.pid));
                continue;
            }
            let marker = job_marker(pos, running.len());
            let state = format!("{:<24}", state_text(&job.state));
            if long {
                output.push_str(&format!(
                    "[{}]{} {} {}{} &\n",
                    job.number, marker, job.pid, state, job.command
                ));
            } else {
                output.push_str(&format!(
                    "[{}]{}  {}{} &\n",
                    job.number, marker, state, job.command
                ));
            }
        }
        Ok(ExecResult::ok(output))
    }
}

/// The `disown` builtin: forget jobs (`-a` all, default current).
pub struct Disown;

#[async_trait]
impl Builtin for Disown {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let Some(shell) = ctx.shell.as_ref() else {
            return Ok(ExecResult::ok(String::new()));
        };
        let jobs = shell.jobs();
        let mut table = jobs.lock();
        let mut specs: Vec<&str> = Vec::new();
        let mut all = false;
        for arg in ctx.args {
            match arg.as_str() {
                "-a" => all = true,
                "-h" | "-r" => {}
                a => specs.push(a),
            }
        }
        if all {
            for id in table.ids() {
                table.disown(id);
            }
            return Ok(ExecResult::ok(String::new()));
        }
        let current = specs.is_empty();
        if current {
            specs.push("%+");
        }
        for spec in specs {
            // The current job may have ended already.
            let last_ended = || table.ids().last().copied().filter(|_| spec == "%+");
            match table.resolve(spec).or_else(last_ended) {
                Some(id) => {
                    table.disown(id);
                }
                None => {
                    let name = if current { "current" } else { spec };
                    return Ok(ExecResult::err(
                        format!("bash: disown: {name}: no such job\n"),
                        1,
                    ));
                }
            }
        }
        Ok(ExecResult::ok(String::new()))
    }
}

/// The `bg` builtin. Jobs never stop, so a running job is left as is.
pub struct Bg;

#[async_trait]
impl Builtin for Bg {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let Some(shell) = ctx.shell.as_ref() else {
            return Ok(ExecResult::err("bash: bg: no job control\n", 1));
        };
        let jobs = shell.jobs();
        let table = jobs.lock();
        let spec = ctx.args.first().map(String::as_str).unwrap_or("%+");
        let Some(id) = table.resolve(spec) else {
            let name = if ctx.args.is_empty() { "current" } else { spec };
            return Ok(ExecResult::err(
                format!("bash: bg: {name}: no such job\n"),
                1,
            ));
        };
        let info = table.list().into_iter().find(|j| j.pid as usize == id);
        match info {
            Some(j) if j.state == JobState::Running => Ok(ExecResult::err(
                format!("bash: bg: job {} already in background\n", j.number),
                0,
            )),
            _ => Ok(ExecResult::err(
                format!("bash: bg: job has terminated\n[{id}]+  Done\n"),
                1,
            )),
        }
    }
}

/// The `fg` builtin: wait for a job, printing its command first.
pub struct Fg;

#[async_trait]
impl Builtin for Fg {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let Some(shell) = ctx.shell.as_ref() else {
            return Ok(ExecResult::err("bash: fg: no job control\n", 1));
        };
        let jobs = shell.jobs();
        let spec = ctx.args.first().map(String::as_str).unwrap_or("%+");
        let found = {
            let table = jobs.lock();
            table.resolve(spec).and_then(|id| {
                table
                    .list()
                    .into_iter()
                    .find(|j| j.pid as usize == id)
                    .map(|j| (id, j.command))
            })
        };
        let Some((id, command)) = found else {
            let name = if ctx.args.is_empty() { "current" } else { spec };
            return Ok(ExecResult::err(
                format!("bash: fg: {name}: no such job\n"),
                1,
            ));
        };
        let result = jobs
            .wait_until(|t| {
                t.reap(id)
                    .map(Some)
                    .or_else(|| (!t.contains(id)).then_some(None))
            })
            .await;
        let mut out = crate::StreamData::from(format!("{command}\n"));
        let (stderr, code) = match result {
            Some(r) => {
                out.append(&r.stdout);
                (r.stderr, r.exit_code)
            }
            None => (crate::StreamData::new(), 0),
        };
        Ok(ExecResult {
            stdout: out,
            stderr,
            exit_code: code,
            ..Default::default()
        })
    }
}

/// Process table rows: the shell itself, then each job.
fn process_rows(ctx: &Context<'_>) -> Vec<(u32, String, String)> {
    let mut rows = vec![(SHELL_PID, "bash".to_string(), "bash".to_string())];
    if let Some(shell) = ctx.shell.as_ref() {
        if shell.shell_pid != SHELL_PID {
            rows.push((shell.shell_pid, "bash".to_string(), "bash".to_string()));
        }
        for job in shell.jobs().lock().list_all() {
            if job.state == JobState::Running {
                let name = job
                    .command
                    .split_whitespace()
                    .next()
                    .unwrap_or("bash")
                    .to_string();
                rows.push((job.pid, name, job.command));
            }
        }
    }
    rows
}

fn user_name(ctx: &Context<'_>) -> String {
    ctx.variables
        .get("USER")
        .or_else(|| ctx.env.get("USER"))
        .cloned()
        .unwrap_or_else(|| super::DEFAULT_USERNAME.to_string())
}

/// The `ps` builtin over the virtual process table.
///
/// Formats: default (`PID TTY TIME CMD`), `-f`/`-ef` (full), `aux` (BSD
/// user format), `-o pid=` / `-o pid,comm` (subset of keywords).
pub struct Ps;

/// Keywords of `-o` that the process table has no value for: they print `-`.
const PS_NO_VALUE: &[&str] = &[
    "%cpu",
    "%mem",
    "blocked",
    "bsdstart",
    "c",
    "caught",
    "class",
    "cls",
    "cp",
    "cputime",
    "cputimes",
    "drs",
    "egid",
    "egroup",
    "etime",
    "etimes",
    "f",
    "fgid",
    "fgroup",
    "flag",
    "flags",
    "fsgid",
    "fsgroup",
    "gid",
    "group",
    "ignored",
    "lstart",
    "lwp",
    "maj_flt",
    "majflt",
    "min_flt",
    "minflt",
    "ni",
    "nice",
    "nlwp",
    "nwchan",
    "pcpu",
    "pending",
    "pgid",
    "pgrp",
    "pmem",
    "policy",
    "pri",
    "psr",
    "rgid",
    "rgroup",
    "rss",
    "rssize",
    "rsz",
    "rtprio",
    "sess",
    "session",
    "sid",
    "sig",
    "sig_block",
    "sig_catch",
    "sig_ignore",
    "sig_pend",
    "sigcatch",
    "sigignore",
    "sigmask",
    "size",
    "spid",
    "start",
    "start_time",
    "stackp",
    "stime",
    "sz",
    "tgid",
    "thcount",
    "tid",
    "tpgid",
    "trs",
    "vsize",
    "vsz",
    "wchan",
];

/// What `ps` was asked for.
#[derive(Default)]
struct PsArgs {
    full: bool,
    bsd_user: bool,
    no_header: bool,
    /// Keyword and header.
    columns: Option<Vec<(String, String)>>,
    /// Whether the processes were named: then none found is status 1.
    selects: bool,
    pids: Vec<u32>,
    ppids: Vec<u32>,
    names: Vec<String>,
    users: Vec<String>,
    /// Keyword, and whether to reverse.
    sort: Vec<(String, bool)>,
}

struct PsRow<'a> {
    pid: u32,
    name: &'a str,
    command: &'a str,
    user: &'a str,
}

impl PsRow<'_> {
    fn ppid(&self) -> u32 {
        if self.pid == SHELL_PID { 0 } else { SHELL_PID }
    }

    fn field(&self, keyword: &str) -> Option<String> {
        Some(match keyword {
            "pid" => self.pid.to_string(),
            "ppid" => self.ppid().to_string(),
            "comm" | "ucmd" | "ucomm" => self.name.to_string(),
            "args" | "cmd" | "command" => self.command.to_string(),
            "user" | "uname" | "euser" | "ruser" => self.user.to_string(),
            "uid" | "euid" | "ruid" => "1000".to_string(),
            "stat" | "state" | "s" => "S".to_string(),
            "tty" | "tt" | "tname" => "pts/0".to_string(),
            "time" => "00:00:00".to_string(),
            _ if PS_NO_VALUE.contains(&keyword) => "-".to_string(),
            _ => return None,
        })
    }
}

/// Words of a list option: `1,2` or `1 2`.
fn ps_list(list: &str) -> impl Iterator<Item = &str> {
    list.split([',', ' ']).filter(|word| !word.is_empty())
}

impl PsArgs {
    fn parse(args: &[String]) -> std::result::Result<Self, String> {
        let mut parsed = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if let Some(long) = arg.strip_prefix("--").filter(|long| !long.is_empty()) {
                parsed.long(long, &mut args)?;
            } else if let Some(letters) = arg.strip_prefix('-') {
                let mut rest = args.clone();
                match parsed.cluster(letters, true, &mut rest) {
                    Ok(()) => args = rest,
                    // `ps -ax` and `ps -aux`: procps reads them without `-`.
                    Err(_) if letters.bytes().all(|b| b"axuw".contains(&b)) => {
                        parsed.cluster(letters, false, &mut args)?;
                    }
                    Err(error) => return Err(error),
                }
            } else if arg.starts_with(|c: char| c.is_ascii_digit()) {
                parsed.pids(arg)?;
            } else {
                parsed.cluster(arg, false, &mut args)?;
            }
        }
        Ok(parsed)
    }

    fn pids(&mut self, list: &str) -> std::result::Result<(), String> {
        self.selects = true;
        for word in ps_list(list) {
            let pid = word
                .parse()
                .map_err(|_| "error: process ID list syntax error".to_string())?;
            self.pids.push(pid);
        }
        Ok(())
    }

    fn format(&mut self, spec: &str) {
        let columns = self.columns.get_or_insert_with(Vec::new);
        for word in ps_list(spec) {
            let (keyword, header) = match word.split_once('=') {
                Some((keyword, header)) => (keyword, header.to_string()),
                None => (word, word.to_ascii_uppercase()),
            };
            columns.push((keyword.to_string(), header));
        }
    }

    /// Letters of one argument, with (`unix`) or without a `-`.
    fn cluster(
        &mut self,
        letters: &str,
        unix: bool,
        args: &mut std::slice::Iter<'_, String>,
    ) -> std::result::Result<(), String> {
        for (i, letter) in letters.char_indices() {
            let rest = &letters[i + letter.len_utf8()..];
            let mut value = |what: &str| match rest {
                "" => args.next().map(String::as_str).ok_or_else(|| {
                    format!(
                        "error: {what} must follow {}{letter}",
                        if unix { "-" } else { "" }
                    )
                }),
                attached => Ok(attached),
            };
            match letter {
                'o' => {
                    let spec = value("format specification")?;
                    self.format(spec);
                    return Ok(());
                }
                'p' => {
                    let list = value("list of process IDs")?;
                    return self.pids(list);
                }
                'C' if unix => {
                    let list = value("list of command names")?;
                    self.selects = true;
                    self.names.extend(ps_list(list).map(str::to_string));
                    return Ok(());
                }
                'u' | 'U' if unix => {
                    let list = value("list of users")?;
                    self.selects = true;
                    self.users.extend(ps_list(list).map(str::to_string));
                    return Ok(());
                }
                'f' if unix => self.full = true,
                'u' => self.bsd_user = true,
                'h' if !unix => self.no_header = true,
                // Every process is listed anyway, and lines are not cut.
                'A' | 'a' | 'd' | 'e' | 'H' | 'w' | 'y' if unix => {}
                'a' | 'c' | 'e' | 'f' | 'r' | 'w' | 'x' if !unix => {}
                'F' | 'G' | 'L' | 'M' | 'N' | 'O' | 'T' | 'Z' | 'c' | 'g' | 'j' | 'l' | 'm'
                | 'n' | 'q' | 's' | 't'
                    if unix =>
                {
                    return Err(format!("ps: -{letter}: option not supported by bashkit"));
                }
                'H' | 'L' | 'M' | 'O' | 'S' | 'T' | 'U' | 'X' | 'Z' | 'j' | 'k' | 'l' | 'm'
                | 'n' | 'q' | 's' | 't' | 'v'
                    if !unix =>
                {
                    return Err(format!("ps: {letter}: option not supported by bashkit"));
                }
                _ if unix => return Err("error: unsupported SysV option".to_string()),
                _ => return Err("error: unsupported option (BSD syntax)".to_string()),
            }
        }
        Ok(())
    }

    fn long(
        &mut self,
        long: &str,
        args: &mut std::slice::Iter<'_, String>,
    ) -> std::result::Result<(), String> {
        let (name, attached) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        let mut value = |what: &str| {
            attached
                .or_else(|| args.next().map(String::as_str))
                .ok_or_else(|| format!("error: {what} must follow --{name}"))
        };
        match name {
            "no-headers" | "no-heading" | "noheader" | "noheaders" | "noheading" => {
                self.no_header = true;
            }
            "headers" | "heading" | "forest" | "cumulative" => {}
            "format" => {
                let spec = value("format specification")?;
                self.format(spec);
            }
            "pid" => {
                let list = value("list of process IDs")?;
                self.pids(list)?;
            }
            "ppid" => {
                let list = value("list of process IDs")?;
                self.selects = true;
                for word in ps_list(list) {
                    let pid = word
                        .parse()
                        .map_err(|_| "error: process ID list syntax error".to_string())?;
                    self.ppids.push(pid);
                }
            }
            "user" | "User" => {
                let list = value("list of users")?;
                self.selects = true;
                self.users.extend(ps_list(list).map(str::to_string));
            }
            "sort" => {
                let list = value("sort specification")?;
                for word in ps_list(list) {
                    let keyword = word.trim_start_matches(['+', '-']);
                    self.sort.push((keyword.to_string(), word.starts_with('-')));
                }
            }
            "cols" | "columns" | "width" | "rows" | "lines" => {
                value("number")?;
            }
            "context" | "deselect" | "group" | "Group" | "quick-pid" | "sid" | "tty" => {
                return Err(format!("ps: --{name}: option not supported by bashkit"));
            }
            _ => return Err("error: unknown gnu long option".to_string()),
        }
        Ok(())
    }
}

#[async_trait]
impl Builtin for Ps {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: ps [options]\nList the shell and its background jobs.\n\n  -A, -e, -a, -d, a, x\tall processes (always the case)\n  -C NAMES\tby command name\n  -p, --pid PIDS\tby process ID\n      --ppid PIDS\tby parent process ID\n  -u, -U USERS\tby user\n  -f\t\tfull format\n  u\t\tuser format\n  -o FORMAT\tcolumns to print, as pid,comm or pid=\n      --no-headers, h\tprint no header line\n      --sort KEYS\tsort by columns, with - in reverse\n      --help\tdisplay this help and exit\n      --version\toutput version information and exit\n",
            Some("ps (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let user = user_name(&ctx);
        let table = process_rows(&ctx);
        let mut rows: Vec<PsRow<'_>> = table
            .iter()
            .map(|(pid, name, command)| PsRow {
                pid: *pid,
                name,
                command,
                user: &user,
            })
            .collect();
        let known = |keyword: &str| rows.first().is_some_and(|row| row.field(keyword).is_some());
        let is_user = |word: &str| word == user || word == "1000";
        let parsed = PsArgs::parse(ctx.args).and_then(|args| {
            let mut columns = args.columns.iter().flatten();
            if let Some((bad, _)) = columns.find(|(keyword, _)| !known(keyword)) {
                Err(format!(
                    "error: unknown user-defined format specifier \"{bad}\""
                ))
            } else if args.sort.iter().any(|(keyword, _)| !known(keyword)) {
                Err("error: unknown sort specifier".to_string())
            } else if args
                .users
                .iter()
                .any(|word| !is_user(word) && word.parse::<u32>().is_err() && word != "root")
            {
                Err("error: user name does not exist".to_string())
            } else {
                Ok(args)
            }
        });
        let args = match parsed {
            Ok(args) => args,
            Err(error) => {
                return Ok(ExecResult::err(
                    format!(
                        "{error}\n\nUsage:\n ps [options]\n\n Try 'ps --help' for more information.\n"
                    ),
                    1,
                ));
            }
        };
        if args.selects {
            let everyone = args.users.iter().any(|word| is_user(word));
            rows.retain(|row| {
                everyone
                    || args.pids.contains(&row.pid)
                    || args.ppids.contains(&row.ppid())
                    || args.names.iter().any(|name| name == row.name)
            });
        }
        for (keyword, reverse) in args.sort.iter().rev() {
            rows.sort_by(|a, b| {
                let order = match (a.field(keyword), b.field(keyword)) {
                    (Some(a), Some(b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(a), Ok(b)) => a.cmp(&b),
                        _ => a.cmp(&b),
                    },
                    _ => std::cmp::Ordering::Equal,
                };
                if *reverse { order.reverse() } else { order }
            });
        }
        let mut out = String::new();
        let mut header = |line: &str| {
            if !args.no_header {
                out.push_str(line);
                out.push('\n');
            }
        };
        if let Some(columns) = &args.columns {
            let names: Vec<&str> = columns.iter().map(|(_, header)| header.as_str()).collect();
            if names.iter().any(|name| !name.is_empty()) {
                header(&names.join(" "));
            }
            for row in &rows {
                let fields: Vec<String> = columns
                    .iter()
                    .filter_map(|(keyword, _)| row.field(keyword))
                    .collect();
                out.push_str(&format!("{}\n", fields.join(" ")));
            }
        } else if args.bsd_user {
            header("USER         PID %CPU %MEM    VSZ   RSS TTY      STAT START   TIME COMMAND");
            for row in &rows {
                out.push_str(&format!(
                    "{:<8} {:>7}  0.0  0.0      0     0 pts/0    S    00:00   0:00 {}\n",
                    row.user, row.pid, row.command
                ));
            }
        } else if args.full {
            header("UID          PID    PPID  C STIME TTY          TIME CMD");
            for row in &rows {
                out.push_str(&format!(
                    "{:<8} {:>7} {:>7}  0 00:00 pts/0    00:00:00 {}\n",
                    row.user,
                    row.pid,
                    row.ppid(),
                    row.command
                ));
            }
        } else {
            header("    PID TTY          TIME CMD");
            for row in &rows {
                out.push_str(&format!("{:>7} pts/0    00:00:00 {}\n", row.pid, row.name));
            }
        }
        // As in procps, processes that were asked for and not found are a
        // failure without a message.
        Ok(ExecResult::with_code(out, i32::from(rows.is_empty())))
    }
}

/// `pgrep` and `pkill` (selected by `kill_signal`): match jobs by command
/// name (or full command line with `-f`) against a regex.
#[derive(Default)]
pub struct Pgrep {
    kill: bool,
}

impl Pgrep {
    /// `pgrep`.
    pub fn new() -> Self {
        Self { kill: false }
    }

    /// `pkill`.
    pub fn pkill() -> Self {
        Self { kill: true }
    }
}

#[async_trait]
impl Builtin for Pgrep {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let tool = if self.kill { "pkill" } else { "pgrep" };
        let mut full = false;
        let mut list_name = false;
        let mut list_full = false;
        let mut count = false;
        let mut exact = false;
        let mut signal = 15;
        let mut pattern: Option<&str> = None;
        for arg in ctx.args {
            match arg.as_str() {
                "-f" | "--full" => full = true,
                "-l" | "--list-name" => list_name = true,
                "-a" | "--list-full" => list_full = true,
                "-c" | "--count" => count = true,
                "-x" | "--exact" => exact = true,
                a if self.kill && a.starts_with('-') && parse_signal(&a[1..]).is_some() => {
                    signal = parse_signal(&a[1..]).unwrap_or(15);
                }
                a if a.starts_with('-') => {
                    return Ok(ExecResult::err(
                        format!(
                            "{tool}: invalid option -- '{}'\n",
                            a.trim_start_matches('-')
                        ),
                        2,
                    ));
                }
                a => pattern = Some(a),
            }
        }
        let Some(pattern) = pattern else {
            return Ok(ExecResult::err(
                format!("{tool}: no matching criteria specified\n"),
                2,
            ));
        };
        let re = match regex::Regex::new(&if exact {
            format!("^(?:{pattern})$")
        } else {
            pattern.to_string()
        }) {
            Ok(re) => re,
            Err(_) => {
                return Ok(ExecResult::err(
                    format!("{tool}: invalid regular expression\n"),
                    2,
                ));
            }
        };
        let matches: Vec<(u32, String, String)> = process_rows(&ctx)
            .into_iter()
            .filter(|(_, name, cmd)| re.is_match(if full { cmd } else { name }))
            .collect();
        if self.kill
            && let Some(shell) = ctx.shell.as_ref()
        {
            let jobs = shell.jobs();
            let mut table = jobs.lock();
            for (pid, ..) in &matches {
                if *pid != SHELL_PID
                    && let Some(id) = table.resolve(&pid.to_string())
                {
                    table.kill(id, signal);
                }
            }
        }
        let code = if matches.is_empty() { 1 } else { 0 };
        if count {
            return Ok(ExecResult::with_code(format!("{}\n", matches.len()), code));
        }
        if self.kill {
            return Ok(ExecResult::with_code(String::new(), code));
        }
        let mut out = String::new();
        for (pid, name, cmd) in &matches {
            if list_full {
                out.push_str(&format!("{pid} {cmd}\n"));
            } else if list_name {
                out.push_str(&format!("{pid} {name}\n"));
            } else {
                out.push_str(&format!("{pid}\n"));
            }
        }
        Ok(ExecResult::with_code(out, code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_parse() {
        assert_eq!(parse_signal("9"), Some(9));
        assert_eq!(parse_signal("KILL"), Some(9));
        assert_eq!(parse_signal("sigterm"), Some(15));
        assert_eq!(parse_signal("BOGUS"), None);
        assert_eq!(signal_name(15), Some("TERM"));
    }

    #[test]
    fn job_states_render_like_bash() {
        assert_eq!(state_text(&JobState::Done(0)), "Done");
        assert_eq!(state_text(&JobState::Done(3)), "Exit 3");
        assert_eq!(state_text(&JobState::Done(143)), "Terminated");
        assert_eq!(state_text(&JobState::Running), "Running");
    }
}
