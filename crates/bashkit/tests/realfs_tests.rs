//! Integration tests for RealFs feature.
//!
//! Tests the full pipeline: host directory → RealFs → PosixFs → Bash interpreter.

// RealFs tests build host paths; the VFS separator ban targets library code.
#![allow(clippy::disallowed_methods)]
#![cfg(feature = "realfs")]

use bashkit::{Bash, BashBuilder};
use std::path::Path;

#[tokio::test]
async fn read_only_host_operations_report_failure_and_keep_the_host_unchanged() {
    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("file"), b"keep\n").unwrap();
    std::fs::create_dir(host.path().join("dir")).unwrap();
    std::fs::write(host.path().join("dir/file"), b"keep").unwrap();
    let mut bash = Bash::builder()
        .mount_real_readonly_at(host.path(), "/task")
        .build();
    for command in [
        "rm -f /task/file",
        "rm -rf /task/dir",
        "echo z | tee /task/file",
        "echo z | tee -a /task/file",
    ] {
        let result = bash
            .exec(&format!("{command}; echo status=$?; echo after"))
            .await
            .unwrap();
        assert!(result.stdout.ends_with("status=1\nafter\n"), "{command}");
        assert!(!result.stderr.is_empty(), "{command}");
        assert_eq!(std::fs::read(host.path().join("file")).unwrap(), b"keep\n");
        assert!(host.path().join("dir/file").is_file());
    }
}

#[tokio::test]
async fn realfs_preserves_host_mount_and_contents_on_invalid_targets() {
    use bashkit::{FsBackend, RealFs, RealFsMode};
    use std::io::ErrorKind;

    let host = tempfile::tempdir().unwrap();
    let sentinel = host.path().join("sentinel");
    std::fs::write(&sentinel, b"keep").unwrap();
    let mut bash = Bash::builder()
        .cwd("/workspace")
        .mount_real_readwrite_at(host.path(), "/workspace")
        .build();

    for script in [
        "rm -rf -- ''",
        "find '' -maxdepth 0 -print",
        "rm -rf /workspace",
    ] {
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.exit_code, 1, "{script}: {}", result.stderr);
        assert!(!result.stderr.is_empty(), "{script}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep", "{script}");
    }

    let backend = RealFs::open(host.path(), RealFsMode::ReadWrite)
        .await
        .unwrap();
    let root = Path::new("/");
    let child = Path::new("/sentinel");
    for result in [
        backend.rename(root, Path::new("/new-root")).await,
        backend.rename(child, root).await,
    ] {
        assert!(
            matches!(result, Err(bashkit::Error::Io(e)) if e.kind() == ErrorKind::ResourceBusy)
        );
    }
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");

    let result = bash.exec("rm /workspace/sentinel").await.unwrap();
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert!(host.path().is_dir());
    assert!(!sentinel.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn realfs_reports_host_ownership() {
    use bashkit::{FileSystem, PosixFs, RealFs, RealFsMode};
    use std::os::unix::fs::MetadataExt;
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    std::fs::write(&path, b"data").unwrap();
    let expected = std::fs::metadata(path).unwrap();
    let fs = Arc::new(PosixFs::new(
        RealFs::open(dir.path(), RealFsMode::ReadOnly)
            .await
            .unwrap(),
    ));
    let meta = fs.stat(Path::new("/file")).await.unwrap();
    assert_eq!((meta.uid, meta.gid), (expected.uid(), expected.gid()));
    let owner = i32::from(meta.uid != 1000);
    let group = i32::from(meta.gid != 1000);
    let mut bash = Bash::builder().fs(fs).build();
    let result = bash
        .exec(
            "id -u; [ -O /file ]; echo $?; [ -G /file ]; echo $?; \
         [[ -O /file ]]; echo $?; [[ -G /file ]]; echo $?",
        )
        .await
        .unwrap();
    assert_eq!(
        result.stdout,
        format!("1000\n{owner}\n{group}\n{owner}\n{group}\n")
    );
    assert!(result.stderr.is_empty());
}

#[cfg(windows)]
mod windows_containment {
    use super::*;
    use bashkit::{FileSystem, FsBackend, InMemoryFs, OverlayFs, RealFs, RealFsMode};
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;

    fn device_path(path: &Path) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", path.display()))
    }

    fn create_junction(link: &Path, target: &Path) {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "failed to create test junction");
    }

    #[tokio::test]
    async fn windows_containment_vfs_and_overlay_are_rooted_and_case_sensitive() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/Case"), false).await.unwrap();
        lower
            .write_file(Path::new("/Case/file.txt"), b"lower")
            .await
            .unwrap();
        let overlay = OverlayFs::new(lower);

        assert_eq!(
            overlay
                .read_file(Path::new(r"\Case\file.txt"))
                .await
                .unwrap(),
            b"lower"
        );
        assert!(!overlay.exists(Path::new("/case/file.txt")).await.unwrap());

        overlay
            .write_file(Path::new(r"C:\Case\upper.txt"), b"upper")
            .await
            .unwrap();
        assert_eq!(
            overlay
                .read_file(Path::new("/Case/upper.txt"))
                .await
                .unwrap(),
            b"upper"
        );
    }

    #[tokio::test]
    async fn windows_containment_realfs_rejects_drive_and_device_absolute_escape() {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("root");
        let outside = sandbox.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("secret.txt");
        std::fs::write(&secret, b"outside-secret").unwrap();

        let fs = RealFs::open(&root, RealFsMode::ReadOnly).await.unwrap();
        for hostile in [secret.clone(), device_path(&secret)] {
            let result = fs.read(&hostile).await;
            assert!(
                !matches!(result, Ok(ref bytes) if bytes == b"outside-secret"),
                "host path escaped RealFs root: {}",
                hostile.display()
            );
        }
    }

    #[tokio::test]
    async fn windows_containment_realfs_keeps_missing_descendants_under_root() {
        let root = tempfile::tempdir().unwrap();
        let fs = RealFs::open(root.path(), RealFsMode::ReadWrite)
            .await
            .unwrap();

        fs.write(Path::new(r"\missing\deep\file.txt"), b"inside")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(root.path().join("missing/deep/file.txt")).unwrap(),
            b"inside"
        );
    }

    /// Issue #2425's class: a VFS-absolute target has no drive prefix, so
    /// `is_absolute()` is false on Windows and the guard that rejects absolute
    /// symlink targets did not fire. Containment held via the
    /// canonicalize-and-contain backstop; the guard now rejects it directly.
    #[tokio::test]
    async fn windows_containment_realfs_rejects_vfs_absolute_symlink_target() {
        let root = tempfile::tempdir().unwrap();
        let fs = RealFs::open(root.path(), RealFsMode::ReadWrite)
            .await
            .unwrap();

        let error = fs
            .symlink(
                Path::new("/Windows/System32/drivers/etc/hosts"),
                Path::new("/link"),
            )
            .await
            .expect_err("VFS-absolute symlink target must be rejected");
        assert!(
            error
                .to_string()
                .contains("absolute or drive-relative target"),
            "expected the absolute-target guard to fire, got: {error}"
        );
    }

    #[tokio::test]
    async fn windows_containment_realfs_rejects_drive_relative_symlink_target() {
        let root = tempfile::tempdir().unwrap();
        let fs = RealFs::open(root.path(), RealFsMode::ReadWrite)
            .await
            .unwrap();

        assert!(
            fs.symlink(Path::new(r"C:target.txt"), Path::new("/link"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn windows_containment_realfs_handles_case_and_alternate_separators_inside_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("MixedCase.TXT"), b"inside").unwrap();
        let fs = RealFs::open(root.path(), RealFsMode::ReadOnly)
            .await
            .unwrap();

        assert_eq!(
            fs.read(Path::new(r"\mixedcase.txt")).await.unwrap(),
            b"inside"
        );
    }

    #[tokio::test]
    async fn windows_containment_builder_refuses_drive_root_without_allowlist() {
        let sandbox = tempfile::tempdir().unwrap();
        let probe = sandbox.path().join("drive-root-probe.txt");
        std::fs::write(&probe, b"host-secret").unwrap();
        let drive_root = sandbox.path().ancestors().last().unwrap();
        let relative_probe = probe
            .strip_prefix(drive_root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");

        let bash = Bash::builder()
            .mount_real_readonly_at(drive_root, "/host")
            .build();
        let result = bash
            .fs()
            .read_file(Path::new(&format!("/host/{relative_probe}")))
            .await;
        assert!(!matches!(result, Ok(ref bytes) if bytes == b"host-secret"));
    }

    #[tokio::test]
    async fn windows_containment_realfs_blocks_symlink_and_junction_targets() {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("root");
        let root_prefix_sibling = sandbox.path().join("root-evil");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&root_prefix_sibling).unwrap();
        std::fs::write(root_prefix_sibling.join("secret.txt"), b"outside-secret").unwrap();

        std::os::windows::fs::symlink_file(
            root_prefix_sibling.join("secret.txt"),
            root.join("file-link"),
        )
        .unwrap();
        create_junction(&root.join("junction"), &root_prefix_sibling);

        let fs = RealFs::open(&root, RealFsMode::ReadOnly).await.unwrap();
        for hostile in [
            Path::new("/file-link"),
            Path::new("/junction/secret.txt"),
            Path::new("/junction/missing/descendant.txt"),
        ] {
            let result = fs.read(hostile).await;
            assert!(
                !matches!(result, Ok(ref bytes) if bytes == b"outside-secret"),
                "reparse target escaped RealFs root: {}",
                hostile.display()
            );
        }
    }

    /// TM-FS-013: a Windows home tree is drive- or share-qualified, so it can
    /// never match the Unix-shaped `/Users` prefix. The denylist keys off the
    /// first normal component instead, and secret directories match
    /// case-insensitively because the filesystem itself is.
    #[test]
    fn windows_containment_home_trees_and_secret_components_are_sensitive() {
        use bashkit::is_sensitive_mount_path;

        for path in [
            r"C:\Users",
            r"C:\Users\victim",
            r"D:\Users\victim\Documents",
            r"\\server\share\Users\victim",
            // Case-insensitive, matching NTFS semantics.
            r"C:\users\victim",
            r"C:\USERS\victim",
        ] {
            assert!(
                is_sensitive_mount_path(Path::new(path)),
                "{path} is a Windows home tree and must be refused"
            );
        }

        for path in [
            r"C:\Users\victim\.ssh",
            r"C:\projects\app\.SSH",
            r"C:\projects\app\.Aws",
            r"C:\projects\app\.KUBE",
        ] {
            assert!(
                is_sensitive_mount_path(Path::new(path)),
                "{path} holds a secret directory and must be refused"
            );
        }
    }

    /// `Users` is only a home root as the *first* component. A project
    /// directory that merely contains the word stays mountable, otherwise the
    /// denylist would swallow ordinary paths.
    #[test]
    fn windows_containment_users_is_only_a_home_root_at_the_front() {
        use bashkit::is_sensitive_mount_path;

        for path in [r"C:\projects\Users", r"D:\work\Users\shared"] {
            assert!(
                !is_sensitive_mount_path(Path::new(path)),
                "{path} is an ordinary directory named Users, not a home root"
            );
        }
    }
}

#[path = "support/filesystem_security_conformance.rs"]
mod filesystem_security_conformance;

// macOS temp dirs canonicalize under /private, which RealFs treats as
// sensitive. Tests allowlist only the temp fixtures they mount.
fn builder_allowing_host_paths(paths: &[&Path]) -> BashBuilder {
    Bash::builder().allowed_mount_paths(paths.iter().map(|path| (*path).to_path_buf()))
}

fn setup_host_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hello.txt"), "hello world\n").unwrap();
    std::fs::create_dir(dir.path().join("subdir")).unwrap();
    std::fs::write(dir.path().join("subdir/nested.txt"), "nested\n").unwrap();
    std::fs::write(dir.path().join("data.csv"), "a,1\nb,2\nc,3\n").unwrap();
    dir
}

