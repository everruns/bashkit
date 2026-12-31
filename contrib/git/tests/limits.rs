//! Git inside the limits of the shell.
//!
//! Every limit ends a command, and one that was cut off at any point leaves a
//! repository that git itself would call sound, where the work can go on.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bashkit::{Bash, BashBuilder, ExecutionLimits, FileSystem, FsLimits, InMemoryFs, OverlayFs};
use bashkit_git::Git;

fn builder(fs: Arc<dyn FileSystem>) -> BashBuilder {
    let git = Git::new().author("A", "a@example.com");
    Bash::builder()
        .fs(fs)
        .command("git", git)
        .fixed_epoch(1_750_000_000)
}

async fn ok(bash: &mut Bash, script: &str) -> String {
    let out = bash.exec(script).await.expect("shell");
    assert_eq!(out.exit_code, 0, "{script}\n{}{}", out.stdout, out.stderr);
    out.stdout.to_string()
}

const BUILD: &str = "git init -q -b main /r; cd /r; for i in 1 2 3 4 5 6; do seq $i 80 > a; mkdir -p d$i; echo $i > d$i/f; git add .; git commit -qm c$i; done
    git checkout -q -b topic HEAD~3; echo t > t; git add t; git commit -qm t1; echo u > t; git commit -qam t2; git tag -a v1 -m one; git checkout -q main; echo dirty >> a; echo new > n";

/// Works in the middle of a command: what each of these leaves behind.
const WORK: &[&str] = &[
    "git add -A; git commit -qm x",
    "git commit -qam x --amend",
    "git merge -q topic",
    "git merge -q --squash topic",
    "git stash -q -u; git rebase -q topic; git stash pop -q",
    "git stash -q; git checkout -q topic; git cherry-pick main~1 main",
    "git revert --no-edit HEAD~1",
    "git gc -q",
    "git repack -adq",
    "git pack-refs --all",
    "git reset -q --hard topic",
    "git branch -m main other; git branch -D topic",
    "git tag -f v1; git tag -d v1",
    "git clone -q /r /r2",
    "git fetch -q . topic:copy; git worktree add -q /side topic",
    "git rm -q a -f; git mv d1 d9; git clean -fdq",
    "git config a.b c; git remote add o /r; git fetch -q o",
];

/// Stops each command after 1, 2, 4... units of its work and looks at what is
/// there with a fresh shell.
#[tokio::test]
async fn cut_off_anywhere_it_leaves_a_sound_repository() {
    let origin: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    ok(&mut builder(origin.clone()).build(), BUILD).await;
    let mut cut = 0;
    for work in WORK {
        let mut units = 40;
        loop {
            let fs: Arc<dyn FileSystem> = Arc::new(OverlayFs::new(origin.clone()));
            let limits = ExecutionLimits::new().max_work_units(units);
            let done = builder(fs.clone())
                .limits(limits)
                .build()
                .exec(&format!("cd /r; {work}"))
                .await;
            let ended = match &done {
                Ok(out) => {
                    assert!(
                        !out.stderr.contains("fatal: object"),
                        "{work}: {}",
                        out.stderr
                    );
                    true
                }
                Err(e) => {
                    assert!(e.to_string().contains("budget"), "{work}: {e}");
                    false
                }
            };
            cut += usize::from(!ended);
            let mut look = builder(fs).build();
            let what = format!("{work} after {units}");
            let out = look.exec("cd /r; git fsck --strict && git log --all --format=%H%B | wc -l && git for-each-ref && git reflog | tail -1").await.expect("shell");
            assert_eq!(
                (out.exit_code, &*out.stderr),
                (0, ""),
                "{what}: {}",
                out.stdout
            );
            // At most the lock of the command that died is in the way.
            ok(
                &mut look,
                "cd /r; find .git -name '*.lock' -delete; git status > /dev/null",
            )
            .await;
            for abort in ["rebase", "merge", "cherry-pick", "revert"] {
                look.exec(&format!("git {abort} --abort"))
                    .await
                    .expect("shell");
            }
            ok(&mut look, "git reset -q --hard; echo z > z; git add z; git commit -qm z; git log -1 --format=%s | grep -x z; git gc -q; git fsck --strict").await;
            if ended {
                break;
            }
            units += units / 4;
        }
    }
    assert!(cut > 150, "only {cut} commands were cut off");
}

#[tokio::test]
async fn a_full_file_system_is_an_error_and_loses_nothing() {
    let mut full = 0;
    for files in (26..70).step_by(2) {
        let limits = FsLimits::new().max_file_count(files);
        let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::with_limits(limits));
        let mut bash = builder(fs.clone()).build();
        ok(
            &mut bash,
            "git init -q -b main /r; cd /r; echo a > a; git add a; git commit -qm one",
        )
        .await;
        let head = ok(&mut bash, "git rev-parse HEAD").await;
        let out = bash.exec("for i in 1 2 3 4 5 6 7 8 9; do echo $i > f$i && git add . && git commit -qm c$i || break; done").await.expect("shell");
        full += usize::from(!out.stderr.is_empty());
        let out = bash
            .exec(&format!(
                "git fsck --strict && git merge-base --is-ancestor {} HEAD && git status",
                head.trim()
            ))
            .await
            .expect("shell");
        assert_eq!(
            out.exit_code, 0,
            "{files} files: {}{}",
            out.stdout, out.stderr
        );
    }
    assert!(full > 5, "the file system was full only {full} times");
}

