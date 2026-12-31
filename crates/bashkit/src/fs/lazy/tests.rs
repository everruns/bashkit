use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::fs::{FileSystem, PosixFs};
use crate::time_compat::UNIX_EPOCH;

/// In-memory provider that records every call.
#[derive(Default)]
struct Tree {
    dirs: HashMap<String, Option<Vec<LazyDirEntry>>>,
    files: HashMap<String, Option<LazyFileContent>>,
    calls: Mutex<Vec<String>>,
    /// Number of upcoming calls that fail.
    fail_next: AtomicUsize,
    /// Number of upcoming calls that never complete.
    hang_next: AtomicUsize,
    /// When set, calls wait until notified (after recording themselves).
    gate: Option<Arc<tokio::sync::Notify>>,
    refuse: AtomicBool,
}

impl Tree {
    fn new() -> Self {
        Self::default()
            .dir(
                "/",
                vec![
                    LazyDirEntry::dir("src"),
                    LazyDirEntry::file("README").with_size(6),
                ],
            )
            .dir(
                "/src",
                vec![
                    LazyDirEntry::file("a.txt").with_size(2),
                    LazyDirEntry::dir("lib"),
                ],
            )
            .dir("/src/lib", vec![LazyDirEntry::file("b.txt")])
            .file("/README", b"hello\n")
            .file("/src/a.txt", b"a\n")
            .file("/src/lib/b.txt", b"bee\n")
    }

    fn dir(mut self, path: &str, entries: Vec<LazyDirEntry>) -> Self {
        self.dirs.insert(path.into(), Some(entries));
        self
    }

    fn missing_dir(mut self, path: &str) -> Self {
        self.dirs.insert(path.into(), None);
        self
    }

    fn file(mut self, path: &str, content: &[u8]) -> Self {
        self.files
            .insert(path.into(), Some(LazyFileContent::Bytes(content.to_vec())));
        self
    }

    fn content(mut self, path: &str, content: Option<LazyFileContent>) -> Self {
        self.files.insert(path.into(), content);
        self
    }

    fn gated(mut self, gate: Arc<tokio::sync::Notify>) -> Self {
        self.gate = Some(gate);
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }

    async fn enter(&self, call: String) -> Result<()> {
        self.calls.lock().unwrap().push(call);
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        if take(&self.hang_next) {
            std::future::pending::<()>().await;
        }
        if take(&self.fail_next) {
            return Err(IoError::other("backend down").into());
        }
        Ok(())
    }
}

fn take(counter: &AtomicUsize) -> bool {
    let mut n = counter.load(Ordering::SeqCst);
    while n > 0 {
        match counter.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(current) => n = current,
        }
    }
    false
}

#[async_trait]
impl LazyProvider for Tree {
    async fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Option<Vec<LazyDirEntry>>> {
        assert_eq!(max_entries, MAX_DIR_ENTRIES);
        let path = path.to_str().unwrap().to_owned();
        self.enter(format!("readDir {path}")).await?;
        Ok(self.dirs.get(&path).cloned().flatten())
    }

    async fn read_file(&self, path: &Path, max_bytes: u64) -> Result<Option<LazyFileContent>> {
        let path = path.to_str().unwrap().to_owned();
        self.enter(format!("readFile {path} {max_bytes}")).await?;
        Ok(self.files.get(&path).cloned().flatten())
    }

    fn check_fetch(&self) -> Result<()> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(IoError::new(ErrorKind::WouldBlock, "refused").into());
        }
        Ok(())
    }
}

const LIMIT: u64 = crate::fs::limits::DEFAULT_MAX_FILE_SIZE;

fn lazy(tree: Tree) -> (LazyFs<Arc<Tree>>, Arc<Tree>) {
    let tree = Arc::new(tree);
    (LazyFs::new(tree.clone()), tree)
}