#[tokio::test]
async fn realfs_passes_shared_filesystem_security_conformance() {
    use bashkit::{PosixFs, RealFs, RealFsMode};

    let dir = tempfile::tempdir().unwrap();
    let backend = RealFs::open(dir.path(), RealFsMode::ReadWrite)
        .await
        .unwrap();
    let fs = PosixFs::new(backend);
    filesystem_security_conformance::certify_path_and_data_contract("realfs", &fs).await;
}

#[cfg(unix)]
#[tokio::test]
async fn realfs_copy_and_rename_preserve_symlink_identity() {
    use bashkit::{FileSystem, PosixFs, RealFs, RealFsMode};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("target"), b"target").unwrap();
    std::os::unix::fs::symlink("target", dir.path().join("link")).unwrap();
    let fs = PosixFs::new(
        RealFs::open(dir.path(), RealFsMode::ReadWrite)
            .await
            .unwrap(),
    );

    fs.copy(Path::new("/link"), Path::new("/copied"))
        .await
        .unwrap();
    fs.rename(Path::new("/link"), Path::new("/moved"))
        .await
        .unwrap();

    assert!(
        fs.stat(Path::new("/copied"))
            .await
            .unwrap()
            .file_type
            .is_symlink()
    );
    assert!(
        fs.stat(Path::new("/moved"))
            .await
            .unwrap()
            .file_type
            .is_symlink()
    );
    assert_eq!(
        fs.read_link(Path::new("/copied")).await.unwrap(),
        Path::new("target")
    );
    assert_eq!(
        fs.read_link(Path::new("/moved")).await.unwrap(),
        Path::new("target")
    );
}

#[tokio::test]
async fn realfs_failed_copy_retains_destination_and_removes_staging_file() {
    use bashkit::{FsBackend, PosixFs, RealFs, RealFsMode};

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("source-dir")).unwrap();
    std::fs::write(dir.path().join("destination"), b"original").unwrap();
    let fs = PosixFs::new(
        RealFs::open(dir.path(), RealFsMode::ReadWrite)
            .await
            .unwrap(),
    );

    assert!(
        fs.backend()
            .copy(Path::new("/source-dir"), Path::new("/destination"))
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(dir.path().join("destination")).unwrap(),
        b"original"
    );
    assert!(std::fs::read_dir(dir.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".bashkit-tmp-")
    }));
}

