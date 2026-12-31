//! Everyday commands on one repository, beside real git, with the number of
//! file system calls that each one makes.
//!
//! ```text
//! cargo bench -p bashkit-git                              a made-up repository
//! cargo bench -p bashkit-git -- --repo ~/linux --big      one that is there
//!     --real PATH    upstream's git, for the column beside ours
//!     --files N --commits N    size of the made-up repository
//!     --limits       the default limits of a shell, not the wide ones
//!     --json FILE    all numbers
//!     --only WORD    commands that contain it
//! ```
//!
//! Decisions:
//! - Not Criterion: one command on a large repository takes seconds, and real
//!   git has to be started as a program next to it. Each number is the median
//!   of several runs.
//! - The repository is never changed. Ours writes to a layer in memory above
//!   it, real git to a copy (`--big`: to a clone that shares the objects).
//! - Real git's time includes the start of its process (about 2 ms), ours the
//!   shell's work around the command. What a caller waits for is compared.
//! - Calls matter more than time where the file system is far away: at 10 ms
//!   each, a hundred of them are a second.

#![allow(clippy::print_stdout, clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bashkit::testing::CountingFs;
use bashkit::{
    Bash, BashBuilder, ExecutionLimits, FileSystem, FsLimits, InMemoryFs, MemoryLimits,
    MountableFs, OverlayFs, PosixFs, RealFs, RealFsMode, SessionLimits,
};
use bashkit_git::Git;

struct Step {
    name: &'static str,
    script: &'static str,
    /// Changes the repository, so real git needs a copy.
    writes: bool,
}

const fn asks(name: &'static str, script: &'static str) -> Step {
    Step {
        name,
        script,
        writes: false,
    }
}

const fn writes(name: &'static str, script: &'static str) -> Step {
    Step {
        name,
        script,
        writes: true,
    }
}

const STEPS: &[Step] = &[
    asks("rev-parse", "git rev-parse HEAD"),
    asks("status", "git status"),
    asks("status, one directory", "git status -s -- \"$DIR\""),
    asks("diff", "git diff"),
    asks("branch -vv", "git branch -vv"),
    asks("ls-files", "git ls-files"),
    asks("log -20", "git log -20"),
    asks("log -20 -p", "git log -20 -p"),
    asks("log -50 --stat", "git log -50 --stat"),
    asks("log -5 -- FILE", "git log -5 --oneline -- \"$FILE\""),
    asks("show HEAD~10", "git show HEAD~10"),
    asks("diff HEAD~50 --stat", "git diff HEAD~50 HEAD --stat"),
    asks("blame FILE", "git blame \"$FILE\""),
    asks("grep WORD in a directory", "git grep -n mutex -- \"$DIR\""),
    asks("merge-base", "git merge-base HEAD HEAD~100"),
    asks("describe", "git describe --always"),
    writes(
        "add, commit one file",
        "echo x >> \"$FILE\"; git add \"$FILE\"; git commit -qm x",
    ),
    writes("checkout HEAD~20", "git checkout -q HEAD~20"),
    writes(
        "branch, commit, merge",
        "git checkout -q -b t HEAD~3; echo x > new-file; git add new-file; git commit -qm x; git checkout -q -; git merge -q -m m t",
    ),
    writes(
        "rebase one commit",
        "git checkout -q -b t HEAD~3; echo x > new-file; git add new-file; git commit -qm x; git rebase -q -",
    ),
    writes(
        "stash, pop",
        "echo x >> \"$FILE\"; git stash -q; git stash pop -q",
    ),
    writes("reset --hard HEAD~5", "git reset -q --hard HEAD~5"),
];

/// Whole histories. On a large repository each takes minutes, also in git.
const LONG: &[Step] = &[
    asks("log --oneline, all", "git log --oneline"),
    asks("rev-list --count", "git rev-list --count HEAD"),
    asks("log -S", "git log -S mutex_init --oneline"),
    asks("grep WORD, all files", "git grep -c mutex"),
    asks("log --stat, all", "git log --stat"),
    writes("gc", "git gc -q"),
];

