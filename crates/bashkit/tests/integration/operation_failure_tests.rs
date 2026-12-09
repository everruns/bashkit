//! Denied operations must remain observable shell failures, including force flags.
use bashkit::{Bash, FileSystem, FileSystemExt, InMemoryFs, MountableFs, OverlayFs, ReadOnlyFs};
use std::path::Path;
use std::sync::Arc;

async fn readonly_mount() -> (Bash, Arc<InMemoryFs>) {
    let protected = Arc::new(InMemoryFs::new());
    protected
        .write_file(Path::new("/brief"), b"keep\n")
        .await
        .unwrap();
    protected.mkdir(Path::new("/empty"), false).await.unwrap();
    protected.mkdir(Path::new("/dir"), false).await.unwrap();
    protected
        .write_file(Path::new("/dir/file"), b"keep")
        .await
        .unwrap();
    let root = Arc::new(MountableFs::new(Arc::new(InMemoryFs::new())));
    root.mount("/task", Arc::new(ReadOnlyFs::new(protected.clone())))
        .unwrap();
    (Bash::builder().fs(root).build(), protected)
}

#[tokio::test]
async fn tee_denied_operands_preserve_bytes_and_continue() {
    for flag in ["", "-a"] {
        let (mut bash, protected) = readonly_mount().await;
        let result = bash.exec(&format!(
            "echo before; printf '\\377z\\000' | tee {flag} /task/brief /tmp/copy /task/empty; echo status=$?; echo after"
        )).await.unwrap();
        assert_eq!(result.exit_code, 0);
        assert_eq!(
            result.stdout.as_bytes(),
            b"before\n\xffz\0status=1\nafter\n"
        );
        assert!(
            result
                .stderr
                .contains("tee: /task/brief: filesystem is read-only")
        );
        assert!(result.stderr.contains("tee: /task/empty:"));
        assert!(!result.stderr.contains("io error:"));
        assert_eq!(
            bash.fs().read_file(Path::new("/tmp/copy")).await.unwrap(),
            b"\xffz\0"
        );
        assert_eq!(
            protected.read_file(Path::new("/brief")).await.unwrap(),
            b"keep\n"
        );
    }
}

#[tokio::test]
async fn tee_rejects_unsupported_exit_modes_before_writing() {
    for mode in ["exit", "exit-nopipe"] {
        let mut bash = Bash::new();
        bash.fs()
            .write_file(Path::new("/tmp/copy"), b"keep")
            .await
            .unwrap();
        let result = bash
            .exec(&format!(
                "printf z | tee --output-error={mode} /tmp/copy /tmp/new"
            ))
            .await
            .unwrap();
        assert_eq!(result.exit_code, 1, "{mode}");
        assert!(result.stdout.is_empty());
        assert!(result.stderr.contains("unsupported output-error mode"));
        assert_eq!(
            bash.fs().read_file(Path::new("/tmp/copy")).await.unwrap(),
            b"keep"
        );
        assert!(!bash.fs().exists(Path::new("/tmp/new")).await.unwrap());
    }
    for flag in [
        "--output-error=warn",
        "--output-error=warn-nopipe",
        "--output-error",
        "-p",
    ] {
        let (mut bash, _) = readonly_mount().await;
        let result = bash
            .exec(&format!("printf z | tee {flag} /task/brief /tmp/copy"))
            .await
            .unwrap();
        assert_eq!(result.exit_code, 1, "{flag}");
        assert_eq!(result.stdout, "z");
        assert!(result.stderr.contains("filesystem is read-only"));
        assert_eq!(
            bash.fs().read_file(Path::new("/tmp/copy")).await.unwrap(),
            b"z"
        );
    }
}

