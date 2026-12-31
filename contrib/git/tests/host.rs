//! Repositories in folders of the host that git itself works in, too. Uses
//! the `git` in `PATH`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use bashkit::{Bash, PosixFs, RealFs, RealFsMode};
use bashkit_git::Git;

/// Run a script with git itself.
fn real(dir: &Path, script: &str) -> String {
    let out = Command::new("bash")
        .args(["-ec", script])
        .current_dir(dir)
        .envs([
            ("HOME", dir.as_os_str()),
            ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
        ])
        .envs([
            ("GIT_AUTHOR_NAME", "Real"),
            ("GIT_AUTHOR_EMAIL", "real@example.com"),
        ])
        .envs([
            ("GIT_COMMITTER_NAME", "Real"),
            ("GIT_COMMITTER_EMAIL", "real@example.com"),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{script}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Run a script in a shell that has `dir` at `/w`.
async fn ours(dir: &Path, script: &str) -> String {
    let fs = PosixFs::new(RealFs::open(dir, RealFsMode::ReadWrite).await.unwrap());
    let mut bash = Bash::builder()
        .command("git", Git::new().author("Ours", "ours@example.com"))
        .build();
    bash.mount("/w", Arc::new(fs)).unwrap();
    let out = bash
        .exec(&format!("set -e; cd /w; {script}"))
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0, "{script}\n{}{}", out.stdout, out.stderr);
    out.stdout.to_string()
}

/// A folder of the host takes no links that lead upwards (`RealFs`). As in
/// git on Windows they are files there, and stay links in the repository.
#[tokio::test]
async fn links_that_the_folder_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let w = dir.path();
    real(
        w,
        "git init -q -b main up; cd up; mkdir a b; echo text > a/file; ln -s ../a/file b/up; ln -s file a/near; ln -s /etc/passwd far
         git add .; git commit -qm one",
    );
    assert_eq!(
        ours(
            w,
            "git clone -q up r; cd r; git config core.symlinks; git status --short; cat b/up"
        )
        .await,
        "false\n../a/file"
    );
    assert_eq!(real(w, "cd r; git status --short; git fsck --strict"), "");

    // A commit changes nothing about them, an edit changes the target.
    ours(w, "cd r; echo more >> a/file; git add .; git commit -qm two; printf ../a/other > b/up; git commit -qam three").await;
    let looks = "git ls-tree -r HEAD | cut -d' ' -f1 | sort | uniq -c | tr -s ' '; git show HEAD:b/up; git diff --stat HEAD~2 HEAD~1 | tail -1";
    assert_eq!(
        real(w, &format!("cd r; {looks}")),
        " 1 100644\n 3 120000\n../a/other 1 file changed, 1 insertion(+)\n"
    );
    ours(w, "cd r; test -L a/near; git checkout -q HEAD~2; test \"$(cat b/up)\" = ../a/file; git stash list; git checkout -q main; git diff --exit-code").await;

    // Not in a repository that others work in: there the setting is theirs.
    let said = ours(
        w,
        "cd up; rm b/up; git checkout . 2>&1 || git config --default unset core.symlinks",
    )
    .await;
    assert!(
        said.contains("unable to create symlink b/up")
            && said.contains("hint: ")
            && said.ends_with("unset\n"),
        "{said}"
    );
}

/// Kind and size of deltas whose compressed start says nothing yet: the
/// tables of the stream alone are longer than the first read.
#[tokio::test]
async fn what_git_packs_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let w = dir.path();
    real(
        w,
        "git init -q -b main r; cd r
         for i in $(seq 60); do
           { seq 1 $((i * 7)); for n in $(seq 12); do echo \"$i $n\" | git hash-object --stdin | base64; done; seq $i 900; } > f
           git add f; { echo \"change $i\"; echo; for n in $(seq 6); do echo \"$i/$n\" | git hash-object --stdin | tr a-f k-p; done; } | git commit -qF -
         done
         git repack -qadf --depth=50 --window=50",
    );
    let names = "git rev-list --objects --all | cut -d' ' -f1 > ../names; git cat-file --batch-check < ../names";
    let want = real(w, &format!("cd r; {names}"));
    assert_eq!(want.lines().count(), 180);
    assert_eq!(ours(w, &format!("cd r; {names}")).await, want);
    assert_eq!(
        ours(w, "cd r; git fsck; git log -p | tail -n +2").await,
        real(w, "cd r; git log -p | tail -n +2")
    );
}
