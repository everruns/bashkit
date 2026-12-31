//! Scripts that ran with git itself, and what came out of each step.
//!
//! `corpus/NAME.sh` holds steps, one per paragraph. `corpus/NAME.out` holds
//! what upstream's git printed, recorded with `verifiers/git/record.py`.
//! Here the same steps run in the shell with this crate's `git`, on files in
//! memory, and everything has to be the same: output, errors, exit codes, and
//! at the end the references, their logs, the index and the files.
//!
//! They run once more on other file systems: what git prints must not
//! depend on what is behind a path.
//!
//! `CORPUS=name` runs one script. `CORPUS_OUT=dir` writes what we print.

use std::path::Path;
use std::sync::Arc;

use bashkit::interop::command::{CommandInfo, ImportedCommand, export_command, import_command};
use bashkit::{
    Bash, BashBuilder, FileSystem, InMemoryFs, MountableFs, NamespaceFs, OverlayFs, PosixFs,
    RealFs, RealFsMode,
};

/// Runs before the first step, here and when recording.
const PROLOGUE: &str = include_str!("corpus/prologue.sh");
const EPILOGUE: &str = include_str!("corpus/epilogue.sh");

fn steps(text: &str) -> Vec<&str> {
    text.split("\n\n")
        .map(|s| s.trim_matches('\n'))
        .filter(|s| !s.lines().all(|l| l.is_empty() || l.starts_with('#')))
        .collect()
}

fn show(out: &mut String, step: &str, stdout: &[u8], stderr: &[u8], code: i32) {
    for (n, line) in step.lines().enumerate() {
        out.push_str(if n == 0 { "$ " } else { "> " });
        out.push_str(line);
        out.push('\n');
    }
    for (mark, bytes) in [("| ", stdout), ("! ", stderr)] {
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            // The help texts are our own.
            if line.starts_with(b"usage: git") {
                out.push_str(&format!("{mark}usage: git ...\n"));
                break;
            }
            out.push_str(mark);
            let (line, end) = match line.strip_suffix(b"\n") {
                Some(line) => (line, "\n"),
                None => (line, "\\\n"),
            };
            for part in line.utf8_chunks() {
                for c in part.valid().chars() {
                    match c {
                        '\t' => out.push(c),
                        c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
                        c => out.push(c),
                    }
                }
                for b in part.invalid() {
                    out.push_str(&format!("\\x{b:02x}"));
                }
            }
            out.push_str(end);
        }
    }
    if code != 0 {
        out.push_str(&format!("= {code}\n"));
    }
    out.push('\n');
}

/// Where the repository is.
#[derive(Clone, Copy, Debug)]
enum Place {
    Memory,
    /// Writes go to a layer above a file system that has to stay as it is.
    Overlay,
    /// The working tree in one file system, `.git` in another.
    Split,
    /// A view that joins several file systems under names of its own.
    Namespace,
    /// Files of the host.
    Real,
    /// In memory, with git behind the binary interface that the Python and
    /// Node packages use.
    AddOn,
}

impl Place {
    async fn shell(self, dir: &tempfile::TempDir) -> BashBuilder {
        let memory = || Arc::new(InMemoryFs::new()) as Arc<dyn FileSystem>;
        let fs: Arc<dyn FileSystem> = match self {
            Self::Memory | Self::AddOn => return Bash::builder(),
            Self::Overlay => Arc::new(OverlayFs::new(memory())),
            Self::Split => {
                let fs = MountableFs::new(memory());
                fs.mount("/w/r/.git", memory()).expect("mount");
                Arc::new(fs)
            }
            Self::Namespace => {
                let view = NamespaceFs::builder().mount_readwrite("/", memory());
                let view = view.and_then(|v| v.mount_readwrite("/w", memory()));
                Arc::new(view.expect("namespace").build())
            }
            Self::Real => {
                let fs = MountableFs::new(memory());
                let real = RealFs::open(dir.path(), RealFsMode::ReadWrite)
                    .await
                    .expect("directory");
                fs.mount("/w", Arc::new(PosixFs::new(real))).expect("mount");
                Arc::new(fs)
            }
        };
        Bash::builder().fs(fs)
    }
}

fn as_add_on(git: bashkit_git::Git) -> ImportedCommand {
    let exported = export_command(CommandInfo::new("git", "0"), git);
    // SAFETY: made by `export_command` and still held.
    unsafe { import_command(&exported.handle) }.expect("command")
}