#[tokio::test]
async fn rm_directory_flag_removes_only_empty_directories() {
    for flag in ["-d", "--dir", "-fd"] {
        let (mut bash, protected) = readonly_mount().await;
        let result = bash.exec(&format!(
            "mkdir /tmp/empty /tmp/full; touch /tmp/full/file /tmp/file; rm {flag} /tmp/full /task/empty /tmp/empty /tmp/file"
        )).await.unwrap();
        assert_eq!(result.exit_code, 1, "{flag}");
        assert!(result.stderr.contains("/tmp/full"));
        assert!(result.stderr.contains("filesystem is read-only"));
        assert!(bash.fs().exists(Path::new("/tmp/full/file")).await.unwrap());
        assert!(protected.exists(Path::new("/empty")).await.unwrap());
        assert!(
            !bash.fs().exists(Path::new("/tmp/empty")).await.unwrap(),
            "{flag}"
        );
        assert!(!bash.fs().exists(Path::new("/tmp/file")).await.unwrap());
        let success = bash
            .exec(&format!("mkdir /tmp/empty; rm {flag} /tmp/empty"))
            .await
            .unwrap();
        assert_eq!(success.exit_code, 0, "{flag}");
        let recursive = bash.exec("rm -rd /tmp/full").await.unwrap();
        assert_eq!(recursive.exit_code, 0);
        assert!(!bash.fs().exists(Path::new("/tmp/full")).await.unwrap());
    }
}

#[tokio::test]
async fn force_only_suppresses_missing_removal_operands() {
    for command in [
        "rm -f /task/brief",
        "rm --force /task/brief",
        "rm -rf /task/dir",
        "rm --recursive --force /task/dir",
    ] {
        let (mut bash, protected) = readonly_mount().await;
        let result = bash.exec(command).await.unwrap();
        assert_eq!(result.exit_code, 1, "{command}");
        assert!(
            result.stderr.contains("filesystem is read-only"),
            "{command}: {}",
            result.stderr
        );
        assert_eq!(
            protected.read_file(Path::new("/brief")).await.unwrap(),
            b"keep\n"
        );
        assert!(protected.exists(Path::new("/dir/file")).await.unwrap());
    }
    let (mut bash, _) = readonly_mount().await;
    let result = bash
        .exec("touch /tmp/remove; rm -f /task/brief /tmp/remove")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 1);
    assert!(!bash.fs().exists(Path::new("/tmp/remove")).await.unwrap());
    for command in ["rm -f", "rm -f /task/missing", "rm -rf /task/missing"] {
        let result = bash.exec(command).await.unwrap();
        assert_eq!(result.exit_code, 0, "{command}");
        assert!(result.stderr.is_empty());
    }
}

#[tokio::test]
async fn related_rmdir_preserves_the_denial_reason() {
    let (mut bash, protected) = readonly_mount().await;
    let result = bash
        .exec("rmdir --ignore-fail-on-non-empty /task/empty; echo status=$?; echo after")
        .await
        .unwrap();
    assert_eq!(result.stdout, "status=1\nafter\n");
    assert!(
        result.stderr.contains("filesystem is read-only"),
        "{}",
        result.stderr
    );
    assert!(protected.exists(Path::new("/empty")).await.unwrap());
}

#[tokio::test]
async fn disabled_http_fails_in_every_output_mode() {
    for flags in ["", "-v", "-h", "-b", "-o /tmp/download"] {
        let mut bash = Bash::new();
        let result = bash
            .exec(&format!("http {flags} https://example.invalid"))
            .await
            .unwrap();
        assert_eq!(result.exit_code, 1, "{flags}");
        assert!(result.stdout.is_empty(), "{flags}");
        assert!(
            result.stderr.contains("network access not configured"),
            "{flags}"
        );
        assert!(!bash.fs().exists(Path::new("/tmp/download")).await.unwrap());
    }
    let mut bash = Bash::new();
    let result = bash
        .exec("http https://example.invalid && echo success; echo status=$?")
        .await
        .unwrap();
    assert_eq!(result.stdout, "status=1\n");
}

#[tokio::test]
async fn http_preview_requires_explicit_offline_mode() {
    let mut bash = Bash::new();
    let result = bash
        .exec("http --offline POST https://example.invalid name=value")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0);
    assert!(result.stdout.contains("POST https://example.invalid"));
    assert!(result.stdout.contains("value"));
    assert!(result.stderr.is_empty());
}