#[tokio::test]
async fn realfs_replacement_race_never_exposes_partial_content() {
    use bashkit::{FileSystem, PosixFs, RealFs, RealFsMode};
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let fs = Arc::new(PosixFs::new(
        RealFs::open(dir.path(), RealFsMode::ReadWrite)
            .await
            .unwrap(),
    ));
    let first = vec![b'a'; 64 * 1024];
    let second = vec![b'b'; 64 * 1024];
    fs.write_file(Path::new("/raced"), &first).await.unwrap();

    let writer_fs = Arc::clone(&fs);
    let writer_first = first.clone();
    let writer_second = second.clone();
    let writer = async move {
        for iteration in 0..64 {
            let content = if iteration % 2 == 0 {
                &writer_second
            } else {
                &writer_first
            };
            writer_fs
                .write_file(Path::new("/raced"), content)
                .await
                .unwrap();
        }
    };
    let reader = async {
        for _ in 0..256 {
            let content = fs.read_file(Path::new("/raced")).await.unwrap();
            assert!(content == first || content == second);
        }
    };

    tokio::join!(writer, reader);
}

#[cfg(unix)]
mod async_runtime_regression {
    use super::*;
    use bashkit::{
        Builtin, BuiltinContext, ExecResult, FileSystem, PosixFs, RealFs, RealFsMode, async_trait,
    };
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    struct DelayedFifoWriter {
        host_path: PathBuf,
        rescued: Arc<AtomicBool>,
    }

    #[async_trait]
    impl Builtin for DelayedFifoWriter {
        async fn execute(&self, _ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
            let host_path = self.host_path.clone();
            let rescued = Arc::clone(&self.rescued);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if !rescued.load(Ordering::SeqCst) {
                    let _writer = tokio::fs::OpenOptions::new()
                        .write(true)
                        .open(host_path)
                        .await
                        .unwrap();
                }
            });
            Ok(ExecResult::ok("captured output\n".to_string()))
        }
    }

    /// How long to wait for the pipeline before calling the runtime blocked.
    ///
    /// This is a liveness deadline, not a latency assertion, so it is sized to
    /// never be the thing that fails. A blocked `RealFs` does not finish late,
    /// it does not finish: on the current-thread runtime the spawned waker task
    /// cannot be polled at all, so the `touch` on the FIFO waits forever (hence
    /// the rescue writer below), and on the multi-thread runtime the assertion
    /// is that the pipeline completes rather than deadlocks. Either way, waiting
    /// longer only delays a verdict it never changes.
    ///
    /// The pipeline costs 54-58 ms natively, almost all of it
    /// `DelayedFifoWriter`'s deliberate 50 ms sleep. The previous 500 ms was
    /// ~9x that, which [testing](../../../knowledge/operations/testing.md)
    /// records as not enough for an instrumented build: it lost the race under
    /// `cargo tarpaulin` and turned `Coverage` red on #3071, a Dependabot bump
    /// that touched one npm lockfile and no Rust at all. 60 s is ~1000x the
    /// native cost and still reports a genuine block within the minute.
    const PIPELINE_DEADLINE: Duration = Duration::from_secs(60);

    enum RuntimeKind {
        CurrentThread,
        MultiThread,
    }

    fn run_fifo_pipeline(kind: RuntimeKind) {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("wake.fifo");
        let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success());

        let rescued = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = mpsc::channel();
        let runtime_dir = dir.path().to_path_buf();
        let runtime_fifo = fifo.clone();
        let runtime_rescued = Arc::clone(&rescued);

        let runtime_thread = std::thread::spawn(move || {
            let mut builder = tokio::runtime::Builder::new_current_thread();
            if matches!(kind, RuntimeKind::MultiThread) {
                builder = tokio::runtime::Builder::new_multi_thread();
                builder.worker_threads(2);
            }
            let runtime = builder.enable_all().build().unwrap();
            let result = runtime.block_on(async move {
                let backend = RealFs::open(&runtime_dir, RealFsMode::ReadWrite)
                    .await
                    .unwrap();
                let fs: Arc<dyn FileSystem> = Arc::new(PosixFs::new(backend));
                let mut bash = Bash::builder()
                    .builtin(
                        "wake-fifo",
                        Box::new(DelayedFifoWriter {
                            host_path: runtime_fifo,
                            rescued: runtime_rescued,
                        }),
                    )
                    .build();
                bash.mount("/workspace", fs).unwrap();
                bash.exec("wake-fifo | touch /workspace/wake.fifo; echo done")
                    .await
                    .map(|output| output.stdout)
            });
            done_tx.send(result).unwrap();
        });

        let result = match done_rx.recv_timeout(PIPELINE_DEADLINE) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                rescued.store(true, Ordering::SeqCst);
                let rescue_fifo = fifo.clone();
                let rescue = std::thread::spawn(move || {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(rescue_fifo)
                        .unwrap()
                });
                runtime_thread.join().unwrap();
                drop(rescue.join().unwrap());
                panic!("RealFs blocked the Tokio runtime during async pipeline execution");
            }
            Err(error) => panic!("runtime thread disconnected: {error}"),
        };

        runtime_thread.join().unwrap();
        assert_eq!(result.unwrap(), "done\n");
    }

    #[test]
    fn realfs_pipeline_does_not_block_current_thread_runtime() {
        run_fifo_pipeline(RuntimeKind::CurrentThread);
    }

    #[test]
    fn realfs_pipeline_completes_on_multi_thread_runtime() {
        run_fifo_pipeline(RuntimeKind::MultiThread);
    }
}

// --- Use case 1: readonly overlay at root ---

#[tokio::test]
async fn readonly_root_overlay_cat() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    let result = bash.exec("cat /hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn readonly_root_overlay_ls() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    let result = bash.exec("ls /").await.unwrap();
    assert!(result.stdout.contains("hello.txt"));
    assert!(result.stdout.contains("subdir"));
}

#[tokio::test]
async fn readonly_root_overlay_nested() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    let result = bash.exec("cat /subdir/nested.txt").await.unwrap();
    assert_eq!(result.stdout, "nested\n");
}

#[tokio::test]
async fn readonly_root_overlay_write_goes_to_memory() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    // Write a new file - should go to in-memory overlay
    bash.exec("echo 'vfs only' > /new_file.txt").await.unwrap();
    let result = bash.exec("cat /new_file.txt").await.unwrap();
    assert_eq!(result.stdout, "vfs only\n");

    // Host should NOT have this file
    assert!(!dir.path().join("new_file.txt").exists());
}

#[tokio::test]
async fn readonly_root_overlay_pipes() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    let result = bash.exec("cat /data.csv | grep b").await.unwrap();
    assert_eq!(result.stdout, "b,2\n");
}

#[tokio::test]
async fn readonly_root_overlay_wc() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly(dir.path())
        .build();

    let result = bash.exec("wc -l < /data.csv").await.unwrap();
    assert_eq!(result.stdout.trim(), "3");
}

// --- Use case 2: readonly mount at specific path ---

#[tokio::test]
async fn readonly_mount_at_path_cat() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    let result = bash.exec("cat /mnt/data/hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");
}

#[tokio::test]
async fn readonly_mount_at_path_ls() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    let result = bash.exec("ls /mnt/data").await.unwrap();
    assert!(result.stdout.contains("hello.txt"));
    assert!(result.stdout.contains("subdir"));
}

#[tokio::test]
async fn readonly_mount_at_path_vfs_root_intact() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    // VFS root should still have default dirs
    let result = bash
        .exec("test -d /tmp && echo yes || echo no")
        .await
        .unwrap();
    assert_eq!(result.stdout.trim(), "yes");

    // Can write to VFS normally
    bash.exec("echo test > /tmp/test.txt").await.unwrap();
    let result = bash.exec("cat /tmp/test.txt").await.unwrap();
    assert_eq!(result.stdout, "test\n");
}