fn kind(result: Result<impl Sized>) -> ErrorKind {
    match result {
        Err(Error::Io(e)) => e.kind(),
        Err(other) => panic!("expected an I/O error, got {other}"),
        Ok(_) => panic!("expected an error"),
    }
}

fn message(result: Result<impl Sized>) -> String {
    match result {
        Err(e) => e.to_string(),
        Ok(_) => panic!("expected an error"),
    }
}

#[tokio::test]
async fn loads_on_demand_and_caches() {
    let (fs, tree) = lazy(Tree::new());
    assert!(tree.calls().is_empty());

    let content = fs.read(Path::new("/src/a.txt")).await.unwrap();
    assert_eq!(content, b"a\n");
    assert_eq!(
        tree.calls(),
        [
            "readDir /",
            "readDir /src",
            &*format!("readFile /src/a.txt {LIMIT}")
        ]
    );

    fs.read(Path::new("/src/./a.txt")).await.unwrap();
    fs.read_dir(Path::new("/src")).await.unwrap();
    assert_eq!(
        tree.calls().len(),
        3,
        "everything was served from the cache"
    );
}

#[tokio::test]
async fn stat_uses_declared_metadata_until_read() {
    let modified = UNIX_EPOCH + Duration::from_secs(1_000);
    let tree = Tree::new().dir(
        "/",
        vec![
            LazyDirEntry::file("f")
                .with_size(99)
                .with_mode(0o600)
                .with_modified(modified),
            LazyDirEntry::file("big_mode").with_mode(0o170_000),
            LazyDirEntry::dir("d").with_size(5),
        ],
    );
    let (fs, tree) = lazy(tree.file("/f", b"short"));

    let meta = fs.stat(Path::new("/f")).await.unwrap();
    assert_eq!((meta.size, meta.mode, meta.modified), (99, 0o600, modified));
    assert_eq!(fs.stat(Path::new("/big_mode")).await.unwrap().mode, 0o644);
    let dir = fs.stat(Path::new("/d")).await.unwrap();
    assert!(dir.file_type.is_dir());
    assert_eq!((dir.size, dir.mode), (0, 0o755));
    assert_eq!(tree.calls(), ["readDir /"]);

    fs.read(Path::new("/f")).await.unwrap();
    assert_eq!(fs.stat(Path::new("/f")).await.unwrap().size, 5);
    let listed = fs.read_dir(Path::new("/")).await.unwrap();
    assert_eq!(
        listed.iter().find(|e| e.name == "f").unwrap().metadata.size,
        5
    );
}

#[tokio::test]
async fn undeclared_paths_never_reach_the_provider() {
    let (fs, tree) = lazy(Tree::new().dir("/nodir", vec![]).file("/src/ghost", b"x"));

    assert_eq!(
        kind(fs.read(Path::new("/src/ghost")).await),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(fs.read_dir(Path::new("/nodir")).await),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(fs.stat(Path::new("/nodir/x")).await),
        ErrorKind::NotFound
    );
    assert!(!fs.exists(Path::new("/src/ghost")).await.unwrap());
    assert!(!fs.exists(Path::new("/README/x")).await.unwrap());
    assert_eq!(tree.calls(), ["readDir /", "readDir /src"]);
}

#[tokio::test]
async fn invalid_entry_names_fail_the_listing() {
    let long = "x".repeat(300);
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "a\0b",
        "a\u{1}b",
        "a\u{202e}b",
        long.as_str(),
    ] {
        let tree = Tree::new().dir("/", vec![LazyDirEntry::file(name)]);
        let (fs, _) = lazy(tree);
        let err = message(fs.read_dir(Path::new("/")).await);
        assert!(err.contains("invalid entry name"), "{name:?}: {err}");
    }
}

