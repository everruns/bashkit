//! Repositories with virtual folders in them: read-only mounts, files that do
//! not exist until they are read, tools of an MCP server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use bashkit::{
    Bash, DirEntry, FileSystem, FileType, FsBackend, InMemoryFs, Metadata, PosixFs, ReadOnlyFs,
    Result, async_trait,
};
use bashkit_git::Git;

fn shell(fs: Arc<dyn FileSystem>) -> Bash {
    let git = Git::new().author("A", "a@example.com");
    Bash::builder()
        .fs(fs)
        .command("git", git)
        .fixed_epoch(1_750_000_000)
        .build()
}

async fn run(bash: &mut Bash, script: &str) -> String {
    let out = bash.exec(script).await.expect("shell");
    assert_eq!(out.exit_code, 0, "{script}\n{}{}", out.stdout, out.stderr);
    out.stdout.to_string()
}

/// `N.txt` holds the text of the number N. Nothing is stored.
#[derive(Default)]
struct Numbers {
    reads: AtomicUsize,
}

fn denied() -> bashkit::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "made up, can't be changed",
    )
    .into()
}

fn number(path: &Path) -> Option<u32> {
    let n = path
        .to_str()?
        .strip_prefix('/')?
        .strip_suffix(".txt")?
        .parse()
        .ok()?;
    (1..=300).contains(&n).then_some(n)
}

fn text(n: u32) -> Vec<u8> {
    format!("{n} squared is {}\n", n * n).into_bytes()
}

#[async_trait]
impl FsBackend for Numbers {
    async fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        number(path)
            .map(text)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound).into())
    }
    async fn write(&self, _: &Path, _: &[u8]) -> Result<()> {
        Err(denied())
    }
    async fn append(&self, _: &Path, _: &[u8]) -> Result<()> {
        Err(denied())
    }
    async fn mkdir(&self, _: &Path, _: bool) -> Result<()> {
        Err(denied())
    }
    async fn remove(&self, _: &Path, _: bool) -> Result<()> {
        Err(denied())
    }
    async fn stat(&self, path: &Path) -> Result<Metadata> {
        let (file_type, size, mode) = match number(path) {
            Some(n) => (FileType::File, text(n).len() as u64, 0o444),
            None if path == Path::new("/") => (FileType::Directory, 0, 0o555),
            None => return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into()),
        };
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        Ok(Metadata {
            file_type,
            size,
            mode,
            modified: time,
            created: time,
            ..Default::default()
        })
    }
    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        for n in 1..=300 {
            let name = format!("{n}.txt");
            out.push(DirEntry {
                metadata: self.stat(&path.join(&name)).await?,
                name,
            });
        }
        Ok(out)
    }
    async fn exists(&self, path: &Path) -> Result<bool> {
        Ok(self.stat(path).await.is_ok())
    }
    async fn rename(&self, _: &Path, _: &Path) -> Result<()> {
        Err(denied())
    }
    async fn copy(&self, _: &Path, _: &Path) -> Result<()> {
        Err(denied())
    }
    async fn symlink(&self, _: &Path, _: &Path) -> Result<()> {
        Err(denied())
    }
    async fn read_link(&self, _: &Path) -> Result<PathBuf> {
        Err(denied())
    }
    async fn chmod(&self, _: &Path, _: u32) -> Result<()> {
        Err(denied())
    }
}

#[tokio::test]
async fn made_up_files_can_be_committed() {
    let mut bash = shell(Arc::new(InMemoryFs::new()));
    run(
        &mut bash,
        "git init -q -b main /r; cd /r; echo hi > a; mkdir numbers",
    )
    .await;
    let numbers = Arc::new(Numbers::default());
    let mounted: Arc<dyn FileSystem> = Arc::new(PosixFs::new(Shared(numbers.clone())));
    bash.mount("/r/numbers", mounted).expect("mount");
    let out = run(&mut bash, "git add -A; git commit -qm all; git ls-files | wc -l; git show HEAD:numbers/12.txt; git status --porcelain").await;
    assert_eq!(out, "301\n12 squared is 144\n");
    // Their id is the one git gives to these bytes.
    let out = run(
        &mut bash,
        "git rev-parse HEAD:numbers/7.txt; printf '7 squared is 49\\n' | git hash-object --stdin",
    )
    .await;
    let ids: Vec<&str> = out.lines().collect();
    assert_eq!(ids[0], ids[1]);
    // Without the folder the files are gone, and come back as real ones.
    bash.unmount("/r/numbers").expect("unmount");
    let out = run(&mut bash, "git status --porcelain | wc -l; git checkout -q -- numbers; cat numbers/300.txt; git status --porcelain").await;
    assert_eq!(out, "300\n300 squared is 90000\n");
}