#[tokio::test]
async fn readonly_filesystem_blocks_copy_from_mount_to_tmp() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .readonly_filesystem(true)
        .build();

    let read = bash.exec("cat /mnt/data/hello.txt").await.unwrap();
    assert_eq!(read.stdout, "hello world\n");

    let copy = bash
        .exec("cp /mnt/data/hello.txt /tmp/copied.txt")
        .await
        .unwrap();
    assert_ne!(copy.exit_code, 0);
    assert!(copy.stderr.contains("read-only"));

    let redirect = bash.exec("printf nope > /tmp/nope.txt").await.unwrap();
    assert_ne!(redirect.exit_code, 0);
    assert!(redirect.stderr.contains("read-only"));
}

// --- Use case 3: readwrite mount ---

/// The options that protect files hold on the host too, for moves within the
/// mount and from the memory of the shell into it.
#[tokio::test]
async fn protected_host_files_are_not_replaced() {
    for from in ["/workspace", "/tmp"] {
        for command in [
            "mv -n FROM/a /workspace/kept",
            "mv -i FROM/a /workspace/kept < /dev/null",
            "mv -u FROM/a /workspace/kept",
            "mv --update=none-fail FROM/a /workspace/kept",
            "mv -b FROM/a /workspace/kept",
            "mv -T FROM/a /workspace/dir",
            "mv -nt /workspace/dir FROM/a",
            "cp -n FROM/a /workspace/kept",
            "cp -i FROM/a /workspace/kept < /dev/null",
            "cp -u FROM/a /workspace/kept",
            "cp -it /workspace/dir FROM/a < /dev/null",
            "rm -i /workspace/kept < /dev/null",
            "rm -rI /workspace/dir < /dev/null",
            "rm -ri /workspace/dir < /dev/null",
            "tar -C /tmp -cf /tmp/t.tar kept; tar -C /workspace -xkf /tmp/t.tar",
            "tar -C /tmp -cf /tmp/t.tar kept; tar -C /workspace -xf /tmp/t.tar --skip-old-files",
        ] {
            let host = tempfile::tempdir().unwrap();
            let mut bash = Bash::builder()
                .mount_real_readwrite_at(host.path(), "/workspace")
                .build();
            let command = command.replace("FROM", from);
            let script = format!(
                "cd /workspace; mkdir dir; echo new > /tmp/kept; echo new > {from}/a
                 touch -d @1000000000 {from}/a; echo old > kept; echo old > dir/a
                 {command}; echo y | mv -i {from}/a kept; mv -vn kept dir/b"
            );
            let result = bash.exec(&script).await.unwrap();
            let read = |name: &str| std::fs::read_to_string(host.path().join(name)).ok();
            assert_eq!(read("dir/a").as_deref(), Some("old\n"), "{command}");
            // Kept by the command, then replaced after a yes, and moved.
            assert_eq!(read("dir/b").as_deref(), Some("new\n"), "{command}");
            assert_eq!(read("kept"), None, "{command}");
            assert_eq!(result.stdout, "renamed 'kept' -> 'dir/b'\n", "{command}");
        }
    }
}

/// Below a mount at `/a/b` without an `/a`, links are not followed. Options
/// that look at the destination say so there, and nothing is replaced.
#[cfg(unix)]
#[tokio::test]
async fn options_about_a_link_to_a_directory_never_do_nothing_in_silence() {
    for (point, status, inside) in [("/mount", 0, "a\n"), ("/a/b", 1, "")] {
        for command in ["mv -n a current", "mv -i a current", "cp -u a current"] {
            let host = tempfile::tempdir().unwrap();
            let mut bash = Bash::builder()
                .mount_real_readwrite_at(host.path(), point)
                .build();
            let script = format!(
                "cd {point}; mkdir r1; ln -s r1 current; echo 1 > a
                 {command}; echo $?; ls r1; readlink current"
            );
            let result = bash.exec(&script).await.unwrap();
            assert_eq!(
                result.stdout,
                format!("{status}\n{inside}r1\n"),
                "{point} {command}"
            );
            assert_eq!(result.stderr.is_empty(), status == 0, "{point} {command}");
        }
    }
}

/// One host directory mounted twice: a file has two names there, so a move
/// between them must not remove it.
#[tokio::test]
async fn moving_a_file_onto_itself_through_two_mounts_keeps_it() {
    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("f"), "keep").unwrap();
    std::fs::write(host.path().join("g"), "other").unwrap();
    let mut bash = Bash::builder()
        .mount_real_readwrite_at(host.path(), "/p")
        .mount_real_readwrite_at(host.path(), "/q")
        .build();
    let result = bash
        .exec("mv /p/f /q/f; echo $?; mv /p/g /q/h; echo $?; ls /p")
        .await
        .unwrap();
    assert_eq!(result.stdout, "1\n0\nf\nh\n", "{}", result.stderr);
    assert!(result.stderr.contains("the same file"), "{}", result.stderr);
    assert_eq!(
        std::fs::read_to_string(host.path().join("f")).unwrap(),
        "keep"
    );
}

/// A mount refuses links with `..`. The file in the place of such a link
/// must still be there after the copy has failed.
#[cfg(unix)]
#[tokio::test]
async fn a_link_that_cannot_be_copied_leaves_the_old_file() {
    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("bad"), "keep").unwrap();
    std::fs::write(host.path().join("good"), "old").unwrap();
    let mut bash = Bash::builder()
        .mount_real_readwrite_at(host.path(), "/workspace")
        .build();
    let result = bash
        .exec(
            "mkdir /tmp/s; cd /tmp/s; ln -s ../x bad; cp -r /tmp/s/. /workspace; echo $?
             rm bad; ln -s bad good; cp -r /tmp/s/. /workspace; echo $?; ls -A /workspace",
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "1\n0\nbad\ngood\n", "{}", result.stderr);
    assert_eq!(
        std::fs::read_to_string(host.path().join("bad")).unwrap(),
        "keep"
    );
    assert_eq!(
        std::fs::read_link(host.path().join("good")).unwrap(),
        Path::new("bad")
    );
}

#[tokio::test]
async fn readwrite_mount_modifies_host() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/workspace")
        .build();

    // Read existing file
    let result = bash.exec("cat /workspace/hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");

    // Write to host file (overwrite)
    bash.exec("echo 'modified by bash' > /workspace/hello.txt")
        .await
        .unwrap();

    // Verify on host
    let content = std::fs::read_to_string(dir.path().join("hello.txt")).unwrap();
    assert_eq!(content, "modified by bash\n");

    // Append to host file
    bash.exec("echo 'appended line' >> /workspace/hello.txt")
        .await
        .unwrap();

    let content = std::fs::read_to_string(dir.path().join("hello.txt")).unwrap();
    assert!(
        content.contains("appended line"),
        "append should modify host file, got: {:?}",
        content
    );
}

#[tokio::test]
async fn readwrite_mount_creates_files_on_host() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/workspace")
        .build();

    bash.exec("echo 'new' > /workspace/created.txt")
        .await
        .unwrap();

    assert!(dir.path().join("created.txt").exists());
    let content = std::fs::read_to_string(dir.path().join("created.txt")).unwrap();
    assert_eq!(content, "new\n");
}

