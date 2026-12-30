//! `git` never damages a repository made by real git, and never reports
//! success for something it did not do (TM-GIT-016).

#![cfg(feature = "git")]

use bashkit::{Bash, FileSystem, GitConfig, InMemoryFs};
use std::path::Path;
use std::sync::Arc;

fn git_bash() -> Bash {
    Bash::builder().git(GitConfig::new()).build()
}

/// Every subcommand, with arguments that would write or read state.
const COMMANDS: &[&str] = &[
    "init",
    "init -b other",
    "config user.name x",
    "add f",
    "add .",
    "add -A",
    "add -u",
    "commit -m x",
    "commit -am x",
    "status",
    "status --porcelain",
    "log",
    "remote",
    "remote -v",
    "remote add o https://example.com/r",
    "remote remove origin",
    "fetch",
    "push",
    "pull",
    "branch",
    "branch new",
    "branch -d topic",
    "checkout topic",
    "checkout -b new",
    "diff",
    "reset",
    "reset f",
    "reset --hard",
    "show",
    "ls-files",
    "restore f",
    "restore --staged f",
    "merge-base HEAD topic",
    "grep hello",
];

const HASH: &str = "ce013625030ba8dba906f756967f9e9ca394464a";

/// The parts of a real repository that this git would touch or misread.
async fn real_repo(fs: &Arc<dyn FileSystem>, extra: &[(&str, &[u8])]) {
    for dir in ["objects", "refs/heads", "refs/tags"] {
        fs.mkdir(&Path::new("/r/.git").join(dir), true)
            .await
            .unwrap();
    }
    let hash = format!("{HASH}\n");
    let files: [(&str, &[u8]); 4] = [
        (".git/HEAD", b"ref: refs/heads/master\n"),
        (".git/config", b"[core]\n\tbare = false\n"),
        (".git/refs/heads/master", hash.as_bytes()),
        ("f", b"hello\n"),
    ];
    for (path, data) in files.iter().chain(extra) {
        let path = Path::new("/r").join(path);
        fs.mkdir(path.parent().unwrap(), true).await.unwrap();
        fs.write_file(&path, data).await.unwrap();
    }
}

async fn state(bash: &mut Bash) -> String {
    let r = bash
        .exec("find /r | sort; find /r -type f | sort | xargs sha256sum")
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "{}", r.stderr);
    r.stdout.to_string()
}

#[tokio::test]
async fn real_repository_is_refused_and_unchanged() {
    let real_index: &[u8] = b"DIRC\0\0\0\x02\0\0\0\0";
    let shapes: [&[(&str, &[u8])]; 6] = [
        // Loose objects.
        &[(".git/index", real_index), (".git/objects/ce/0136", b"x")],
        // Packed only.
        &[
            (".git/index", real_index),
            (".git/objects/pack/pack-1.pack", b"PACK"),
        ],
        // The index alone gives it away.
        &[(".git/index", real_index)],
        // Freshly made: no index yet.
        &[(".git/objects/info/x", b""), (".git/description", b"")],
        &[],
        // Damaged by an earlier bashkit: a text index over real objects.
        &[(".git/index", b"f"), (".git/objects/ce/0136", b"x")],
    ];
    for (n, shape) in shapes.iter().enumerate() {
        let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        real_repo(&fs, shape).await;
        let mut bash = Bash::builder()
            .fs(fs)
            .git(GitConfig::new().allow_remote("https://example.com/*"))
            .build();
        let before = state(&mut bash).await;
        for command in COMMANDS {
            let r = bash.exec(&format!("cd /r && git {command}")).await.unwrap();
            assert_eq!(r.exit_code, 128, "shape {n}: git {command}");
            assert_eq!(r.stdout, "", "shape {n}: git {command}");
            assert!(
                r.stderr
                    .starts_with("fatal: '/r/.git' was made by another git"),
                "shape {n}: git {command}: {}",
                r.stderr
            );
        }
        let r = bash.exec("cd /r && git commit").await.unwrap();
        assert_ne!(r.exit_code, 0);
        let r = bash.exec("git clone /r /copy; ls /copy").await.unwrap();
        assert!(r.stderr.contains("made by another git"), "{}", r.stderr);
        assert_eq!(state(&mut bash).await, before, "shape {n}");
        // What it can read right is still there.
        let r = bash
            .exec("cd /r && git rev-parse HEAD && git config core.bare")
            .await
            .unwrap();
        assert_eq!(r.stdout, format!("{HASH}\nfalse\n"));
    }
}