#[derive(Default)]
struct Options {
    repo: Option<PathBuf>,
    real: Option<PathBuf>,
    json: Option<PathBuf>,
    only: Option<String>,
    files: usize,
    commits: usize,
    big: bool,
    limits: bool,
}

fn options() -> Options {
    let mut out = Options {
        files: 2000,
        commits: 500,
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match &*arg {
            "--repo" => out.repo = Some(value().into()),
            "--real" => out.real = Some(value().into()),
            "--json" => out.json = Some(value().into()),
            "--only" => out.only = Some(value()),
            "--files" => out.files = value().parse().expect("a number"),
            "--commits" => out.commits = value().parse().expect("a number"),
            "--big" => out.big = true,
            "--limits" => out.limits = true,
            "--bench" => {}
            other => panic!("unknown option {other}"),
        }
    }
    out
}

fn shell(fs: Arc<dyn FileSystem>, limits: bool) -> BashBuilder {
    let mut git = Git::new().author("Bench", "bench@example.com");
    if !limits {
        git = git.max_object_bytes(1 << 30).cache_bytes(256 << 20);
    }
    let builder = Bash::builder()
        .fs(fs)
        .command("git", git)
        .username("bench")
        .env("HOME", "/home");
    if limits {
        return builder;
    }
    let wide = ExecutionLimits::cli()
        .max_work_units(u64::MAX / 4)
        .max_aggregate_input_bytes(1 << 50)
        .max_live_intermediate_bytes(8 << 30)
        .max_stdout_bytes(1 << 30)
        .timeout(Duration::from_secs(3600));
    builder
        .limits(wide)
        .session_limits(SessionLimits::unlimited())
        .memory_limits(MemoryLimits::unlimited())
}