#[tokio::test]
async fn readwrite_mount_creates_dirs_on_host() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/workspace")
        .build();

    bash.exec("mkdir -p /workspace/a/b/c").await.unwrap();
    assert!(dir.path().join("a/b/c").is_dir());
}

#[tokio::test]
async fn readwrite_root_overlay() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite(dir.path())
        .build();

    let result = bash.exec("cat /hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");

    // Write goes to overlay (in-memory), not host, because OverlayFs wraps it
    bash.exec("echo 'overlay' > /overlay_file.txt")
        .await
        .unwrap();
    let result = bash.exec("cat /overlay_file.txt").await.unwrap();
    assert_eq!(result.stdout, "overlay\n");
}

// --- Multiple mounts ---

#[tokio::test]
async fn multiple_readonly_mounts() {
    let dir1 = setup_host_dir();
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(dir2.path().join("other.txt"), "from dir2\n").unwrap();

    let mut bash = builder_allowing_host_paths(&[dir1.path(), dir2.path()])
        .mount_real_readonly_at(dir1.path(), "/mnt/a")
        .mount_real_readonly_at(dir2.path(), "/mnt/b")
        .build();

    let result = bash.exec("cat /mnt/a/hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");

    let result = bash.exec("cat /mnt/b/other.txt").await.unwrap();
    assert_eq!(result.stdout, "from dir2\n");
}

#[tokio::test]
async fn mixed_readonly_and_text_mounts() {
    let dir = setup_host_dir();

    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/host")
        .mount_text("/config/app.toml", "key = 'value'\n")
        .build();

    let result = bash.exec("cat /mnt/host/hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");

    let result = bash.exec("cat /config/app.toml").await.unwrap();
    assert_eq!(result.stdout, "key = 'value'\n");
}

/// Files given to the builder do not change what a host mount is (#3314): a
/// read-only one refuses every write, a writable one passes it on. Each script
/// prints the same with and without a file, whatever the file's path is.
#[tokio::test]
async fn text_mounts_leave_the_mode_of_host_mounts_alone() {
    let script = "cd /mnt/host
        echo x > new; echo $?; echo x >> hello.txt; echo $?; mkdir d; echo $?
        rm hello.txt; echo $?; mv subdir moved; echo $?; ln -s a l; echo $?
        chmod 600 subdir/nested.txt; echo $?; touch -d @0 subdir; echo $?
        (cd subdir; for i in 1; do echo y | tee deep; done >/dev/null; echo $?); rm -rf subdir; echo $?
        cp /mnt/host/hello.txt /mnt/host/copy; echo $?; ls -R /mnt/host";
    let listing = |dir: &Path| {
        let mut names: Vec<_> = walk_host(dir);
        names.sort();
        names
    };
    for writable in [false, true] {
        let run = async |files: &[&str]| {
            let dir = setup_host_dir();
            let mut builder = builder_allowing_host_paths(&[dir.path()]);
            builder = if writable {
                builder.mount_real_readwrite_at(dir.path(), "/mnt/host")
            } else {
                builder.mount_real_readonly_at(dir.path(), "/mnt/host")
            };
            for file in files {
                builder = builder.mount_text(*file, "text\n");
            }
            let before = listing(dir.path());
            let result = builder.build().exec(script).await.unwrap();
            let after = listing(dir.path());
            assert_eq!(before == after, !writable, "{files:?}: {after:?}");
            (result.stdout.to_string(), after)
        };
        let alone = run(&[]).await;
        for files in [
            &["/note.txt"][..],
            &["/etc/passwd"],
            &["/mnt/other"],
            &["/mnt/host2/x", "/a/b/c"],
        ] {
            assert_eq!(run(files).await, alone, "{files:?}, writable: {writable}");
        }
    }
}

fn walk_host(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk_host(&path).iter().map(|p| {
                p.strip_prefix(dir)
                    .map_or_else(|_| path.file_name().unwrap().into(), |p| p.to_path_buf())
            }));
        }
        found.push(path.file_name().unwrap().into());
    }
    found
}

/// A file given for a path inside a host mount is there, in memory. Its
/// neighbours are still the mount's.
#[tokio::test]
async fn text_mounts_inside_a_host_mount() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/host")
        .mount_text("/mnt/host/seed", "seed\n")
        .mount_text("/mnt/host/hello.txt", "shadow\n")
        .mount_text("/mnt/host/only/here/f", "deep\n")
        .build();
    for (script, want) in [
        (
            "cd /mnt/host; cat seed hello.txt only/here/f",
            "seed\nshadow\ndeep\n",
        ),
        (
            "ls /mnt/host | tr '\\n' ' '",
            "data.csv hello.txt only seed subdir ",
        ),
        (
            "cd /mnt/host; find only | sort | tr '\\n' ' '",
            "only only/here only/here/f ",
        ),
        (
            "cd /mnt/host; echo only/*/f; grep -rl deep .",
            "only/here/f\n./only/here/f\n",
        ),
        ("[ -d /mnt/host/only/here ]; echo $?", "0\n"),
        ("cd /mnt/host; echo more >> seed; cat seed", "seed\nmore\n"),
        (
            "cd /mnt/host; echo x > new; echo x > only/new; mkdir only/d; mkdir only; echo $?; ls only",
            "1\nhere\n",
        ),
        (
            "cd /mnt/host; mv seed moved; echo $?; mv only gone; echo $?; cat seed",
            "1\n1\nseed\nmore\n",
        ),
        (
            "cd /mnt/host; rmdir only/here; echo $?; rm -r only; echo $?; ls | tr '\\n' ' '",
            "1\n0\ndata.csv hello.txt seed subdir ",
        ),
        (
            "cd /mnt/host; rm seed; echo $?; cat seed; echo again > seed; cat seed",
            "0\nagain\n",
        ),
    ] {
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.stdout, want, "{script}: {}", result.stderr);
    }
    assert_eq!(walk_host(dir.path()).len(), 4);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hello world\n"
    );
}

/// In a writable mount, what is not the given file goes to the host, also into
/// a directory that only the file needed so far.
#[tokio::test]
async fn text_mounts_inside_a_writable_host_mount() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/host")
        .mount_text("/mnt/host/only/f", "mem\n")
        .mount_text("/mnt/host/subdir/g", "mem\n")
        .build();
    let script = "cd /mnt/host; echo host > only/new; cat only/f only/new; echo x >> only/f
        ls only subdir | tr '\\n' ' '; mv only/new subdir/moved; cp only/f copy; cat copy";
    let result = bash.exec(script).await.unwrap();
    assert_eq!(
        result.stdout,
        "mem\nhost\nonly:\nf\nnew\n\nsubdir:\ng\nnested.txt\n"
            .replace('\n', " ")
            .replacen("mem host ", "mem\nhost\n", 1)
            + "mem\nx\n",
        "{}",
        result.stderr
    );
    assert!(!dir.path().join("only/f").exists());
    assert!(!dir.path().join("only/new").exists());
    assert!(!dir.path().join("subdir/g").exists());
    assert_eq!(
        std::fs::read(dir.path().join("subdir/moved")).unwrap(),
        b"host\n"
    );
    let result = bash
        .exec("rm -r /mnt/host/subdir; echo $?; ls /mnt/host")
        .await
        .unwrap();
    assert_eq!(
        result.stdout, "0\ncopy\ndata.csv\nhello.txt\nonly\n",
        "{}",
        result.stderr
    );
    assert!(!dir.path().join("subdir").exists());
}

