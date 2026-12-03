// Security tests for `git` as upstream git compiled to WASI (`git-wasi`).
//
// Threat IDs refer to knowledge/security/threat-model.md (TM-GIT-*).
// Covers: programs a repository or its config would start (hooks, shell
// aliases, external diff), identity, the work budget shared by git's child
// processes, cancellation and timeouts reaching every process.

#![cfg(feature = "git-wasi")]

use bashkit::testing::assert_no_leak;
use bashkit::{Bash, ExecutionLimits, GitConfig};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const REPO: &str = "git init -q /r && cd /r && echo a > a.txt && git add a.txt \
                    && git commit -q -m one && echo b >> a.txt";

fn bash() -> Bash {
    Bash::builder().git(GitConfig::new()).build()
}

async fn run(bash: &mut Bash, script: &str) -> bashkit::ExecResult {
    let r = bash.exec(script).await.expect("exec");
    assert_no_leak(&r, script, &[]);
    r
}

/// Ten ~1.3 MB files: enough guest work to outlast short limits.
const BIG_REPO: &str = "git init -q /big && cd /big && for i in 1 2 3 4 5 6 7 8 9 10; do \
                        seq 1 200000 > f$i; done";

// --- TM-GIT-017: programs started by repository config ----------------------

#[tokio::test]
async fn hooks_are_not_run() {
    let mut bash = bash();
    run(&mut bash, REPO).await;
    run(
        &mut bash,
        "mkdir -p .git/hooks && printf '#!/bin/sh\\necho ran > /hook-ran\\n' > .git/hooks/pre-commit \
         && chmod +x .git/hooks/pre-commit",
    )
    .await;
    assert_eq!(
        run(&mut bash, "test -f .git/hooks/pre-commit")
            .await
            .exit_code,
        0
    );
    let r = run(
        &mut bash,
        "git commit -q -am two && git log --oneline | wc -l",
    )
    .await;
    assert_eq!(r.exit_code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.trim(), "2");
    assert_ne!(run(&mut bash, "test -e /hook-ran").await.exit_code, 0);
}

#[tokio::test]
async fn shell_aliases_are_refused() {
    let mut bash = bash();
    run(&mut bash, REPO).await;
    let r = run(
        &mut bash,
        "git config alias.boom '!echo ran > /alias-ran' && git boom",
    )
    .await;
    assert_ne!(r.exit_code, 0);
    assert_ne!(run(&mut bash, "test -e /alias-ran").await.exit_code, 0);
}

#[tokio::test]
async fn external_diff_programs_are_refused() {
    let mut bash = bash();
    run(&mut bash, REPO).await;
    let r = run(&mut bash, "GIT_EXTERNAL_DIFF=/bin/evil git diff").await;
    assert_ne!(r.exit_code, 0);
    assert!(r.stderr.contains("cannot spawn /bin/evil"), "{}", r.stderr);
}

// --- TM-GIT-002: identity ---------------------------------------------------

#[tokio::test]
async fn identity_comes_from_git_config_and_git_variables_win() {
    let mut bash = Bash::builder()
        .git(GitConfig::new().author("Deploy Bot", "deploy@example.com"))
        .build();
    run(&mut bash, REPO).await;
    let r = run(&mut bash, "git log -1 --format='%an <%ae> %cn <%ce>'").await;
    assert_eq!(
        r.stdout.to_string(),
        "Deploy Bot <deploy@example.com> Deploy Bot <deploy@example.com>\n"
    );
    let r = run(
        &mut bash,
        "GIT_AUTHOR_NAME=Ada GIT_AUTHOR_EMAIL=ada@example.com git commit -q -am two \
         && git log -1 --format='%an <%ae> %cn'",
    )
    .await;
    assert_eq!(r.stdout.to_string(), "Ada <ada@example.com> Deploy Bot\n");
}

#[tokio::test]
async fn default_identity_is_the_sandbox_one() {
    let mut bash = bash();
    run(&mut bash, REPO).await;
    let r = run(&mut bash, "git log -1 --format='%an <%ae>'").await;
    assert_eq!(r.stdout.to_string(), "sandbox <sandbox@bashkit.local>\n");
}

// --- TM-GIT-018: limits shared by every process of a command ----------------

#[tokio::test]
async fn work_budget_counts_every_process() {
    let mut bash = Bash::builder()
        .git(GitConfig::new())
        .limits(ExecutionLimits::new().max_work_units(20_000))
        .build();
    let _ = bash.exec(BIG_REPO).await;
    let r = bash.exec("cd /big && git add . && git gc -q").await;
    let err = r.expect_err("budget must stop git");
    assert!(err.to_string().contains("work"), "{err}");
}

#[tokio::test]
async fn cancellation_stops_git_and_its_children() {
    let mut bash = bash();
    run(&mut bash, BIG_REPO).await;
    let token = bash.cancellation_token();
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.store(true, Ordering::Relaxed);
    });
    let start = Instant::now();
    let r = bash.exec("cd /big && git add . && git gc -q").await;
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(r.unwrap_err().to_string(), "execution cancelled");
    token.store(false, Ordering::Relaxed);
}

#[tokio::test]
async fn timeout_stops_git() {
    let mut bash = Bash::builder()
        .git(GitConfig::new())
        .limits(ExecutionLimits::new().timeout(Duration::from_millis(300)))
        .build();
    let _ = bash.exec(BIG_REPO).await;
    let start = Instant::now();
    let r = bash.exec("cd /big && git add . && git gc -q").await;
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    match r {
        Ok(r) => assert_ne!(r.exit_code, 0, "{}", r.stderr),
        Err(e) => assert!(e.to_string().contains("tim"), "{e}"),
    }
}
