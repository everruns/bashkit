//! Scripts over a `LazyFs` mount: on-demand loading, read-only behavior and
//! how the execution deadline interacts with pending provider calls.

use bashkit::{
    Bash, ExecOptions, LazyDirEntry, LazyFileContent, LazyFs, LazyProvider, PosixFs, async_trait,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Repo {
    dirs: HashMap<&'static str, Vec<LazyDirEntry>>,
    files: HashMap<&'static str, &'static str>,
    calls: Mutex<Vec<String>>,
    /// Number of upcoming `read_file` calls that never complete.
    hang_reads: AtomicUsize,
}

impl Repo {
    fn new() -> Arc<Self> {
        let dirs = HashMap::from([
            (
                "/",
                vec![
                    LazyDirEntry::dir("src"),
                    LazyDirEntry::file("README.md").with_size(8),
                ],
            ),
            (
                "/src",
                vec![
                    LazyDirEntry::file("main.rs").with_size(23),
                    LazyDirEntry::file("lib.rs").with_size(18),
                ],
            ),
        ]);
        let files = HashMap::from([
            ("/README.md", "# Repo\n\n"),
            ("/src/main.rs", "fn main() {} // TODO 1\n"),
            ("/src/lib.rs", "pub fn lib() {}\n\n\n"),
        ]);
        Arc::new(Self {
            dirs,
            files,
            calls: Mutex::new(Vec::new()),
            hang_reads: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn mount(self: &Arc<Self>, bash: &Bash) {
        bash.mount("/repo", Arc::new(PosixFs::new(LazyFs::new(self.clone()))))
            .unwrap();
    }
}

#[async_trait]
impl LazyProvider for Repo {
    async fn read_dir(
        &self,
        path: &Path,
        _max_entries: usize,
    ) -> bashkit::Result<Option<Vec<LazyDirEntry>>> {
        let path = path.to_str().unwrap();
        self.calls.lock().unwrap().push(format!("readDir {path}"));
        Ok(self.dirs.get(path).cloned())
    }

    async fn read_file(
        &self,
        path: &Path,
        _max_bytes: u64,
    ) -> bashkit::Result<Option<LazyFileContent>> {
        let path = path.to_str().unwrap();
        self.calls.lock().unwrap().push(format!("readFile {path}"));
        // Each test owns its `Repo`, so check-then-decrement cannot race.
        if self.hang_reads.load(Ordering::SeqCst) > 0 {
            self.hang_reads.fetch_sub(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
        Ok(self
            .files
            .get(path)
            .map(|text| LazyFileContent::Bytes(text.as_bytes().to_vec())))
    }
}

#[tokio::test]
async fn scripts_list_stat_and_read_on_demand() {
    let repo = Repo::new();
    let mut bash = Bash::new();
    repo.mount(&bash);
    assert!(repo.calls().is_empty(), "mounting fetches nothing");

    let r = bash
        .exec("ls /repo/src && stat -c %s /repo/src/main.rs")
        .await
        .unwrap();
    assert_eq!(r.stdout, "lib.rs\nmain.rs\n23\n", "{}", r.stderr);
    assert_eq!(repo.calls(), ["readDir /", "readDir /src"]);

    let r = bash
        .exec("test -e /repo/src/nope || echo missing; cat /repo/README.md")
        .await
        .unwrap();
    assert_eq!(r.stdout, "missing\n# Repo\n\n");
    assert_eq!(
        repo.calls().len(),
        3,
        "unknown paths never reach the provider"
    );
}

#[tokio::test]
async fn recursive_tools_walk_the_tree() {
    let repo = Repo::new();
    let mut bash = Bash::new();
    repo.mount(&bash);

    let r = bash.exec("grep -rl TODO /repo | sort").await.unwrap();
    assert_eq!(r.stdout, "/repo/src/main.rs\n", "{}", r.stderr);
    let r = bash.exec("find /repo -type f | sort").await.unwrap();
    assert_eq!(
        r.stdout,
        "/repo/README.md\n/repo/src/lib.rs\n/repo/src/main.rs\n"
    );
    let r = bash.exec("wc -l < /repo/src/lib.rs").await.unwrap();
    assert_eq!(r.stdout.trim(), "3");

    let reads = repo
        .calls()
        .iter()
        .filter(|c| c.starts_with("readFile"))
        .count();
    assert_eq!(reads, 3, "each file is fetched once");
}

#[tokio::test]
async fn mounts_are_read_only() {
    let repo = Repo::new();
    let mut bash = Bash::new();
    repo.mount(&bash);

    for script in [
        "echo x > /repo/README.md",
        "echo x >> /repo/README.md",
        "rm /repo/README.md",
        "mkdir /repo/new",
        "mv /repo/README.md /repo/other",
        "touch /repo/new_file",
    ] {
        let r = bash.exec(script).await.unwrap();
        assert_ne!(r.exit_code, 0, "{script} succeeded");
    }
    let r = bash.exec("cat /repo/README.md").await.unwrap();
    assert_eq!(r.stdout, "# Repo\n\n");
}

#[tokio::test]
async fn the_execution_deadline_drops_pending_calls_and_later_reads_retry() {
    let repo = Repo::new();
    let mut bash = Bash::new();
    repo.mount(&bash);
    repo.hang_reads.store(1, Ordering::SeqCst);

    let timed_out = bash
        .exec_with_options(
            "cat /repo/README.md",
            ExecOptions::new().timeout(Duration::from_millis(100)),
        )
        .await;
    assert!(
        matches!(
            timed_out,
            Err(bashkit::Error::ResourceLimit(
                bashkit::LimitExceeded::Timeout(_)
            ))
        ),
        "{timed_out:?}"
    );

    let r = bash.exec("cat /repo/README.md").await.unwrap();
    assert_eq!(r.stdout, "# Repo\n\n", "{}", r.stderr);
    let reads = repo
        .calls()
        .iter()
        .filter(|c| *c == "readFile /README.md")
        .count();
    assert_eq!(reads, 2, "the dropped call was not cached");
}