#[tokio::test]
async fn listings_are_sorted_and_deduplicated() {
    let tree = Tree::new().dir(
        "/",
        vec![
            LazyDirEntry::file("b").with_size(1),
            LazyDirEntry::file("a"),
            LazyDirEntry::dir("b"),
        ],
    );
    let (fs, _) = lazy(tree);
    let entries = fs.read_dir(Path::new("/")).await.unwrap();
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(entries[1].metadata.file_type.is_file(), "first entry wins");
}

#[tokio::test]
async fn oversized_listings_are_rejected() {
    let entries = (0..=MAX_DIR_ENTRIES)
        .map(|i| LazyDirEntry::file(format!("f{i}")))
        .collect();
    let (fs, _) = lazy(Tree::new().dir("/", entries));
    let err = message(fs.read_dir(Path::new("/")).await);
    assert!(err.contains("more than 100000 entries"), "{err}");
}

/// "No match" would hand the pattern on as a name (#3360).
#[tokio::test]
async fn a_glob_over_an_oversized_listing_ends_the_script() {
    let many = |n| {
        (0..n)
            .map(|i| LazyDirEntry::file(format!("f{i}")))
            .collect()
    };
    let tree = Tree::new()
        .dir("/big", many(MAX_DIR_ENTRIES + 1))
        .dir(
            "/",
            vec![LazyDirEntry::dir("big"), LazyDirEntry::dir("gone")],
        )
        .missing_dir("/gone");
    let (fs, _) = lazy(tree);
    let mut bash = crate::Bash::new();
    bash.mount("/m", Arc::new(PosixFs::new(fs))).unwrap();
    for script in [
        "echo /m/big/*",
        "echo /m/*/f1",
        "shopt -s globstar; echo /m/**",
        "for f in /m/big/f*; do echo $f; done",
        "a=(/m/big/*); echo ${#a[@]}",
    ] {
        let error = bash.exec(script).await.map(|r| r.stdout.to_string());
        let error = error.expect_err(script).to_string();
        assert!(
            error.contains("more than 100000 entries"),
            "{script}: {error}"
        );
    }
    // A directory that can't be read has no matches, as in bash.
    let result = bash.exec("echo /m/gone/* /m/no/*").await.unwrap();
    assert_eq!(result.stdout, "/m/gone/* /m/no/*\n");
    // `zip -r` made an archive without the files.
    let result = bash
        .exec("zip -r /tmp/a.zip /m/big; ls /tmp/a.zip")
        .await
        .unwrap();
    assert!(result.stderr.contains("zip: /m/big: "), "{}", result.stderr);
    assert!(!result.stdout.contains("a.zip"), "{}", result.stdout);
}

#[tokio::test]
async fn oversized_files_are_rejected() {
    let tree = Tree::new()
        .dir(
            "/",
            vec![
                LazyDirEntry::file("declared").with_size(LIMIT + 1),
                LazyDirEntry::file("refused"),
                LazyDirEntry::file("returned"),
            ],
        )
        .content(
            "/refused",
            Some(LazyFileContent::TooLarge { size: LIMIT * 3 }),
        )
        .file("/returned", &vec![b'x'; LIMIT as usize + 1]);
    let (fs, tree) = lazy(tree);

    for path in ["/declared", "/refused", "/returned"] {
        let path = Path::new(path);
        assert_eq!(kind(fs.read(path).await), ErrorKind::FileTooLarge);
        assert_eq!(kind(fs.read(path).await), ErrorKind::FileTooLarge);
    }
    assert_eq!(
        fs.stat(Path::new("/refused")).await.unwrap().size,
        LIMIT * 3
    );
    assert_eq!(
        fs.stat(Path::new("/returned")).await.unwrap().size,
        LIMIT + 1
    );
    assert_eq!(tree.count(&format!("readFile /declared {LIMIT}")), 0);
    assert_eq!(tree.count(&format!("readFile /refused {LIMIT}")), 1);
    assert_eq!(tree.count(&format!("readFile /returned {LIMIT}")), 1);
}