/// A linked worktree and a submodule have a `.git` file.
#[tokio::test]
async fn git_file_is_refused() {
    let mut bash = git_bash();
    let r = bash
        .exec("mkdir /r && cd /r && echo 'gitdir: /x' > .git && git init; git add .; cat .git")
        .await
        .unwrap();
    assert_eq!(r.stdout, "gitdir: /x\n");
    assert_eq!(r.stderr.matches("made by another git").count(), 2);
}

/// Repositories that this git made keep working, whatever is staged first.
#[tokio::test]
async fn own_repository_still_works() {
    let mut bash = git_bash();
    let r = bash
        .exec(
            "git init -q /r && cd /r && echo a > DIRC && git add . && git status --porcelain && \
             git commit -qm one && git init && echo b > b && git add b && git commit -m two && \
             git log --oneline",
        )
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "{}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(lines[0], "A  DIRC");
    assert!(lines[1].starts_with("Reinitialized"), "{lines:?}");
    assert!(lines[2].starts_with("[master "), "{lines:?}");
    assert!(lines[3].ends_with(" two") && lines[4].ends_with(" one"));
}

/// What cannot be done is an error, prints nothing on stdout and changes
/// nothing.
#[tokio::test]
async fn unsupported_is_an_error() {
    let mut bash = git_bash();
    let r = bash
        .exec(
            "git init -q /r && cd /r && mkdir d && echo a > f && echo a > d/g && git add . && \
             git commit -qm one && git branch old && echo b > f && git commit -qam two && \
             echo c > f && echo n > new && git add new",
        )
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "{}", r.stderr);
    let before = state(&mut bash).await;
    for command in [
        "diff",
        "diff --cached",
        "diff HEAD f",
        "reset --hard",
        "reset --hard HEAD",
        "reset old",
        "reset --soft old",
        "reset --soft HEAD~1",
        "reset --soft f",
        "reset nothere",
        "reset HEAD nothere",
        "reset -- nothere",
        "restore f",
        "restore --worktree f",
        "restore --staged --worktree f",
        "restore --source=HEAD f",
        "restore --staged nothere",
        "checkout old",
        "checkout f",
        "checkout -- f",
        "checkout old -- f",
        "checkout -B x",
        "checkout -b x old",
        "show HEAD:f",
        "show --stat",
        "show HEAD f",
        "merge-base HEAD nothere",
        "merge-base HEAD ''",
        "merge-base --is-ancestor HEAD old",
        "add nothere",
        "add f nothere",
        "add ../etc",
        "add /etc",
        "add -n f",
        "add -p",
        "add -u d",
        "commit --amend -m x",
        "commit --allow-empty -m x",
        "commit -F f",
        "commit -m x f",
        "commit -m",
        "commit -sm x",
        "status f",
        "status -uno",
        "log -p",
        "log --format=%H",
        "log old",
        "log -n",
        "log -n x",
        "ls-files -m",
        "ls-files --others",
        "ls-files f",
        "grep -n a",
        "branch -m x",
        "branch x old",
        "branch -d old x",
        "config --list",
        "config --unset user.name",
        "config --add user.name x",
        "config remote.origin.url",
        "config user.name a b",
        "config user.nothere",
        "rev-parse --abbrev-ref old",
        "rev-parse --short HEAD",
        "clone -b old /r /c",
        "clone --bare /r /c",
        "merge old",
        "stash",
    ] {
        let r = bash.exec(&format!("cd /r && git {command}")).await.unwrap();
        assert_ne!(r.exit_code, 0, "git {command}");
        assert_eq!(r.stdout, "", "git {command}");
        assert!(
            !r.stderr.is_empty() || command == "config user.nothere",
            "git {command}"
        );
        assert_eq!(state(&mut bash).await, before, "git {command}");
    }
}