/// Commits that each change a few of the files.
async fn make(dir: &Path, files: usize, commits: usize) {
    let real = RealFs::open(dir, RealFsMode::ReadWrite)
        .await
        .expect("directory");
    let fs = MountableFs::new(Arc::new(InMemoryFs::new()));
    fs.mount("/r", Arc::new(PosixFs::new(real))).expect("mount");
    let mut bash = shell(Arc::new(fs), false).cwd("/r").build();
    let fan = 40;
    let script = format!(
        "git init -q -b main .
         i=0; while [ $i -lt {files} ]; do d=src/m$((i % {fan})); mkdir -p $d; seq $i $((i + 60)) | sed 's/^/mutex /' > $d/f$i.c; i=$((i + 1)); done
         git add .; git commit -qm start
         n=1; while [ $n -lt {commits} ]; do
           for k in 1 2 3; do i=$(((n * 7919 + k * 104729) % {files})); sed -i \"$((n % 50 + 1))s/.*/mutex_init $n $k/\" src/m$((i % {fan}))/f$i.c; done
           git commit -qam \"change $n\"; n=$((n + 1))
         done; git gc -q"
    );
    let out = bash.exec(&script).await.expect("shell");
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

struct Bench {
    dir: PathBuf,
    env: Vec<(&'static str, String)>,
    options: Options,
}

impl Bench {
    /// The repository at `/r`, with a layer above it that takes the writes.
    async fn view(&self) -> Arc<dyn FileSystem> {
        let real = RealFs::open(&self.dir, RealFsMode::ReadOnly)
            .await
            .expect("directory");
        let limits = if self.options.limits {
            FsLimits::default()
        } else {
            FsLimits::unlimited()
        };
        let above = OverlayFs::with_limits(Arc::new(PosixFs::new(real)), limits);
        let fs = MountableFs::new(Arc::new(InMemoryFs::new()));
        fs.mount("/r", Arc::new(above)).expect("mount");
        Arc::new(fs)
    }

    fn bash(&self, fs: Arc<dyn FileSystem>) -> Bash {
        let mut builder = shell(fs, self.options.limits).cwd("/r");
        for (name, value) in &self.env {
            builder = builder.env(*name, value);
        }
        builder.build()
    }

    /// Time in ms, or why there is none.
    async fn ours(&self, step: &Step) -> Result<f64, String> {
        let mut times = Vec::new();
        let begin = Instant::now();
        while times.len() < 3 || begin.elapsed() < Duration::from_secs(1) && times.len() < 25 {
            let mut bash = self.bash(self.view().await);
            let start = Instant::now();
            match bash
                .exec(&format!("{{ {}; }} > /dev/null", step.script))
                .await
            {
                Ok(out) if out.exit_code == 0 => times.push(start.elapsed()),
                Ok(out) => return Err(out.stderr.lines().next().unwrap_or("failed").to_string()),
                Err(e) => return Err(e.to_string()),
            }
            if begin.elapsed() > Duration::from_secs(60) {
                break;
            }
        }
        Ok(median(times))
    }

    /// File system calls, on a copy in memory.
    async fn calls(&self, step: &Step) -> Option<u64> {
        if self.options.big {
            return None;
        }
        let counting = Arc::new(CountingFs::new().with_limits(FsLimits::unlimited()));
        copy_in(&self.dir, Path::new("/r"), &*counting).await;
        let mut bash = self.bash(counting.clone());
        // The first look at a new copy reads every file.
        bash.exec("git status").await.ok()?;
        counting.reset();
        bash.exec(&format!("{{ {}; }} > /dev/null", step.script))
            .await
            .ok()?;
        Some(counting.counts().total())
    }

    fn real(&self, git: &Path, step: &Step, spare: &Path) -> Option<f64> {
        let mut times = Vec::new();
        let begin = Instant::now();
        let run = |dir: &Path, script: &str| {
            let git = git.display();
            let mut command = Command::new("bash");
            command
                .arg("-c")
                .arg(format!("git() {{ {git} \"$@\"; }}\n{script}"))
                .current_dir(dir);
            command
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", spare)
                .env("GIT_PAGER", "cat");
            if let Some(tree) = Path::new(&git.to_string())
                .parent()
                .filter(|p| p.join("git-sh-setup").exists())
            {
                command.env("GIT_EXEC_PATH", tree);
            }
            for name in ["AUTHOR", "COMMITTER"] {
                command
                    .env(format!("GIT_{name}_NAME"), "Bench")
                    .env(format!("GIT_{name}_EMAIL"), "bench@example.com");
            }
            command.envs(self.env.iter().map(|(k, v)| (*k, v)));
            let start = Instant::now();
            let out = command.output().expect("bash");
            (out.status.success(), start.elapsed())
        };
        while times.len() < 3 || begin.elapsed() < Duration::from_secs(1) && times.len() < 25 {
            let dir = match (step.writes, self.options.big) {
                (false, _) => self.dir.clone(),
                (true, false) => {
                    let copy = spare.join("copy");
                    let to = copy.display();
                    assert!(
                        run(
                            &self.dir,
                            &format!("cp -a . {to} && cd {to} && git status > /dev/null")
                        )
                        .0,
                        "no copy"
                    );
                    copy
                }
                // One for all: a checkout of its own takes longer than all steps.
                (true, true) => {
                    let copy = spare.join("shared");
                    let to = copy.display();
                    let made = match copy.exists() {
                        true => run(
                            &copy,
                            "git checkout -qf --detach start && git clean -fdq && git checkout -qB main start && git branch -D -q t; git status > /dev/null",
                        ),
                        false => run(
                            &self.dir,
                            &format!(
                                "git clone -q --shared . {to} && cd {to} && git tag start && git checkout -qB main start && git status > /dev/null"
                            ),
                        ),
                    };
                    assert!(made.0, "no copy");
                    copy
                }
            };
            let (good, time) = run(&dir, &format!("{{ {}; }} > /dev/null", step.script));
            if step.writes && !self.options.big {
                std::fs::remove_dir_all(&dir).expect("copy");
            }
            if !good {
                return None;
            }
            times.push(time);
            if begin.elapsed() > Duration::from_secs(60) {
                break;
            }
        }
        Some(median(times))
    }
}

async fn copy_in(from: &Path, to: &Path, fs: &dyn FileSystem) {
    let mut dirs = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((from, to)) = dirs.pop() {
        fs.mkdir(&to, true).await.expect("mkdir");
        for entry in std::fs::read_dir(from).expect("directory").flatten() {
            let to = to.join(entry.file_name());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push((entry.path(), to));
            } else if let Ok(data) = std::fs::read(entry.path()) {
                fs.write_file(&to, &data).await.expect("write");
            }
        }
    }
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let run = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || runtime.block_on(bench()));
    run.expect("thread").join().expect("bench");
}