#[tokio::test]
async fn missing_paths_disappear_from_stat_exists_and_listings() {
    let tree = Tree::new()
        .content("/src/a.txt", None)
        .missing_dir("/src/lib");
    let (fs, tree) = lazy(tree);
    assert_eq!(fs.read_dir(Path::new("/src")).await.unwrap().len(), 2);

    assert_eq!(
        kind(fs.read(Path::new("/src/a.txt")).await),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(fs.read_dir(Path::new("/src/lib")).await),
        ErrorKind::NotFound
    );
    for path in ["/src/a.txt", "/src/lib"] {
        assert_eq!(kind(fs.stat(Path::new(path)).await), ErrorKind::NotFound);
        assert!(!fs.exists(Path::new(path)).await.unwrap());
    }
    assert!(fs.read_dir(Path::new("/src")).await.unwrap().is_empty());

    // Cached negatively: no further calls.
    let calls = tree.calls().len();
    assert_eq!(
        kind(fs.read(Path::new("/src/a.txt")).await),
        ErrorKind::NotFound
    );
    assert_eq!(tree.calls().len(), calls);
}

#[tokio::test]
async fn concurrent_first_reads_share_one_call() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (fs, tree) = lazy(Tree::new().gated(gate.clone()));
    let read = || fs.read(Path::new("/README"));
    let release = async {
        while tree.count(&format!("readFile /README {LIMIT}")) == 0 {
            gate.notify_waiters();
            tokio::task::yield_now().await;
        }
        gate.notify_waiters();
    };
    let (a, b, c, ()) = tokio::join!(read(), read(), read(), release);
    for content in [a, b, c] {
        assert_eq!(content.unwrap(), b"hello\n");
    }
    assert_eq!(tree.count(&format!("readFile /README {LIMIT}")), 1);
}

#[tokio::test]
async fn concurrent_reads_share_a_failure_and_later_reads_retry() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (fs, tree) = lazy(Tree::new().gated(gate.clone()));
    let call = format!("readFile /README {LIMIT}");
    // Resolve the listing first so only the file call is gated below.
    let release = async {
        while tree.count(&call) == 0 {
            gate.notify_waiters();
            tokio::task::yield_now().await;
        }
        // Let the waiters queue behind the first call before it fails.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        tree.fail_next.store(1, Ordering::SeqCst);
        gate.notify_waiters();
    };
    let read = || fs.read(Path::new("/README"));
    let (a, b, ()) = tokio::join!(read(), read(), release);
    for result in [a, b] {
        assert!(message(result).contains("backend down"));
    }
    assert_eq!(tree.count(&call), 1, "the failure was shared");

    let retry = async {
        let content = fs.read(Path::new("/README")).await;
        content.unwrap()
    };
    let release = async {
        while tree.count(&call) < 2 {
            gate.notify_waiters();
            tokio::task::yield_now().await;
        }
        gate.notify_waiters();
    };
    let (content, ()) = tokio::join!(retry, release);
    assert_eq!(content, b"hello\n");
}

#[tokio::test]
async fn dropped_calls_are_not_cached_and_retry() {
    let (fs, tree) = lazy(Tree::new());
    fs.read_dir(Path::new("/")).await.unwrap();
    tree.hang_next.store(1, Ordering::SeqCst);

    let pending =
        crate::time_compat::timeout(Duration::from_millis(20), fs.read(Path::new("/README"))).await;
    assert!(
        pending.is_err(),
        "the hanging call was dropped by the deadline"
    );
    assert!(fs.inflight.map().is_empty());

    assert_eq!(fs.read(Path::new("/README")).await.unwrap(), b"hello\n");
    assert_eq!(tree.count(&format!("readFile /README {LIMIT}")), 2);
}