/// `status` cannot see an edited file, and says so.
#[tokio::test]
async fn status_warns_that_it_misses_edits() {
    let mut bash = git_bash();
    let warning = "does not detect edits";
    let r = bash
        .exec("git init -q /r && cd /r && echo a > f && git add f && git status")
        .await
        .unwrap();
    assert!(!r.stderr.contains(warning), "{}", r.stderr);
    for status in ["status", "status -s"] {
        let r = bash
            .exec(&format!(
                "cd /r; git commit -qm x; echo b > f; git {status}"
            ))
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stderr.contains(warning), "{status}: {}", r.stderr);
    }
}

/// A commit moves the branch that is checked out, and only that one.
#[tokio::test]
async fn commit_moves_the_current_branch() {
    let mut bash = git_bash();
    let r = bash
        .exec(
            "git init -q -b main /r && cd /r && echo a > f && git add f && git commit -m one && \
             git checkout -b topic && echo b > f && git commit -am two && ls .git/refs/heads && \
             [ \"$(git rev-parse HEAD)\" = \"$(git rev-parse topic)\" ] && \
             [ \"$(git rev-parse main)\" != \"$(git rev-parse topic)\" ]",
        )
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "{}{}", r.stdout, r.stderr);
    assert!(r.stdout.starts_with("[main "), "{}", r.stdout);
    assert!(r.stdout.contains("\n[topic "), "{}", r.stdout);
    assert!(r.stdout.ends_with("main\ntopic\n"), "{}", r.stdout);

    // The branches differ now, and the files of `main` are not known.
    let r = bash.exec("cd /r && git checkout main").await.unwrap();
    assert_eq!(r.exit_code, 128);
    assert!(r.stderr.contains("different commit"), "{}", r.stderr);
    let r = bash
        .exec("cd /r && git rev-parse --abbrev-ref HEAD; cat f")
        .await
        .unwrap();
    assert_eq!(r.stdout, "topic\nb\n");

    // Detached, HEAD itself moves and the branch stays.
    let r = bash
        .exec(
            "cd /r && t=$(git rev-parse topic) && git checkout $t >/dev/null && \
             git commit -am three && [ $(git rev-parse topic) = $t ] && \
             [ $(git rev-parse HEAD) != $t ]",
        )
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "{}{}", r.stdout, r.stderr);
    assert!(r.stdout.starts_with("[detached HEAD "), "{}", r.stdout);
}

#[tokio::test]
async fn staging_does_what_was_asked() {
    let mut bash = git_bash();
    let r = bash
        .exec(
            "git init -q /r && cd /r && mkdir -p d/e && touch f d/g d/e/h && \
             git add ./d && git status -s; \
             git restore --staged d/e && echo - && git status --short; \
             git reset . && echo - && git status -s; \
             git add f d/g && git commit -qm x && touch new && git add -u && echo - && git status -s; \
             git reset HEAD -- f && echo - && git status -s",
        )
        .await
        .unwrap();
    assert_eq!(
        r.stdout,
        "A  d/e/h\nA  d/g\n?? f\n-\nA  d/g\n?? d/e/h\n?? f\n-\n?? d/e/h\n?? d/g\n?? f\n\
         -\nA  d/g\nA  f\n?? d/e/h\n?? new\n-\nA  d/g\n?? d/e/h\n?? new\n",
        "{}",
        r.stderr
    );
}

#[tokio::test]
async fn grep_reads_a_pattern() {
    let mut bash = git_bash();
    let r = bash
        .exec(
            "git init -q /r && cd /r && printf 'foo 1 bar\\nfoo\\n' > f && git add f && \
             git grep 'foo.*bar'; git grep '^foo$'; git grep '\\('",
        )
        .await
        .unwrap();
    assert_eq!(r.stdout, "f:1:foo 1 bar\nf:2:foo\n");
    assert_eq!(r.exit_code, 128, "{}", r.stderr);
}