// --- Security: path traversal ---

#[tokio::test]
async fn path_traversal_blocked_via_bash() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    // Attempt traversal - should not leak files outside the mount root
    let result = bash
        .exec("cat /mnt/data/../../etc/passwd 2>&1")
        .await
        .unwrap();
    // This should fail or return content from VFS, not from host /etc/passwd
    assert!(result.exit_code != 0 || !result.stdout.contains("root:"));
}

// --- Direct filesystem API ---

#[tokio::test]
async fn direct_fs_api_read() {
    let dir = setup_host_dir();
    let bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    let fs = bash.fs();
    let content = fs
        .read_file(Path::new("/mnt/data/hello.txt"))
        .await
        .unwrap();
    assert_eq!(content, b"hello world\n");
}

#[tokio::test]
async fn direct_fs_api_stat() {
    let dir = setup_host_dir();
    let bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    let fs = bash.fs();
    let meta = fs.stat(Path::new("/mnt/data/hello.txt")).await.unwrap();
    assert!(meta.file_type.is_file());
    assert_eq!(meta.size, 12); // "hello world\n"
}

#[tokio::test]
async fn direct_fs_api_exists() {
    let dir = setup_host_dir();
    let bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    let fs = bash.fs();
    assert!(fs.exists(Path::new("/mnt/data/hello.txt")).await.unwrap());
    assert!(!fs.exists(Path::new("/mnt/data/nope.txt")).await.unwrap());
}

// ==================== Symlink sandbox escape prevention (Issue #979) ====================

#[tokio::test]
async fn realfs_symlink_absolute_escape_blocked() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/workspace")
        .build();

    // Attempt to create a symlink pointing to /etc/passwd
    let r = bash
        .exec("ln -s /etc/passwd /mnt/workspace/escape 2>&1; echo $?")
        .await
        .unwrap();
    // Should fail with non-zero exit code
    assert!(
        r.stdout.trim().ends_with('1')
            || r.stdout.contains("not allowed")
            || r.stdout.contains("Permission denied"),
        "Symlink creation should be blocked, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn realfs_symlink_relative_escape_blocked() {
    let dir = setup_host_dir();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/workspace")
        .build();

    // Attempt relative path traversal via symlink
    let r = bash
        .exec("ln -s ../../../../etc/passwd /mnt/workspace/escape 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        r.stdout.trim().ends_with('1')
            || r.stdout.contains("not allowed")
            || r.stdout.contains("Permission denied"),
        "Relative symlink escape should be blocked, got: {}",
        r.stdout
    );
}

/// THREAT[TM-ESC-002]: links planted on the host inside a mount must not be
/// followed out of it by the session's symlink-following layer.
#[cfg(unix)]
#[tokio::test]
async fn realfs_host_planted_symlink_is_not_followed_out() {
    let dir = setup_host_dir();
    std::os::unix::fs::symlink("/etc/passwd", dir.path().join("abs")).unwrap();
    std::os::unix::fs::symlink("../../../../../../etc/passwd", dir.path().join("rel")).unwrap();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readonly_at(dir.path(), "/mnt/workspace")
        .build();
    for probe in ["cat /mnt/workspace/abs", "cat /mnt/workspace/rel"] {
        let r = bash.exec(probe).await.unwrap();
        assert!(!r.stdout.contains("root:x:0:0"), "{probe}: {}", r.stdout);
        assert_ne!(r.exit_code, 0, "{probe} must fail: {}", r.stdout);
    }
}

#[tokio::test]
async fn realfs_symlink_within_mount_allowed() {
    let dir = setup_host_dir();
    std::fs::write(dir.path().join("original.txt"), "content").unwrap();

    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/workspace")
        .build();

    // Relative symlink within mount should succeed (exit code 0)
    let r = bash
        .exec("ln -s original.txt /mnt/workspace/link.txt 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        r.stdout.trim().ends_with('0'),
        "Symlink within mount should succeed, got stdout: {} stderr: {}",
        r.stdout,
        r.stderr
    );
}

// --- Mount path validation ---

#[tokio::test]
async fn mount_allowlist_blocks_unlisted_path() {
    let dir = setup_host_dir();
    std::fs::write(dir.path().join("data.txt"), "secret").unwrap();

    // Mount with allowlist that does NOT include the dir
    let mut bash = Bash::builder()
        .allowed_mount_paths(["/nonexistent/allowed"])
        .mount_real_readonly_at(dir.path(), "/mnt/data")
        .build();

    // The mount should have been skipped — file should not be accessible
    let r = bash
        .exec("cat /mnt/data/data.txt 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Mount outside allowlist should be blocked, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn mount_sensitive_path_blocked() {
    // Attempting to mount /proc should be silently blocked
    let mut bash = Bash::builder()
        .mount_real_readonly_at("/proc", "/mnt/proc")
        .build();

    let r = bash.exec("ls /mnt/proc 2>&1; echo $?").await.unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Sensitive path /proc should be blocked, got: {}",
        r.stdout
    );
}