#[tokio::test]
async fn overlay_starts_with_only_lower_entries_and_supports_copy_on_write() {
    let lower = Arc::new(InMemoryFs::new());
    for path in ["/dev", "/home", "/tmp"] {
        lower.remove(Path::new(path), true).await.unwrap();
    }
    lower
        .write_file(Path::new("/brief"), b"keep")
        .await
        .unwrap();
    let overlay = OverlayFs::new(lower.clone());
    let names: Vec<_> = overlay
        .read_dir(Path::new("/"))
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["brief"]);
    for path in ["/dev", "/home", "/tmp", "/dev/null"] {
        assert!(!overlay.exists(Path::new(path)).await.unwrap(), "{path}");
        assert!(overlay.stat(Path::new(path)).await.is_err(), "{path}");
    }
    overlay
        .write_file(Path::new("/brief"), b"changed")
        .await
        .unwrap();
    overlay.mkdir(Path::new("/new"), false).await.unwrap();
    assert_eq!(lower.read_file(Path::new("/brief")).await.unwrap(), b"keep");
    assert!(!lower.exists(Path::new("/new")).await.unwrap());
    // Shell-root construction retains its standard layout.
    assert!(
        InMemoryFs::new()
            .exists(Path::new("/dev/null"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn empty_upper_copies_existing_parents_for_directory_creation() {
    let lower = Arc::new(InMemoryFs::new());
    lower.mkdir(Path::new("/project/deep"), true).await.unwrap();
    lower.chmod(Path::new("/project"), 0o700).await.unwrap();
    lower
        .chmod(Path::new("/project/deep"), 0o750)
        .await
        .unwrap();
    let overlay = OverlayFs::new(lower.clone());
    overlay
        .mkdir(Path::new("/project/deep/child"), false)
        .await
        .unwrap();
    assert_eq!(
        overlay.stat(Path::new("/project")).await.unwrap().mode,
        0o700
    );
    assert_eq!(
        overlay.stat(Path::new("/project/deep")).await.unwrap().mode,
        0o750
    );
    assert!(
        !lower
            .exists(Path::new("/project/deep/child"))
            .await
            .unwrap()
    );
    assert!(
        overlay
            .mkdir(Path::new("/missing/child"), false)
            .await
            .is_err()
    );
    assert!(!overlay.exists(Path::new("/missing")).await.unwrap());

    let baseline = OverlayFs::new(lower.clone()).usage().dir_count;
    let limited =
        OverlayFs::with_limits(lower, bashkit::FsLimits::new().max_dir_count(baseline + 2));
    assert!(
        limited
            .mkdir(Path::new("/project/deep/child"), false)
            .await
            .is_err()
    );
    assert!(
        limited
            .upper()
            .read_dir(Path::new("/"))
            .await
            .unwrap()
            .is_empty()
    );

    let mut bash = Bash::builder().mount_text("/input", "fixture").build();
    let result = bash.exec("mktemp -d").await.unwrap();
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert!(result.stdout.starts_with("/tmp/"));
    assert_eq!(
        bash.fs().stat(Path::new("/tmp")).await.unwrap().mode,
        0o1777
    );
}

#[tokio::test]
async fn mounted_shell_inputs_keep_null_device_emulation() {
    let mut bash = Bash::builder().mount_text("/input", "fixture").build();
    let result = bash
        .exec("echo z | tee /dev/null; cat /dev/null")
        .await
        .unwrap();
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.stdout, "z\n");
}

// Inject errors independently at metadata, mutation, and listing boundaries.
struct FailingFs {
    inner: InMemoryFs,
    operation: &'static str,
    error: fn() -> bashkit::Error,
}
impl bashkit::FileSystemExt for FailingFs {}
impl FailingFs {
    fn check(&self, operation: &str, path: &Path) -> bashkit::Result<()> {
        if self.operation == operation && path == Path::new("/fault") {
            return Err((self.error)());
        }
        Ok(())
    }
}
#[bashkit::async_trait]
impl FileSystem for FailingFs {
    async fn read_file(&self, path: &Path) -> bashkit::Result<Vec<u8>> {
        self.inner.read_file(path).await
    }
    async fn write_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.check("write_file", path)?;
        self.inner.write_file(path, content).await
    }
    async fn append_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.check("append_file", path)?;
        self.inner.append_file(path, content).await
    }
    async fn mkdir(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.inner.mkdir(path, recursive).await
    }
    async fn remove(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.check("remove", path)?;
        self.inner.remove(path, recursive).await
    }
    async fn stat(&self, path: &Path) -> bashkit::Result<bashkit::Metadata> {
        self.check("stat", path)?;
        self.inner.stat(path).await
    }
    async fn read_dir(&self, path: &Path) -> bashkit::Result<Vec<bashkit::DirEntry>> {
        self.check("read_dir", path)?;
        self.inner.read_dir(path).await
    }
    async fn exists(&self, path: &Path) -> bashkit::Result<bool> {
        self.inner.exists(path).await
    }
    async fn rename(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.inner.rename(from, to).await
    }
    async fn copy(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.inner.copy(from, to).await
    }
    async fn symlink(&self, target: &Path, link: &Path) -> bashkit::Result<()> {
        self.inner.symlink(target, link).await
    }
    async fn read_link(&self, path: &Path) -> bashkit::Result<std::path::PathBuf> {
        self.inner.read_link(path).await
    }
    async fn chmod(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.inner.chmod(path, mode).await
    }
}