async fn replay(script: &str, place: Place) -> String {
    let dir = tempfile::tempdir().expect("directory");
    let shell = place.shell(&dir).await;
    let shell = match place {
        Place::AddOn => shell.command("git", as_add_on(bashkit_git::Git::new())),
        _ => shell.command("git", bashkit_git::Git::new()),
    };
    let mut bash = shell
        .username("tester")
        .env("HOME", "/w/home")
        .fixed_epoch(1_750_000_000)
        .build();
    let ready = bash.exec(PROLOGUE).await.expect("prologue");
    assert_eq!(ready.exit_code, 0, "{}", ready.stderr);
    let mut out = String::new();
    for step in steps(script).into_iter().chain(steps(EPILOGUE)) {
        match bash.exec(step).await {
            Ok(r) => show(
                &mut out,
                step,
                r.stdout.as_bytes(),
                r.stderr.as_bytes(),
                r.exit_code,
            ),
            Err(e) => show(&mut out, step, b"", format!("SHELL: {e}\n").as_bytes(), -1),
        }
    }
    if matches!(place, Place::Real) {
        assert!(
            dir.path().join("r/.git/HEAD").exists(),
            "nothing reached the host"
        );
    }
    out
}

/// The first steps that differ, as text.
fn differences(want: &str, got: &str) -> Vec<String> {
    let (want, got): (Vec<&str>, Vec<&str>) =
        (want.split("\n\n").collect(), got.split("\n\n").collect());
    let mut out: Vec<String> = want
        .iter()
        .zip(&got)
        .filter(|(w, g)| w != g)
        .map(|(w, g)| format!("--- git\n{w}\n+++ ours\n{g}\n"))
        .collect();
    if want.len() != got.len() {
        out.push(format!(
            "git has {} steps, we have {}",
            want.len(),
            got.len()
        ));
    }
    out
}

fn run(dir: &Path, place: Place) {
    let asked = std::env::var("CORPUS").unwrap_or_default();
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("corpus")
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "sh"))
        .filter(|p| {
            !["prologue", "epilogue"]
                .iter()
                .any(|n| p.file_stem().is_some_and(|s| s == *n))
        })
        // It clones into the directory where `.git` is a mount.
        .filter(|p| !matches!(place, Place::Split) || p.file_stem().is_some_and(|s| s != "clone"))
        .filter(|p| {
            p.file_stem()
                .is_some_and(|s| s.to_string_lossy().starts_with(&asked))
        })
        .collect();
    names.sort();
    assert!(
        !names.is_empty() || !asked.is_empty(),
        "no scripts in {}",
        dir.display()
    );
    let names = std::sync::Arc::new(std::sync::Mutex::new(names));
    let mut workers = Vec::new();
    for _ in 0..std::thread::available_parallelism().map_or(2, usize::from) {
        let names = names.clone();
        let work = move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let mut failed = Vec::new();
            loop {
                let Some(path) = names.lock().expect("names").pop() else {
                    return failed;
                };
                let script = std::fs::read_to_string(&path).expect("script");
                let got = runtime.block_on(replay(&script, place));
                if let Ok(dir) = std::env::var("CORPUS_OUT") {
                    let name = path.with_extension("out");
                    std::fs::write(Path::new(&dir).join(name.file_name().expect("name")), &got)
                        .expect("write");
                    continue;
                }
                let want = std::fs::read_to_string(path.with_extension("out")).unwrap_or_default();
                let bad = differences(&want, &got);
                if !bad.is_empty() {
                    failed.push((path, bad));
                }
            }
        };
        let thread = std::thread::Builder::new()
            // What a worker thread of tokio has.
            .stack_size(2 << 20)
            .spawn(work)
            .expect("thread");
        workers.push(thread);
    }
    let mut failed: Vec<_> = workers
        .into_iter()
        .flat_map(|w| w.join().expect("worker"))
        .collect();
    failed.sort();
    let mut text = String::new();
    for (path, bad) in &failed {
        text.push_str(&format!(
            "\n===== {}: {} steps differ\n{}",
            path.display(),
            bad.len(),
            bad[..bad.len().min(3)].join("\n")
        ));
    }
    assert!(failed.is_empty(), "{place:?}{text}");
}

fn corpus() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

#[test]
fn same_as_git() {
    run(&corpus(), Place::Memory);
}

#[test]
fn same_on_an_overlay() {
    run(&corpus(), Place::Overlay);
}

#[test]
fn same_with_git_dir_on_another_mount() {
    run(&corpus(), Place::Split);
}

#[test]
fn same_in_a_namespace() {
    run(&corpus(), Place::Namespace);
}

#[test]
fn same_as_an_add_on() {
    run(&corpus(), Place::AddOn);
}

#[cfg(unix)]
#[test]
fn same_on_host_files() {
    run(&corpus(), Place::Real);
}