/// A reference that can be mounted while the test looks at it.
struct Shared(Arc<Numbers>);

macro_rules! forward {
    ($($name:ident($($arg:ident: $type:ty),*) -> $out:ty;)*) => {
        #[async_trait]
        impl FsBackend for Shared {
            $(async fn $name(&self, $($arg: $type),*) -> $out { self.0.$name($($arg),*).await })*
        }
    };
}

forward! {
    read(path: &Path) -> Result<Vec<u8>>;
    write(path: &Path, data: &[u8]) -> Result<()>;
    append(path: &Path, data: &[u8]) -> Result<()>;
    mkdir(path: &Path, all: bool) -> Result<()>;
    remove(path: &Path, all: bool) -> Result<()>;
    stat(path: &Path) -> Result<Metadata>;
    read_dir(path: &Path) -> Result<Vec<DirEntry>>;
    exists(path: &Path) -> Result<bool>;
    rename(from: &Path, to: &Path) -> Result<()>;
    copy(from: &Path, to: &Path) -> Result<()>;
    symlink(target: &Path, link: &Path) -> Result<()>;
    read_link(path: &Path) -> Result<PathBuf>;
    chmod(path: &Path, mode: u32) -> Result<()>;
}

/// `status` must not read three hundred remote files each time.
#[tokio::test]
async fn unchanged_files_are_not_read_again() {
    let mut bash = shell(Arc::new(InMemoryFs::new()));
    run(&mut bash, "git init -q -b main /r; cd /r; mkdir numbers").await;
    let numbers = Arc::new(Numbers::default());
    bash.mount(
        "/r/numbers",
        Arc::new(PosixFs::new(Shared(numbers.clone()))),
    )
    .expect("mount");
    run(&mut bash, "git add -A; git commit -qm all").await;
    let before = numbers.reads.load(Ordering::SeqCst);
    assert!(
        (300..=310).contains(&before),
        "{before} reads to add 300 files"
    );
    run(
        &mut bash,
        "git status; git diff; git diff HEAD; git log --stat | tail -1",
    )
    .await;
    assert_eq!(numbers.reads.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn a_folder_that_cannot_change_is_an_error_and_not_a_mess() {
    let mut bash = shell(Arc::new(InMemoryFs::new()));
    let script = "git init -q -b main /r; cd /r; mkdir numbers; echo mine > numbers/5.txt; echo a > a; git add .; git commit -qm one
        echo b > a; echo other > numbers/5.txt; git commit -qam two; git checkout -q HEAD~1";
    run(&mut bash, script).await;
    bash.mount("/r/numbers", Arc::new(PosixFs::new(Numbers::default())))
        .expect("mount");
    let out = bash
        .exec("git checkout -f main; echo $?; git fsck")
        .await
        .expect("shell");
    assert_ne!(
        out.stdout.lines().next(),
        Some("0"),
        "{}{}",
        out.stdout,
        out.stderr
    );
    assert!(out.stderr.contains("numbers/5.txt"), "{}", out.stderr);
    // The repository goes on working where it can.
    bash.unmount("/r/numbers").expect("unmount");
    assert_eq!(
        run(
            &mut bash,
            "git checkout -q -f main; cat a numbers/5.txt; git status -s"
        )
        .await,
        "b\nother\n"
    );
}

/// All questions work in a repository that can only be read; changes fail and
/// leave nothing behind.
#[tokio::test]
async fn a_read_only_repository() {
    let inner: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let script = "git init -q -b main /r; cd /r; for i in 1 2 3; do seq $i 40 > a; git add a; git commit -qm c$i; done; git branch side HEAD~1; echo x >> a";
    run(&mut shell(inner.clone()), script).await;
    let mut bash = shell(Arc::new(InMemoryFs::new()));
    bash.mount("/m", Arc::new(ReadOnlyFs::new(inner.clone())))
        .expect("mount");
    let questions = "git status -s; git log --oneline | wc -l; git diff --stat; git blame -s a | head -1 | cut -c1-8; \
                     git show side:a | head -1; git grep -c 40; git branch; git stash list; git fsck; git describe --always; git shortlog -s HEAD";
    let there = run(&mut shell(inner.clone()), &format!("cd /r; {questions}")).await;
    assert_eq!(
        run(&mut bash, &format!("cd /m/r; {questions}")).await,
        there
    );
    let before = run(
        &mut shell(inner.clone()),
        "cd /r; find . -type f | sort | xargs cat | sha256sum; find .",
    )
    .await;
    for change in [
        "git add a",
        "git commit -qam x",
        "git checkout -q side",
        "git branch new",
        "git tag t",
        "git stash",
        "git gc",
        "git reset --hard",
        "git merge side~1 --no-ff",
        "git config a.b c",
    ] {
        let out = bash.exec(change).await.expect("shell");
        assert!(
            out.exit_code != 0 || ["git merge side~1 --no-ff", "git gc"].contains(&change),
            "{change}: {}{}",
            out.stdout,
            out.stderr
        );
        // It says where.
        assert!(
            !out.stderr.contains("denied")
                || ["'/m/r/.git/", "create file a"]
                    .iter()
                    .any(|w| out.stderr.contains(w)),
            "{change}: {}",
            out.stderr
        );
    }
    assert_eq!(
        run(
            &mut shell(inner),
            "cd /r; find . -type f | sort | xargs cat | sha256sum; find ."
        )
        .await,
        before
    );
}

/// A repository is part of the files that a snapshot of the shell keeps.
#[tokio::test]
async fn a_snapshot_holds_the_repository() {
    let mut bash = shell(Arc::new(InMemoryFs::new()));
    run(
        &mut bash,
        "git init -q -b main /r; cd /r; echo a > a; git add .; git commit -qm one",
    )
    .await;
    let kept = bash.snapshot().expect("snapshot");
    run(
        &mut bash,
        "echo b > a; git commit -qam two; git branch gone; git gc -q",
    )
    .await;
    bash.restore_snapshot(&kept).expect("restore");
    assert_eq!(
        run(
            &mut bash,
            "cd /r; git log --format=%s; cat a; git status -s; git branch; git fsck"
        )
        .await,
        "one\na\n* main\n"
    );
}

/// Two shells on one file system see each other's work.
#[tokio::test]
async fn two_shells_share_a_repository() {
    let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let (mut one, mut two) = (shell(fs.clone()), shell(fs));
    run(
        &mut one,
        "git init -q -b main /r; cd /r; echo a > a; git add .; git commit -qm one",
    )
    .await;
    run(&mut two, "cd /r; git worktree add -q /side -b side; cd /side; echo b > b; git add .; git commit -qm two").await;
    assert_eq!(
        run(&mut one, "git merge -q side; ls; git log --format=%s").await,
        "a\nb\ntwo\none\n"
    );
}

/// What an MCP server offers can be kept in git: its tools' help as files,
/// its resources as they were at a commit.
#[tokio::test]
async fn an_mcp_server_in_the_working_tree() {
    use bashkit::mcpfs::testing::FixtureClient;
    use bashkit::{McpMount, McpServer};
    let mount = McpMount::single(McpServer::client(
        "demo",
        Arc::new(FixtureClient::new("demo")),
    ));
    let git = Git::new().author("A", "a@example.com");
    let mut bash = Bash::builder()
        .mcp_mount("/r/mcp", mount)
        .command("git", git)
        .fixed_epoch(1_750_000_000)
        .build();
    let out = run(&mut bash, "git init -q -b main /r; cd /r; git add mcp/tools mcp/skills; git commit -qm tools; git ls-files -s | cut -c1-6 | sort -u").await;
    assert_eq!(out, "100644\n100755\n");
    let out = run(&mut bash, "for f in $(git ls-files mcp/tools); do git show HEAD:$f | cmp - $f || echo $f; done; git status --porcelain -- mcp/tools").await;
    assert_eq!(out, "");
    // One resource of this server fails when it is read.
    let out = bash.exec("git add -A").await.expect("shell");
    assert_eq!(out.exit_code, 128);
    assert!(out.stderr.contains("foo/a/unreadable"), "{}", out.stderr);
    let out = run(
        &mut bash,
        "git add -A -- . ':!*unreadable'; git commit -qm rest; git fsck; git status --porcelain",
    )
    .await;
    assert_eq!(out, "?? mcp/resources/foo/a/unreadable\n");
}