fn denied() -> bashkit::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied by fixture").into()
}
fn cancelled() -> bashkit::Error {
    bashkit::Error::Cancelled
}
fn exhausted() -> bashkit::Error {
    bashkit::Error::ResourceLimit(bashkit::LimitExceeded::MaxCommands(1))
}
fn vanished() -> bashkit::Error {
    std::io::Error::from(std::io::ErrorKind::NotFound).into()
}

async fn faulty_bash(
    operation: &'static str,
    error: fn() -> bashkit::Error,
    directory: bool,
) -> Bash {
    let inner = InMemoryFs::new();
    if directory {
        inner.mkdir(Path::new("/fault"), false).await.unwrap();
    } else {
        inner
            .write_file(Path::new("/fault"), b"keep")
            .await
            .unwrap();
    }
    Bash::builder()
        .fs(Arc::new(FailingFs {
            inner,
            operation,
            error,
        }))
        .build()
}

#[tokio::test]
async fn force_reports_metadata_denials_and_only_ignores_not_found_races() {
    let mut bash = faulty_bash("stat", denied, false).await;
    let result = bash.exec("rm -f /fault /missing").await.unwrap();
    assert_eq!(result.exit_code, 1);
    assert!(result.stderr.contains("denied by fixture"));
    assert!(!result.stderr.contains("/missing"));
    let mut bash = faulty_bash("remove", vanished, false).await;
    assert_eq!(bash.exec("rm -f /fault").await.unwrap().exit_code, 0);
    assert_eq!(bash.exec("rm /fault").await.unwrap().exit_code, 1);
}

#[tokio::test]
async fn rmdir_listing_errors_are_shell_failures_with_continuation() {
    let mut bash = faulty_bash("read_dir", denied, true).await;
    let result = bash
        .exec("rmdir /fault; echo status=$?; echo after")
        .await
        .unwrap();
    assert_eq!(result.stdout, "status=1\nafter\n");
    assert!(result.stderr.contains("denied by fixture"));
}