#[tokio::test]
async fn refused_fetches_still_serve_cached_content() {
    let (fs, tree) = lazy(Tree::new());
    fs.read(Path::new("/README")).await.unwrap();
    tree.refuse.store(true, Ordering::SeqCst);

    assert_eq!(fs.read(Path::new("/README")).await.unwrap(), b"hello\n");
    assert!(fs.exists(Path::new("/src")).await.unwrap());
    assert_eq!(
        kind(fs.read_dir(Path::new("/src")).await),
        ErrorKind::WouldBlock
    );
    assert_eq!(
        kind(fs.read(Path::new("/src/a.txt")).await),
        ErrorKind::WouldBlock
    );
    assert_eq!(tree.calls().len(), 2);
}

#[tokio::test]
async fn mutations_are_read_only() {
    let (fs, tree) = lazy(Tree::new());
    let backend = &fs;
    let readme = Path::new("/README");
    for result in [
        backend.write(readme, b"x").await,
        backend.append(readme, b"x").await,
        backend.mkdir(Path::new("/new"), true).await,
        backend.remove(readme, false).await,
        backend.rename(readme, Path::new("/b")).await,
        backend.copy(readme, Path::new("/b")).await,
        backend.symlink(readme, Path::new("/b")).await,
        backend.chmod(readme, 0o600).await,
        backend.set_modified_time(readme, UNIX_EPOCH).await,
    ] {
        assert_eq!(kind(result), ErrorKind::PermissionDenied);
    }
    let posix = PosixFs::new(LazyFs::new(tree.clone()));
    assert_eq!(
        kind(posix.write_file(readme, b"x").await),
        ErrorKind::PermissionDenied
    );
    assert_eq!(posix.read_file(readme).await.unwrap(), b"hello\n");
    assert_eq!(fs.read(readme).await.unwrap(), b"hello\n");
    assert_eq!(
        kind(backend.read_link(readme).await),
        ErrorKind::InvalidInput
    );
    assert_eq!(backend.usage().total_bytes, 0);
    assert!(!tree.calls().is_empty());
}

#[tokio::test]
async fn bounded_reads_charge_before_returning() {
    let (fs, _) = lazy(Tree::new());
    let backend = &fs;

    assert_eq!(
        kind(backend.read_dir_limited(Path::new("/"), 1).await),
        ErrorKind::StorageFull
    );
    assert_eq!(
        backend
            .read_dir_limited(Path::new("/"), 2)
            .await
            .unwrap()
            .len(),
        2
    );

    let charged = AtomicUsize::new(0);
    let charge = |bytes: usize| -> Result<()> {
        charged.fetch_add(bytes, Ordering::SeqCst);
        Ok(())
    };
    backend
        .read_bounded(Path::new("/README"), Some(&charge))
        .await
        .unwrap();
    assert_eq!(charged.load(Ordering::SeqCst), 6);
    backend
        .read_dir_bounded(Path::new("/"), Some(&charge))
        .await
        .unwrap();
    assert!(charged.load(Ordering::SeqCst) > 6);

    let reject = |_: usize| -> Result<()> { Err(IoError::other("over budget").into()) };
    assert!(
        message(
            backend
                .read_bounded(Path::new("/README"), Some(&reject))
                .await
        )
        .contains("over budget")
    );
    assert!(
        message(
            backend
                .read_dir_bounded(Path::new("/"), Some(&reject))
                .await
        )
        .contains("over budget")
    );
}

/// Compared as strings: `Path` equality hides `\` separators on Windows.
#[tokio::test]
async fn windows_containment_provider_paths_use_forward_slashes() {
    let (fs, tree) = lazy(Tree::new());
    fs.read(Path::new("/src/../src/lib/./b.txt")).await.unwrap();
    assert_eq!(
        tree.calls(),
        [
            "readDir /",
            "readDir /src",
            "readDir /src/lib",
            &*format!("readFile /src/lib/b.txt {LIMIT}"),
        ]
    );
}