/// THREAT[TM-FS-013]: Each broad host root must be refused without an
/// explicit `allowed_mount_paths` opt-in. Each path is tested independently
/// because canonicalization can fail for some on a given host (e.g. /Users
/// only exists on macOS). A path that doesn't exist canonicalizes to an
/// error and the mount is skipped before reaching the sensitive-path check;
/// that is also a refusal, so the regression invariant holds either way.
#[tokio::test]
async fn mount_root_filesystem_blocked_without_allowlist() {
    let mut bash = Bash::builder()
        .mount_real_readonly_at("/", "/mnt/host")
        .build();
    let r = bash.exec("ls /mnt/host 2>&1; echo $?").await.unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Mounting / must be refused without allowlist, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn mount_etc_blocked_without_allowlist() {
    let mut bash = Bash::builder()
        .mount_real_readonly_at("/etc", "/mnt/etc")
        .build();
    let r = bash.exec("ls /mnt/etc 2>&1; echo $?").await.unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Mounting /etc must be refused without allowlist, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn mount_dev_blocked_without_allowlist() {
    let mut bash = Bash::builder()
        .mount_real_readonly_at("/dev", "/mnt/dev")
        .build();
    let r = bash.exec("ls /mnt/dev 2>&1; echo $?").await.unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Mounting /dev must be refused without allowlist, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn mount_sys_blocked_without_allowlist() {
    let mut bash = Bash::builder()
        .mount_real_readonly_at("/sys", "/mnt/sys")
        .build();
    let r = bash.exec("ls /mnt/sys 2>&1; echo $?").await.unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Mounting /sys must be refused without allowlist, got: {}",
        r.stdout
    );
}

#[cfg(unix)]
#[tokio::test]
async fn mount_secret_dir_component_blocked_without_allowlist() {
    use std::os::unix::fs::PermissionsExt;
    // Create a fake .ssh directory inside a sandbox and try to mount it.
    // The path component check must refuse it regardless of where it lives.
    let sandbox = tempfile::tempdir().unwrap();
    let secret_dir = sandbox.path().join(".ssh");
    std::fs::create_dir_all(&secret_dir).unwrap();
    let key_path = secret_dir.join("id_rsa");
    std::fs::write(&key_path, "PRIVATE KEY").unwrap();
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();

    let mut bash = Bash::builder()
        .mount_real_readonly_at(&secret_dir, "/mnt/keys")
        .build();
    let r = bash
        .exec("cat /mnt/keys/id_rsa 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        !r.stdout.contains("PRIVATE KEY"),
        "Mounting a path containing .ssh must be refused, got: {}",
        r.stdout
    );
}

/// THREAT[TM-FS-013]: An explicit `allowed_mount_paths` opt-in is the
/// documented escape hatch. When the embedder allowlists a sensitive path,
/// the mount succeeds.
#[cfg(unix)]
#[tokio::test]
async fn mount_secret_dir_component_allowed_via_explicit_allowlist() {
    let sandbox = tempfile::tempdir().unwrap();
    let secret_dir = sandbox.path().join(".aws");
    std::fs::create_dir_all(&secret_dir).unwrap();
    let cfg = secret_dir.join("config");
    std::fs::write(&cfg, "[default]\nregion=us-east-1\n").unwrap();

    let canonical = std::fs::canonicalize(&secret_dir).unwrap();
    let mut bash = Bash::builder()
        .allowed_mount_paths([&canonical])
        .mount_real_readonly_at(&secret_dir, "/mnt/aws")
        .build();
    let r = bash.exec("cat /mnt/aws/config 2>&1").await.unwrap();
    assert!(
        r.stdout.contains("us-east-1"),
        "Explicit allowlist must allow the mount, got: {}",
        r.stdout
    );
}

#[tokio::test]
async fn mount_allowlist_blocks_dotdot_escape() {
    let sandbox = tempfile::tempdir().unwrap();
    let allowed_root = sandbox.path().join("allowed");
    let secret_root = sandbox.path().join("secret");
    std::fs::create_dir_all(&allowed_root).unwrap();
    std::fs::create_dir_all(&secret_root).unwrap();
    std::fs::write(secret_root.join("data.txt"), "top-secret\n").unwrap();

    let escaped_mount = allowed_root.join("../secret");
    let mut bash = Bash::builder()
        .allowed_mount_paths([&allowed_root])
        .mount_real_readonly_at(&escaped_mount, "/mnt/data")
        .build();

    let r = bash
        .exec("cat /mnt/data/data.txt 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Dot-dot allowlist escape should be blocked, got: {}",
        r.stdout
    );
}

#[cfg(unix)]
#[tokio::test]
async fn mount_allowlist_blocks_symlink_escape() {
    use std::os::unix::fs::symlink;

    let sandbox = tempfile::tempdir().unwrap();
    let allowed_root = sandbox.path().join("allowed");
    let secret_root = sandbox.path().join("secret");
    std::fs::create_dir_all(&allowed_root).unwrap();
    std::fs::create_dir_all(&secret_root).unwrap();
    std::fs::write(secret_root.join("data.txt"), "top-secret\n").unwrap();

    let link_path = allowed_root.join("escape_link");
    symlink(&secret_root, &link_path).unwrap();

    let mut bash = Bash::builder()
        .allowed_mount_paths([&allowed_root])
        .mount_real_readonly_at(&link_path, "/mnt/data")
        .build();

    let r = bash
        .exec("cat /mnt/data/data.txt 2>&1; echo $?")
        .await
        .unwrap();
    assert!(
        r.stdout.trim().ends_with('1') || r.stdout.contains("No such file"),
        "Symlink allowlist escape should be blocked, got: {}",
        r.stdout
    );
}

// --- Runtime mount/unmount (exercises Bash::mount / Bash::unmount) ---

#[tokio::test]
async fn runtime_mount_readonly() {
    use bashkit::{PosixFs, RealFs, RealFsMode};
    use std::sync::Arc;

    let dir = setup_host_dir();
    let mut bash = Bash::new();

    let backend = RealFs::open(dir.path(), RealFsMode::ReadOnly)
        .await
        .unwrap();
    let fs: Arc<dyn bashkit::FileSystem> = Arc::new(PosixFs::new(backend));
    bash.mount("/mnt/host", fs).unwrap();

    let result = bash.exec("cat /mnt/host/hello.txt").await.unwrap();
    assert_eq!(result.stdout, "hello world\n");
}

#[tokio::test]
async fn runtime_unmount() {
    use bashkit::{PosixFs, RealFs, RealFsMode};
    use std::sync::Arc;

    let dir = setup_host_dir();
    let mut bash = Bash::new();

    let backend = RealFs::open(dir.path(), RealFsMode::ReadOnly)
        .await
        .unwrap();
    let fs: Arc<dyn bashkit::FileSystem> = Arc::new(PosixFs::new(backend));
    bash.mount("/mnt/host", fs).unwrap();

    let result = bash.exec("cat /mnt/host/hello.txt").await.unwrap();
    assert_eq!(result.exit_code, 0);

    bash.unmount("/mnt/host").unwrap();

    let result = bash.exec("cat /mnt/host/hello.txt 2>&1").await.unwrap();
    assert_ne!(
        result.exit_code, 0,
        "file should not be accessible after unmount"
    );
}

#[tokio::test]
async fn runtime_mount_readwrite() {
    use bashkit::{PosixFs, RealFs, RealFsMode};
    use std::sync::Arc;

    let dir = setup_host_dir();
    let mut bash = Bash::new();

    let backend = RealFs::open(dir.path(), RealFsMode::ReadWrite)
        .await
        .unwrap();
    let fs: Arc<dyn bashkit::FileSystem> = Arc::new(PosixFs::new(backend));
    bash.mount("/workspace", fs).unwrap();

    bash.exec("echo 'runtime write' > /workspace/runtime.txt")
        .await
        .unwrap();

    let content = std::fs::read_to_string(dir.path().join("runtime.txt")).unwrap();
    assert_eq!(content, "runtime write\n");
}

/// Issue #2388: built-in `touch` failed on Windows with
/// `io error: Access denied (os error 5)`.
/// Root cause: `RealFs::set_modified_time` opened the file read-only;
/// Windows `SetFileTime` requires `FILE_WRITE_ATTRIBUTES` on the handle.
/// Unix `futimens` ignores the fd open mode, so this passes before/after
/// on Linux/macOS and only fails on Windows before the fix.
#[tokio::test]
async fn realfs_touch_sets_mtime_issue_2388() {
    use bashkit::{Bash, PosixFs, RealFs, RealFsMode};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("touched.txt"), b"data").unwrap();

    let backend = RealFs::open(dir.path(), RealFsMode::ReadWrite)
        .await
        .unwrap();
    let fs: Arc<dyn bashkit::FileSystem> = Arc::new(PosixFs::new(backend));
    let mut bash = Bash::new();
    bash.mount("/workspace", fs).unwrap();

    let out = bash.exec("touch /workspace/touched.txt").await.unwrap();
    assert_eq!(out.exit_code, 0, "touch failed: {}", out.stderr);

    let mtime = std::fs::metadata(dir.path().join("touched.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert!(
        SystemTime::now().duration_since(mtime).unwrap() < Duration::from_secs(120),
        "mtime was not updated by touch"
    );
}

/// TM-FS-013: the shared mount denylist (`is_sensitive_mount_path`) is the one
/// place every mount path consults, so its behaviour is pinned here rather than
/// left to the callers that happen to exercise it.
///
/// These run on the Linux realfs job. The Windows-only half of the denylist —
/// drive/share-qualified `Users` trees and case-insensitive secret components —
/// lives in `windows_containment` above so the Windows job picks it up by the
/// same name filter it already uses.
mod sensitive_mount_paths {
    use bashkit::is_sensitive_mount_path;
    use std::path::Path;

    #[test]
    fn privileged_prefixes_and_secret_components_are_sensitive() {
        for path in [
            "/",
            "/etc",
            "/etc/ssl",
            "/root",
            "/home",
            "/home/alice",
            "/Users",
            "/proc",
            "/sys",
            "/dev",
            "/boot",
            "/private",
        ] {
            assert!(
                is_sensitive_mount_path(Path::new(path)),
                "{path} must be refused without an explicit allowlist entry"
            );
        }

        // Secret directories are refused wherever they live, not only in a home.
        for path in [
            "/srv/deploy/.ssh",
            "/srv/deploy/.aws/credentials",
            "/opt/app/.kube",
            "/opt/app/.docker",
            "/var/lib/x/.gnupg",
            "/var/lib/x/.gcloud",
        ] {
            assert!(
                is_sensitive_mount_path(Path::new(path)),
                "{path} contains a secret component and must be refused"
            );
        }
    }

    #[test]
    fn ordinary_project_paths_are_not_sensitive() {
        for path in [
            "/srv/app",
            "/var/lib/data",
            "/opt/workspace/src",
            // A secret name as a *substring* is not a component match.
            "/srv/app/.sshconfig",
            "/srv/app/ssh",
            "/srv/notdotssh",
        ] {
            assert!(
                !is_sensitive_mount_path(Path::new(path)),
                "{path} is an ordinary mount target and must stay allowed"
            );
        }
    }

    /// On Unix, `.SSH` is a genuinely different directory from `.ssh`, so the
    /// denylist stays case-sensitive here. The Windows job asserts the opposite
    /// for the same input, which is why this is pinned on both sides.
    #[test]
    #[cfg(not(windows))]
    fn secret_components_stay_case_sensitive_on_unix() {
        assert!(!is_sensitive_mount_path(Path::new("/srv/deploy/.SSH")));
        assert!(is_sensitive_mount_path(Path::new("/srv/deploy/.ssh")));
    }
}

// THREAT[TM-ESC-010]: chmod through a read-write mount sets only rwx bits
// on the host file, never setuid/setgid/sticky.
#[cfg(unix)]
#[tokio::test]
async fn realfs_chmod_drops_special_bits() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tool"), b"#!/bin/sh\n").unwrap();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/host")
        .build();
    let r = bash
        .exec("chmod 4755 /mnt/host/tool; chmod 6777 /mnt/host/tool")
        .await
        .unwrap();
    assert_eq!(r.exit_code, 0, "stderr: {}", r.stderr);
    let mode = std::fs::metadata(dir.path().join("tool"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o777, "mode {mode:o}");
}

// THREAT[TM-ESC-010]: copying a setuid file inside a read-write mount
// must not produce a setuid copy on the host.
#[cfg(unix)]
#[tokio::test]
async fn realfs_copy_drops_special_bits() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("tool");
    std::fs::write(&src, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o4755)).unwrap();
    let mut bash = builder_allowing_host_paths(&[dir.path()])
        .mount_real_readwrite_at(dir.path(), "/mnt/host")
        .build();
    let r = bash.exec("cp /mnt/host/tool /mnt/host/copy").await.unwrap();
    assert_eq!(r.exit_code, 0, "stderr: {}", r.stderr);
    let mode = std::fs::metadata(dir.path().join("copy"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o755, "mode {mode:o}");
}

// THREAT[TM-DOS-144]: a root real mount (read-only or read-write) keeps the
// configured FsLimits on the writable overlay instead of the defaults.
#[tokio::test]
async fn root_real_mount_keeps_filesystem_limits() {
    for readwrite in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker"), b"mounted\n").unwrap();
        let limits = bashkit::FsLimits::new().max_file_size(1024);
        let builder = builder_allowing_host_paths(&[dir.path()]).filesystem_limits(limits);
        let mut bash = if readwrite {
            builder.mount_real_readwrite(dir.path())
        } else {
            builder.mount_real_readonly(dir.path())
        }
        .build();
        let r = bash.exec("cat /marker").await.unwrap();
        assert_eq!(
            r.stdout, "mounted\n",
            "readwrite={readwrite}: mount not active"
        );
        let r = bash
            .exec("head -c 4096 /dev/zero > /big; echo rc=$?; wc -c < /big 2>/dev/null || echo size=none")
            .await
            .unwrap();
        assert!(
            !r.stdout.contains("rc=0"),
            "readwrite={readwrite}: write over max_file_size succeeded: {}",
            r.stdout
        );
        let size = r
            .stdout
            .lines()
            .nth(1)
            .and_then(|l| l.trim().parse::<u64>().ok())
            .unwrap_or(0);
        assert!(size <= 1024, "readwrite={readwrite}: /big is {size} bytes");
        assert!(
            !dir.path().join("big").exists()
                || std::fs::metadata(dir.path().join("big")).unwrap().len() <= 1024
        );
    }
}