#[tokio::test]
async fn filesystem_host_failures_are_never_downgraded_to_shell_success() {
    for error in [cancelled as fn() -> bashkit::Error, exhausted] {
        for (operation, command, directory) in [
            ("stat", "rm -f /fault", false),
            ("remove", "rm -f /fault", false),
            ("write_file", "echo hi | tee /fault", false),
            ("append_file", "echo hi | tee -a /fault", false),
            ("stat", "rmdir /fault", true),
            ("read_dir", "rmdir /fault", true),
            ("remove", "rmdir /fault", true),
        ] {
            let mut bash = faulty_bash(operation, error, directory).await;
            let result = bash.exec(command).await;
            assert!(
                matches!(
                    result,
                    Err(bashkit::Error::Cancelled | bashkit::Error::ResourceLimit(_))
                ),
                "{operation}: {command}"
            );
        }
    }
}

struct RuntimeFailure;
#[bashkit::async_trait]
impl bashkit::Builtin for RuntimeFailure {
    async fn execute(
        &self,
        _: bashkit::BuiltinContext<'_>,
    ) -> bashkit::Result<bashkit::ExecResult> {
        Err(bashkit::Error::Execution("fixture stopped".into()))
    }
}

#[tokio::test]
async fn partial_output_survives_runtime_failures_in_callbacks_and_sinks() {
    use bashkit::{ExecOptions, ExecutionLimits};
    use std::sync::Mutex;
    for live in [false, true] {
        for (limits, script) in [
            (
                ExecutionLimits::new().max_commands(4),
                "echo before; echo warning >&2; echo 1; echo 2; echo 3",
            ),
            (
                ExecutionLimits::new().max_loop_iterations(2),
                "echo before; echo warning >&2; for i in 1 2 3; do echo $i; done",
            ),
            (
                ExecutionLimits::new().timeout(std::time::Duration::from_millis(100)),
                "echo before; echo warning >&2; sleep 1",
            ),
            (
                ExecutionLimits::new().max_function_depth(2),
                "echo before; echo warning >&2; f() { echo inside; f; }; f",
            ),
            (
                ExecutionLimits::new(),
                "echo before; echo warning >&2; f() { echo inside; fail; }; f",
            ),
        ] {
            let mut bash = Bash::builder()
                .limits(limits)
                .builtin("fail", Box::new(RuntimeFailure))
                .build();
            let (result, out, err) = if live {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let result = bash.execute(script).stdout(&mut out).stderr(&mut err).await;
                (result, out, err)
            } else {
                let capture = Arc::new(Mutex::new((Vec::new(), Vec::new())));
                let writer = capture.clone();
                let result = bash
                    .exec_with_options(
                        script,
                        ExecOptions::new().streaming(Box::new(move |out, err| {
                            let mut capture = writer.lock().unwrap();
                            capture.0.extend_from_slice(out.as_bytes());
                            capture.1.extend_from_slice(err.as_bytes());
                        })),
                    )
                    .await;
                let (out, err) = capture.lock().unwrap().clone();
                (result, out, err)
            };
            assert!(result.is_err(), "live={live}: {script}");
            assert!(out.starts_with(b"before\n"), "live={live}: {script}");
            assert_eq!(err, b"warning\n", "live={live}: {script}");
            // A failure must not poison the reused session or replay old output.
            let recovered = bash.exec("echo recovered").await.unwrap();
            assert_eq!(recovered.stdout, "recovered\n");
            assert!(recovered.stderr.is_empty());
        }
    }
}

#[tokio::test]
async fn related_mutations_fail_visibly_on_readonly_mounts() {
    for command in [
        "touch /task/brief",
        "mkdir /task/new",
        "cp /task/brief /task/copy",
        "mv /task/brief /task/moved",
        "ln -s /task/brief /task/link",
        "truncate -s 0 /task/brief",
        "chmod 777 /task/brief",
        "echo changed > /task/brief",
        "echo changed >> /task/brief",
    ] {
        let (mut bash, fs) = readonly_mount().await;
        let result = bash.exec(command).await.unwrap();
        assert_ne!(result.exit_code, 0, "{command}");
        assert!(!result.stderr.is_empty(), "{command}");
        assert_eq!(
            fs.read_file(Path::new("/brief")).await.unwrap(),
            b"keep\n",
            "{command}"
        );
    }
}