/// Peak resident memory of this process in MiB.
fn peak() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
    Some(line.trim().split(' ').next()?.parse::<f64>().ok()? / 1024.0)
}

async fn bench() {
    let options = options();
    let spare = tempfile::tempdir().expect("directory");
    let dir = match &options.repo {
        Some(dir) => dir.canonicalize().expect("repository"),
        None => {
            let dir = spare.path().join("repo");
            std::fs::create_dir(&dir).expect("directory");
            let start = Instant::now();
            make(&dir, options.files, options.commits).await;
            println!(
                "Made {} files, {} commits in {:.1} s.\n",
                options.files,
                options.commits,
                start.elapsed().as_secs_f64()
            );
            dir
        }
    };
    let pick = |name: &str, usual: &str| std::env::var(name).unwrap_or(usual.into());
    let env = match options.repo {
        Some(_) => vec![
            ("FILE", pick("FILE", "Makefile")),
            ("DIR", pick("DIR", "kernel")),
        ],
        None => vec![("FILE", "src/m7/f7.c".into()), ("DIR", "src/m7".into())],
    };
    let bench = Bench { dir, env, options };
    let options = &bench.options;
    println!("| Command | bashkit ms | git ms | ratio | calls |\n|---|---:|---:|---:|---:|");
    let mut rows = Vec::new();
    let long = if options.big { &[][..] } else { LONG };
    for step in STEPS.iter().chain(long) {
        if options
            .only
            .as_ref()
            .is_some_and(|o| !step.name.contains(o.as_str()))
        {
            continue;
        }
        let ours = bench.ours(step).await;
        let real = options
            .real
            .as_ref()
            .and_then(|git| bench.real(git, step, spare.path()));
        let calls = bench.calls(step).await;
        let show = |v: Option<f64>| {
            v.map_or("-".into(), |v| {
                if v < 100.0 {
                    format!("{v:.1}")
                } else {
                    format!("{v:.0}")
                }
            })
        };
        let ratio = ours.as_ref().ok().zip(real).map(|(a, b)| a / b);
        let shown = ours.as_ref().map_or_else(|e| e.clone(), |v| show(Some(*v)));
        let count = calls.map_or("-".into(), |c| c.to_string());
        println!(
            "| {} | {shown} | {} | {} | {count} |",
            step.name,
            show(real),
            show(ratio)
        );
        let number = |v: Option<f64>| v.map_or("null".to_string(), |v| format!("{v:.3}"));
        let error = ours
            .as_ref()
            .err()
            .map_or("null".to_string(), |e| format!("{e:?}"));
        rows.push(format!(
            "{{\"name\":{:?},\"ours_ms\":{},\"real_ms\":{},\"calls\":{},\"error\":{error}}}",
            step.name,
            number(ours.ok()),
            number(real),
            calls.map_or("null".into(), |c| c.to_string())
        ));
    }
    let peak = peak();
    if let Some(peak) = peak {
        println!("\nPeak memory: {peak:.0} MiB");
    }
    if let Some(path) = &options.json {
        let peak = peak.map_or("null".into(), |p| format!("{p:.0}"));
        std::fs::write(
            path,
            format!(
                "{{\"peak_mib\":{peak},\"steps\":[\n{}\n]}}\n",
                rows.join(",\n")
            ),
        )
        .expect("json");
    }
}