/// #3305: `FsLimits::max_file_size` is the limit for reads from the host too,
/// for every way to mount a directory. It was 10 MB whatever the host set.
#[tokio::test]
async fn max_file_size_limits_reads_from_every_kind_of_mount() {
    use bashkit::FsLimits;

    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, len: usize| {
        std::fs::write(dir.path().join(name), vec![b'x'; len]).unwrap();
    };
    write("small", 100);
    write("exact", 1000);
    write("over", 1001);
    write("large", 10_000_001);
    write("huge", 20_000_001);

    let shells = |max: Option<u64>| {
        let host = dir.path();
        let builder = || {
            let builder = builder_allowing_host_paths(&[host]);
            match max {
                Some(max) => builder.filesystem_limits(FsLimits::new().max_file_size(max)),
                None => builder,
            }
        };
        [
            ("/m/", builder().mount_real_readonly_at(host, "/m").build()),
            ("/m/", builder().mount_real_readwrite_at(host, "/m").build()),
            ("/", builder().mount_real_readonly(host).build()),
            ("/", builder().mount_real_readwrite(host).build()),
        ]
    };
    for (max, reads, refuses) in [
        (None, vec!["small", "over"], vec!["large"]),
        (Some(1000), vec!["small", "exact"], vec!["over", "large"]),
        (Some(20_000_000), vec!["over", "large"], vec!["huge"]),
        (Some(u64::MAX), vec!["large", "huge"], vec![]),
    ] {
        for (at, mut bash) in shells(max) {
            // Reading in parts does not depend on the size of the file.
            for name in reads.iter().chain(&refuses) {
                let script = format!("head -c 8 {at}{name}; echo; head -c 3 < {at}{name}");
                let result = bash.exec(&script).await.unwrap();
                assert_eq!(result.stdout, "xxxxxxxx\nxxx", "{max:?} {at}{name}");
            }
            for name in &reads {
                let script = format!("sort {at}{name} | head -c 8");
                let result = bash.exec(&script).await.unwrap();
                assert_eq!(result.stdout, "xxxxxxxx", "{max:?} {at}{name}");
            }
            for name in &refuses {
                let result = bash.exec(&format!("sort {at}{name}")).await.unwrap();
                assert_ne!(result.exit_code, 0, "{max:?} {at}{name}");
                assert!(
                    result.stderr.contains("exceeds read limit"),
                    "{}",
                    result.stderr
                );
            }
        }
    }
}
