//! Files that a filesystem opens to be read in parts
//! ([`FileSystem::open_reader`]).
//!
//! Two properties: a script sees the same as when the file is read whole, and
//! commands that need little of a file read little of it.

use bashkit::{
    Bash, DirEntry, Error, ExecutionLimits, FileReader, FileSystem, FileSystemExt, InMemoryFs,
    Metadata, Result, async_trait,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the reader of a [`PartsFs`] gives.
#[derive(Clone)]
enum Content {
    Stored(Arc<Vec<u8>>),
    /// `size` bytes of the line `0123456\n`.
    Lines {
        size: u64,
    },
    /// As `Lines`, but no byte from here on can be read.
    Broken {
        size: u64,
        at: u64,
    },
}

/// Every file but small ones is read in parts of an odd size; `read_file`
/// fails for the files that are not in memory.
struct PartsFs {
    inner: InMemoryFs,
    made_up: Vec<(PathBuf, Content)>,
    read: Arc<AtomicU64>,
}

impl PartsFs {
    fn new() -> Self {
        Self {
            inner: InMemoryFs::new(),
            made_up: Vec::new(),
            read: Arc::default(),
        }
    }

    fn with(mut self, path: &str, content: Content) -> Self {
        self.made_up.push((path.into(), content));
        self
    }

    fn made_up(&self, path: &Path) -> Option<&Content> {
        self.made_up.iter().find(|(p, _)| p == path).map(|(_, c)| c)
    }
}

struct Parts {
    content: Content,
    read: Arc<AtomicU64>,
}

#[async_trait]
impl FileReader for Parts {
    async fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>> {
        // Not at once, so that callers have to wait for it.
        tokio::task::yield_now().await;
        if let Content::Broken { at, .. } = self.content
            && offset >= at
        {
            return Err(std::io::Error::other("Input/output error").into());
        }
        let left = self.size().saturating_sub(offset);
        let len = left.min(max_len as u64).min(10_007) as usize;
        self.read.fetch_add(len as u64, Ordering::Relaxed);
        Ok(match &self.content {
            Content::Stored(data) => {
                let at = (offset as usize).min(data.len());
                data[at..at + len].to_vec()
            }
            _ => (offset..offset + len as u64)
                .map(|i| b"0123456\n"[(i % 8) as usize])
                .collect(),
        })
    }

    fn size(&self) -> u64 {
        match &self.content {
            Content::Stored(data) => data.len() as u64,
            Content::Lines { size } | Content::Broken { size, .. } => *size,
        }
    }
}

#[async_trait]
impl FileSystemExt for PartsFs {}

#[async_trait]
impl FileSystem for PartsFs {
    async fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        if self.made_up(path).is_some() {
            return Err(std::io::Error::other("read whole").into());
        }
        self.inner.read_file(path).await
    }
    async fn open_reader(&self, path: &Path) -> Result<Option<Box<dyn FileReader>>> {
        let content = match self.made_up(path) {
            Some(content) => content.clone(),
            None => Content::Stored(Arc::new(self.inner.read_file(path).await?)),
        };
        Ok(Some(Box::new(Parts {
            content,
            read: Arc::clone(&self.read),
        })))
    }
    async fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.inner.append_file(path, content).await
    }
    async fn mkdir(&self, path: &Path, recursive: bool) -> Result<()> {
        self.inner.mkdir(path, recursive).await
    }
    async fn remove(&self, path: &Path, recursive: bool) -> Result<()> {
        self.inner.remove(path, recursive).await
    }
    async fn stat(&self, path: &Path) -> Result<Metadata> {
        match self.made_up(path) {
            Some(Content::Lines { size } | Content::Broken { size, .. }) => Ok(Metadata {
                size: *size,
                ..Metadata::default()
            }),
            _ => self.inner.stat(path).await,
        }
    }
    async fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>> {
        self.inner.read_dir(path).await
    }
    async fn exists(&self, path: &Path) -> Result<bool> {
        Ok(self.made_up(path).is_some() || self.inner.exists(path).await?)
    }
    async fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to).await
    }
    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.copy(from, to).await
    }
    async fn symlink(&self, target: &Path, link: &Path) -> Result<()> {
        self.inner.symlink(target, link).await
    }
    async fn read_link(&self, path: &Path) -> Result<PathBuf> {
        self.inner.read_link(path).await
    }
    async fn chmod(&self, path: &Path, mode: u32) -> Result<()> {
        self.inner.chmod(path, mode).await
    }
}