#[tokio::test]
async fn memory_is_bounded_and_the_rest_goes_on() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let mut bash = builder(fs.clone()).build();
    ok(&mut bash, "git init -q -b main /r; cd /r; head -c 6000000 /dev/zero | tr '\\0' 'x' | fold > big; echo s > small; git add .; git commit -qm one; echo t >> big; echo t > small").await;
    for (bytes, big) in [(4 << 20, false), (64 << 20, true)] {
        let limits = ExecutionLimits::new().max_live_intermediate_bytes(bytes);
        let mut bash = builder(fs.clone()).limits(limits).cwd("/r").build();
        assert_eq!(
            ok(
                &mut bash,
                "git show HEAD:small; git diff --name-only -- small"
            )
            .await,
            "s\nsmall\n"
        );
        let done = bash.exec("git diff --stat big | cat").await;
        assert_eq!(
            done.is_ok_and(|out| out.stdout.contains("1 file changed")),
            big,
            "with {bytes} bytes"
        );
    }
}

/// An object over the limit of [`Git::max_object_bytes`] is named, and the
/// others are still there.
#[tokio::test]
async fn one_large_object() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    ok(&mut builder(fs.clone()).build(), "git init -q -b main /r; cd /r; seq 100000 > big; echo s > small; git add .; git commit -qm one").await;
    let git = Git::new().max_object_bytes(100_000);
    let mut bash = Bash::builder().fs(fs).command("git", git).cwd("/r").build();
    assert_eq!(
        ok(
            &mut bash,
            "git show HEAD:small; git ls-files; git log --format=%s"
        )
        .await,
        "s\nbig\nsmall\none\n"
    );
    let out = bash
        .exec("git show HEAD:big | wc -c; git cat-file -s HEAD:big; echo x >> big; git add big")
        .await
        .expect("shell");
    assert!(out.stdout.starts_with("0\n588895"), "{}", out.stdout);
    assert_eq!(out.stderr.matches("100000").count(), 2, "{}", out.stderr);
}

#[tokio::test]
async fn time_is_up() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let mut bash = builder(fs.clone()).build();
    ok(&mut bash, "git init -q -b main /r; cd /r; for i in $(seq 60); do seq $i 2000 > a; git add a; git commit -qm c$i; done").await;
    for work in [
        "while :; do git log -p --stat -C -C > /dev/null; done",
        "git blame -C -C -C a > /dev/null; git log -p --graph -M --word-diff > /dev/null; git gc -q; git log -S50; git log -S51; git log -S52",
    ] {
        let limits = ExecutionLimits::new().timeout(Duration::from_millis(300));
        let mut bash = builder(fs.clone()).limits(limits).cwd("/r").build();
        let start = Instant::now();
        let done = bash.exec(work).await;
        assert!(
            done.is_err() || done.is_ok_and(|out| out.exit_code != 0),
            "{work}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{work} went on for {:?}",
            start.elapsed()
        );
    }
}

/// Others in the same process keep running while one command is busy.
#[tokio::test(flavor = "current_thread")]
async fn a_busy_command_lets_others_run() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let mut bash = builder(fs).build();
    ok(&mut bash, "git init -q -b main /r; cd /r; for i in $(seq 40); do seq $i 3000 > a; git add a; git commit -qm c$i; done").await;
    let mut longest = Duration::ZERO;
    let ticks = async {
        let mut last = Instant::now();
        loop {
            tokio::task::yield_now().await;
            longest = longest.max(last.elapsed());
            last = Instant::now();
        }
    };
    tokio::select! {
        () = ticks => {}
        out = bash.exec("git log -p > /dev/null; git gc -q; git blame a > /dev/null") => assert_eq!(out.expect("shell").exit_code, 0),
    }
    // One step on one object, in a debug build on a loaded machine.
    assert!(
        longest < Duration::from_millis(1500),
        "blocked for {longest:?}"
    );
}

/// Output counts, and a reader that leaves ends the command.
#[tokio::test]
async fn output_is_limited() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    ok(
        &mut builder(fs.clone()).build(),
        "git init -q -b main /r; cd /r; seq 100000 > a; git add a; git commit -qm one",
    )
    .await;
    let limits = ExecutionLimits::new().max_stdout_bytes(10_000);
    let mut bash = builder(fs.clone()).limits(limits).cwd("/r").build();
    let out = bash.exec("git show HEAD:a").await.expect("shell");
    assert!(
        out.stdout_truncated && out.stdout.len() <= 10_000,
        "{} bytes",
        out.stdout.len()
    );
    let start = Instant::now();
    assert_eq!(
        ok(&mut bash, "git log -p | head -1 | cut -c1-6").await,
        "commit\n"
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(fs.exists(Path::new("/r/.git/HEAD")).await.expect("exists"));
}