#[test]
fn cache_evicts_oldest_file_over_byte_budget() {
    let limits = FsLimits::new().max_total_bytes(10);
    let mut cache = Cache::default();
    cache.insert_file("/a".into(), Arc::new(vec![0; 6]), &limits);
    cache.insert_file("/b".into(), Arc::new(vec![0; 6]), &limits);
    assert!(!cache.files.contains_key(Path::new("/a")));
    assert!(cache.files.contains_key(Path::new("/b")));
    assert_eq!(cache.file_bytes, 6);
}

#[tokio::test]
async fn file_cache_respects_budgets_smaller_than_one_file() {
    for limits in [
        FsLimits::new().max_total_bytes(2),
        FsLimits::new().max_file_count(0),
    ] {
        let fs = LazyFs::with_limits(Tree::new(), limits.clone());
        assert_eq!(fs.read(Path::new("/README")).await.unwrap(), b"hello\n");
        let cache = fs.cache();
        assert!(cache.file_bytes <= limits.max_total_bytes);
        assert!(cache.files.len() as u64 <= limits.max_file_count);
    }
}

#[tokio::test]
async fn uncached_concurrent_reads_still_share_one_provider_call() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let tree = Arc::new(Tree::new().gated(gate.clone()));
    let fs = LazyFs::with_limits(tree.clone(), FsLimits::new().max_file_count(0));
    let read = || fs.read(Path::new("/README"));
    let release = async {
        while tree.count(&format!("readFile /README {LIMIT}")) == 0 {
            gate.notify_waiters();
            tokio::task::yield_now().await;
        }
        // Wait until both reads have joined the file flight, rather than
        // only sharing the parent directory request.
        while !fs
            .inflight
            .map()
            .get(&(Op::ReadFile, PathBuf::from("/README")))
            .is_some_and(|flight| Arc::strong_count(flight) >= 3)
        {
            tokio::task::yield_now().await;
        }
        gate.notify_waiters();
    };
    let (a, b, ()) = crate::time_compat::timeout(Duration::from_secs(5), async {
        tokio::join!(read(), read(), release)
    })
    .await
    .expect("shared read must finish");
    assert_eq!(a.unwrap(), b"hello\n");
    assert_eq!(b.unwrap(), b"hello\n");
    assert!(fs.cache().files.is_empty());
    assert_eq!(tree.count(&format!("readFile /README {LIMIT}")), 1);
}

#[tokio::test]
async fn over_limit_paths_are_rejected_before_provider_lookup() {
    let (fs, tree) = lazy(Tree::new());
    for path in [
        format!("/{}", "d/".repeat(200)),
        format!("/{}", "x".repeat(5000)),
    ] {
        let path = Path::new(&path);
        assert_eq!(kind(fs.stat(path).await), ErrorKind::InvalidInput);
        assert_eq!(kind(fs.read(path).await), ErrorKind::InvalidInput);
        assert_eq!(kind(fs.read_dir(path).await), ErrorKind::InvalidInput);
        assert_eq!(kind(fs.exists(path).await), ErrorKind::InvalidInput);
    }
    assert!(tree.calls().is_empty());
}

#[tokio::test]
async fn queued_waiters_keep_their_failure_when_a_retry_populates_the_cache() {
    let (fs, _) = lazy(Tree::new());
    fs.read_dir(Path::new("/")).await.unwrap();
    let path = Path::new("/README");
    let entry = fs.inflight.entry(Op::ReadFile, path);
    let mut outcome = entry.lock.lock().await;
    let waiting = fs.read(path);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    entry.fail(&mut outcome, &IoError::other("first call failed").into());
    // A later request has its own flight and may finish before the original
    // waiter is scheduled. It must not replace that waiter's failure.
    fs.cache()
        .insert_file(path.into(), Arc::new(b"retry".to_vec()), &fs.limits);
    drop(outcome);
    assert!(message(waiting.await).contains("first call failed"));
    assert_eq!(fs.read(path).await.unwrap(), b"retry");
}