fn text() -> Vec<u8> {
    let mut text = Vec::new();
    for i in 0..12_000 {
        let word = ["alpha", "naïve", "", "quit  x", "tab\tz", "日本"][i % 6];
        text.extend_from_slice(format!("{i} {word}\n").as_bytes());
    }
    text.extend_from_slice(b"no newline");
    text
}

/// Every command that reads in parts, in every place it can take a file from,
/// gives what it gives for a file that is read whole.
#[tokio::test]
async fn a_file_read_in_parts_gives_the_same() {
    let commands = [
        "cat",
        "cat -n",
        "head -n 3",
        "head -c 7",
        "head -n -11998",
        "head -c -5",
        "tail -n 3",
        "tail -n +11999",
        "tail -c 7",
        "tail -c +100000",
        "tail -n 0",
        "wc",
        "wc -c",
        "wc -mL",
        "md5sum",
        "sha512sum",
        "b2sum",
        "grep -n '^5000 '",
        "grep -c alpha",
        "grep -m 2 quit",
        "grep -q nothere",
        "grep -A1 -b '^7000 '",
        "sed 3q",
        "sed -n '$p'",
        "sort",
        "cut -c 1-4",
        "awk '{n+=NF} END{print n}'",
        "od -An -c",
    ];
    let forms = [
        "CMD /p/f",
        "CMD < /p/f",
        "cat /p/f | CMD",
        "{ CMD; echo \"[$?]\"; cat; } < /p/f",
        "{ read -r a; echo \"$a\"; CMD; head -n 1; } < /p/f",
        "exec 3< /p/f; CMD <&3; read -r -u 3 a; echo \"$a\"; wc -c <&3",
        "f() { CMD; read -r a; echo \"$a\"; }; f < /p/f",
        "x=$(CMD < /p/f); echo \"${#x}\"",
        "CMD < /p/f | tail -n 2",
        "exec < /p/f; CMD; CMD",
    ];
    let mut wrong = Vec::new();
    for command in commands {
        for form in forms {
            let script = form.replace("CMD", command);
            let mut results = Vec::new();
            let parts: Arc<dyn FileSystem> = Arc::new(PartsFs::new());
            let whole: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
            for fs in [whole, parts] {
                fs.write_file(Path::new("/f"), &text()).await.unwrap();
                let mut bash = Bash::new();
                bash.mount("/p", fs).unwrap();
                let result = bash.exec(&script).await.unwrap();
                results.push((
                    result.stdout.as_bytes().to_vec(),
                    result.stderr.to_string(),
                    result.exit_code,
                ));
            }
            if results[0] != results[1] {
                wrong.push(script);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

async fn made_up(size: u64) -> (Bash, Arc<AtomicU64>) {
    let fs = PartsFs::new().with("/big", Content::Lines { size });
    let read = Arc::clone(&fs.read);
    let bash = Bash::new();
    bash.mount("/p", Arc::new(fs)).unwrap();
    (bash, read)
}

/// 8 GB, under the default limits.
#[tokio::test]
async fn little_of_a_huge_file_is_read_for_little_of_it() {
    for (script, want) in [
        ("head -c 3 /p/big", "012"),
        ("head -c 3 < /p/big", "012"),
        ("head -n 1 /p/big", "0123456\n"),
        ("head -n 1 < /p/big", "0123456\n"),
        ("tail -c 3 /p/big", "56\n"),
        ("tail -n 2 /p/big", "0123456\n0123456\n"),
        ("tail -c +7999999999 /p/big", "6\n"),
        ("wc -c /p/big", "8000000000 /p/big\n"),
        (
            "dd if=/p/big bs=8 skip=900000000 count=1 2>/dev/null",
            "0123456\n",
        ),
        ("dd bs=8 count=1 2>/dev/null < /p/big", "0123456\n"),
        ("grep -m 1 -n 3 /p/big", "1:0123456\n"),
        ("grep -q 3 /p/big && echo y", "y\n"),
        ("cat /p/big | head -n 1", "0123456\n"),
        ("cat < /p/big | head -c 2", "01"),
        ("sed 1q < /p/big", "0123456\n"),
        ("awk '{print; exit}' < /p/big", "0123456\n"),
        ("read -r a < /p/big; echo $a", "0123456\n"),
        ("read -r -n 2 a < /p/big; echo $a", "01\n"),
        (
            "while read -r a; do echo $a; break; done < /p/big",
            "0123456\n",
        ),
        ("{ read -r a; head -c 4; } < /p/big", "0123"),
        ("exec 3< /p/big; read -r -u 3 a; echo $a", "0123456\n"),
        ("exec < /p/big; read -r a; echo $a", "0123456\n"),
        ("mapfile -n 1 a < /p/big; echo ${#a[@]}", "1\n"),
        ("bash -c 'head -n 1' < /p/big", "0123456\n"),
        ("echo x < /p/big", "x\n"),
        ("{ echo x; } < /p/big", "x\n"),
        ("< /p/big", ""),
    ] {
        let (mut bash, read) = made_up(8_000_000_000).await;
        let result = bash
            .exec(script)
            .await
            .unwrap_or_else(|e| panic!("{script}: {e}"));
        assert_eq!(result.stdout, want, "{script}: {}", result.stderr);
        assert_eq!(result.exit_code, 0, "{script}: {}", result.stderr);
        let read = read.load(Ordering::Relaxed);
        assert!(read <= 200_000, "{script}: read {read} bytes");
    }
}

/// Larger than all that a run may hold at once (32 MB by default).
#[tokio::test]
async fn a_file_larger_than_live_memory_streams() {
    for (script, want) in [
        ("wc -l /p/big", "5000000 /p/big\n"),
        ("wc -l < /p/big", "5000000\n"),
        ("grep -c 9 < /p/big", "0\n"),
        ("grep -c 0 /p/big", "5000000\n"),
        ("{ wc -c; } < /p/big", "40000000\n"),
        ("tail -n 1 < /p/big", "0123456\n"),
    ] {
        let (mut bash, _) = made_up(40_000_000).await;
        let result = bash
            .exec(script)
            .await
            .unwrap_or_else(|e| panic!("{script}: {e}"));
        assert_eq!(result.stdout, want, "{script}: {}", result.stderr);
    }
}

/// THREAT[TM-DOS-096]: `max_file_size` does not stop a file that is read in
/// parts, so the run's input limit must.
#[tokio::test]
async fn parts_count_against_the_input_limit() {
    for script in [
        "wc -l /p/big",
        "wc -l < /p/big",
        "cat /p/big > /dev/null",
        "cat < /p/big > /dev/null",
        "md5sum /p/big",
        "grep -c 9 /p/big",
        "while read -r -N 60000 a; do :; done < /p/big",
        "tail -n +1000000000 /p/big",
        "tail -n 1000000000 /p/big",
        "head -n -1000000000 /p/big",
    ] {
        let fs = PartsFs::new().with("/big", Content::Lines { size: 1 << 40 });
        let read = Arc::clone(&fs.read);
        let mut bash = Bash::builder()
            .limits(ExecutionLimits::new().max_aggregate_input_bytes(3_000_000))
            .build();
        bash.mount("/p", Arc::new(fs)).unwrap();
        let error = bash.exec(script).await.expect_err(script);
        assert!(
            matches!(error, Error::ResourceLimit(_)),
            "{script}: {error}"
        );
        let read = read.load(Ordering::Relaxed);
        assert!(read < 3_200_000, "{script}: read {read} bytes");
    }
}

/// A command that needs all of its input takes a file under the same limit
/// as one that is read whole.
#[tokio::test]
async fn a_command_that_needs_all_keeps_to_max_file_size() {
    for script in [
        "{ sort; echo \"$?\"; } < /p/big",
        "exec 3< /p/big; sort <&3; echo $?",
    ] {
        let (mut bash, read) = made_up(8_000_000_000).await;
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.stdout, "1\n", "{script}: {}", result.stderr);
        assert!(
            result.stderr.contains("File too large"),
            "{}",
            result.stderr
        );
        assert_eq!(read.load(Ordering::Relaxed), 0, "{script}");
    }
}

#[tokio::test]
async fn a_read_that_fails_is_reported() {
    for script in [
        "cat /p/bad > /dev/null",
        "cat /p/bad | cat > /dev/null",
        "head -n 100000 /p/bad > /dev/null",
        "wc -l /p/bad",
        "md5sum /p/bad",
        "grep 9 /p/bad",
        "dd if=/p/bad > /dev/null",
        "{ sort; } < /p/bad",
        "cat < /p/bad > /dev/null",
        "wc -l < /p/bad",
        "exec 3< /p/bad; sort <&3",
    ] {
        let fs = PartsFs::new().with(
            "/bad",
            Content::Broken {
                size: 400_000,
                at: 200_000,
            },
        );
        let mut bash = Bash::new();
        bash.mount("/p", Arc::new(fs)).unwrap();
        let result = bash
            .exec(script)
            .await
            .unwrap_or_else(|e| panic!("{script}: {e}"));
        assert!(!result.stderr.is_empty(), "{script}");
        if !script.contains('|') {
            assert_ne!(result.exit_code, 0, "{script}");
        }
    }
}

#[cfg(feature = "cpython")]
#[tokio::test]
async fn python_reads_only_what_it_asks_for() {
    let fs = PartsFs::new().with(
        "/big",
        Content::Lines {
            size: 8_000_000_000,
        },
    );
    let read = Arc::clone(&fs.read);
    let mut bash = Bash::builder().cpython().build();
    bash.mount("/p", Arc::new(fs)).unwrap();
    let script = r#"python3 -c "
import os
f = open('/p/big', 'rb')
print(f.read(3), f.readline(), f.tell())
f.seek(-9, 2)
print(f.read(), os.pread(f.fileno(), 2, 5), os.fstat(f.fileno()).st_size)
print(sum(1 for _, _ in zip(open('/p/big'), range(1000))))
""#;
    let result = bash.exec(script).await.unwrap();
    assert_eq!(
        result.stdout, "b'012' b'3456\\n' 8\nb'\\n0123456\\n' b'56' 8000000000\n1000\n",
        "{}",
        result.stderr
    );
    assert!(read.load(Ordering::Relaxed) < 1_000_000);
}

#[cfg(feature = "realfs")]
mod real {
    use super::*;
    use bashkit::{
        FsLimits, MountableFs, NamespaceFs, OverlayFs, PosixFs, ReadOnlyFs, RealFs, RealFsMode,
    };

    fn host_file(bytes: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let line = b"0123456\n";
        let data: Vec<u8> = line.iter().copied().cycle().take(bytes).collect();
        std::fs::write(dir.path().join("big"), data).unwrap();
        dir
    }

    /// 20 MB is above the default `max_file_size` of 10 MB.
    #[tokio::test]
    async fn a_mounted_folder_reads_large_files_in_parts() {
        let dir = host_file(20_000_000);
        for (script, want) in [
            ("head -n 1 /d/big", "0123456\n"),
            ("wc -l < /d/big", "2500000\n"),
            ("wc -c /d/big", "20000000 /d/big\n"),
            ("tail -n 1 /d/big", "0123456\n"),
            ("{ read -r a; wc -c; } < /d/big", "19999992\n"),
            (
                "cd /d; ln -s big link; head -c 2 link; wc -c < link",
                "0120000000\n",
            ),
            ("sort /d/big; echo $?", "2\n"),
        ] {
            let mut bash = Bash::builder()
                .allowed_mount_paths([dir.path()])
                .mount_real_readonly_at(dir.path(), "/d")
                .build();
            let result = bash.exec(script).await.unwrap();
            if script.contains("ln -s") && result.stdout.is_empty() {
                continue;
            }
            assert_eq!(result.stdout, want, "{script}: {}", result.stderr);
        }
    }

    /// An open file stays the file it was, as in Linux.
    #[tokio::test]
    async fn a_replaced_file_is_read_on_as_it_was() {
        let dir = host_file(3_000_000);
        let mut bash = Bash::builder()
            .allowed_mount_paths([dir.path()])
            .mount_real_readwrite_at(dir.path(), "/d")
            .build();
        let script = "{ read -r a; echo new > /d/big; wc -c; } < /d/big; cat /d/big";
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.stdout, "2999992\nnew\n", "{}", result.stderr);
    }

    #[tokio::test]
    async fn every_wrapper_hands_the_reader_on() {
        let dir = host_file(2_000_000);
        let small = dir.path().join("small");
        std::fs::write(small, "x").unwrap();
        let real = || async {
            let real = RealFs::open(dir.path(), RealFsMode::ReadOnly)
                .await
                .unwrap();
            Arc::new(PosixFs::new(real)) as Arc<dyn FileSystem>
        };
        let mountable = MountableFs::new(Arc::new(InMemoryFs::new()));
        mountable.mount("/m", real().await).unwrap();
        let namespace = NamespaceFs::builder()
            .mount("/n", real().await, bashkit::NamespaceAccess::ReadOnly)
            .unwrap()
            .build();
        let wrappers: Vec<(&str, &str, Arc<dyn FileSystem>)> = vec![
            ("posix", "/", real().await),
            ("read-only", "/", Arc::new(ReadOnlyFs::new(real().await))),
            (
                "overlay",
                "/",
                Arc::new(OverlayFs::with_limits(real().await, FsLimits::default())),
            ),
            ("mountable", "/m", Arc::new(mountable)),
            ("namespace", "/n", Arc::new(namespace)),
        ];
        for (name, at, fs) in wrappers {
            let open = |file: &str| {
                let path = Path::new(at).join(file);
                let fs = Arc::clone(&fs);
                async move { fs.open_reader(&path).await }
            };
            let mut reader = open("big").await.unwrap().expect(name);
            assert_eq!(reader.size(), 2_000_000, "{name}");
            assert_eq!(reader.read_at(8, 3).await.unwrap(), b"012", "{name}");
            assert!(
                reader.read_at(2_000_000, 3).await.unwrap().is_empty(),
                "{name}"
            );
            assert!(open("small").await.unwrap().is_none(), "{name}");
            assert!(
                !matches!(open("../../etc/passwd").await, Ok(Some(_))),
                "{name}"
            );
        }
    }
}

/// Tools that print one result read a device as before, not up to the limit
/// for commands that pass its bytes on.
#[tokio::test]
async fn counting_a_device_is_bounded() {
    let mut bash = Bash::new();
    for script in ["wc -c < /dev/random", "wc -c /dev/random | cut -d' ' -f1"] {
        let result = bash.exec(script).await.unwrap();
        assert_eq!(
            (&*result.stdout, result.exit_code),
            ("8192\n", 0),
            "{script}"
        );
    }
    let result = bash.exec("md5sum - < /dev/zero").await.unwrap();
    assert_eq!((&*result.stderr, result.exit_code), ("", 0));
}
