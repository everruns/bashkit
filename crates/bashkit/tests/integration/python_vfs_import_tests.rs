// Embedded Monty python3: `import` of local `.py` modules from the VFS
// (`PythonLimits::vfs_imports`, issue #3108).
//
// Functional coverage pins CPython's search order (script dir or cwd, then
// PYTHONPATH, package `__path__` for submodules). Security coverage pins the
// THREAT[TM-PY-040] invariants: off by default, VFS-only reads, no shadowing
// of bundled modules, per-run module/size/search caps, VM limits during
// import-time code, no cross-run or cross-tenant module state, and no host
// details in errors.

#![cfg(feature = "python")]

use bashkit::{
    Bash, DirEntry, ExecutionLimits, FileSystem, FileSystemExt, FsLimits, FsUsage, InMemoryFs,
    Metadata, PythonLimits, ReadCharge, VfsSnapshot, async_trait,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

const OPT_IN: &str = "BASHKIT_ALLOW_INPROCESS_PYTHON";

fn imports_on() -> PythonLimits {
    PythonLimits::default().vfs_imports(true)
}

fn bash_with(limits: PythonLimits) -> Bash {
    Bash::builder()
        .python_with_limits(limits)
        .env(OPT_IN, "1")
        .build()
}

async fn write(bash: &Bash, path: &str, content: &str) {
    let path = Path::new(path);
    if let Some(parent) = path.parent() {
        bash.fs().mkdir(parent, true).await.unwrap();
    }
    bash.fs()
        .write_file(path, content.as_bytes())
        .await
        .unwrap();
}

/// The issue's skill layout.
async fn skill(bash: &Bash) {
    write(bash, "/skill/lib/__init__.py", "").await;
    write(
        bash,
        "/skill/lib/client.py",
        "def fetch(x):\n    return f'fetched:{x}'\n",
    )
    .await;
    write(bash, "/skill/lib/schema.py", "FIELDS = ['id', 'name']\n").await;
    write(
        bash,
        "/skill/scripts/fetch.py",
        "from lib.client import fetch\nprint(fetch(1))\n",
    )
    .await;
    write(
        bash,
        "/skill/scripts/transform.py",
        "import lib.schema as s\nprint(s.FIELDS)\n",
    )
    .await;
    write(bash, "/skill/scripts/helper.py", "X = 'sibling'\n").await;
    write(
        bash,
        "/skill/scripts/sib.py",
        "import helper\nprint(helper.X)\n",
    )
    .await;
}

fn last_err_line(stderr: &str) -> &str {
    stderr.trim_end().lines().last().unwrap_or("")
}

/// Counts VFS calls so tests can bound host work per import.
struct CountingFs {
    inner: InMemoryFs,
    stats: AtomicUsize,
    reads: AtomicUsize,
    read_paths: std::sync::Mutex<Vec<PathBuf>>,
}

impl CountingFs {
    fn new() -> Self {
        Self {
            inner: InMemoryFs::new(),
            stats: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            read_paths: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn calls(&self) -> (usize, usize) {
        (
            self.stats.load(Ordering::SeqCst),
            self.reads.load(Ordering::SeqCst),
        )
    }
    fn reset(&self) {
        self.stats.store(0, Ordering::SeqCst);
        self.reads.store(0, Ordering::SeqCst);
        self.read_paths.lock().unwrap().clear();
    }
    fn read_paths(&self) -> Vec<PathBuf> {
        self.read_paths.lock().unwrap().clone()
    }
}

#[async_trait]
impl FileSystemExt for CountingFs {
    fn usage(&self) -> FsUsage {
        self.inner.usage()
    }
    async fn mkfifo(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.inner.mkfifo(path, mode).await
    }
    fn limits(&self) -> FsLimits {
        self.inner.limits()
    }
    fn vfs_snapshot(&self) -> Option<VfsSnapshot> {
        self.inner.vfs_snapshot()
    }
    fn vfs_restore(&self, snapshot: &VfsSnapshot) -> bashkit::Result<()> {
        self.inner.vfs_restore(snapshot)
    }
}

#[async_trait]
impl FileSystem for CountingFs {
    async fn read_file(&self, path: &Path) -> bashkit::Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read_file(path).await
    }
    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> bashkit::Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.read_paths.lock().unwrap().push(path.to_path_buf());
        self.inner.read_file_bounded(path, charge).await
    }
    async fn write_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn append_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.inner.append_file(path, content).await
    }
    async fn mkdir(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.inner.mkdir(path, recursive).await
    }
    async fn remove(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.inner.remove(path, recursive).await
    }
    async fn stat(&self, path: &Path) -> bashkit::Result<Metadata> {
        self.stats.fetch_add(1, Ordering::SeqCst);
        self.inner.stat(path).await
    }
    async fn read_dir(&self, path: &Path) -> bashkit::Result<Vec<DirEntry>> {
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
    async fn read_link(&self, path: &Path) -> bashkit::Result<PathBuf> {
        self.inner.read_link(path).await
    }
    async fn chmod(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.inner.chmod(path, mode).await
    }
    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> bashkit::Result<()> {
        self.inner.set_modified_time(path, time).await
    }
}

fn counting_bash(limits: PythonLimits) -> (Bash, Arc<CountingFs>) {
    let fs = Arc::new(CountingFs::new());
    let bash = Bash::builder()
        .fs(fs.clone())
        .python_with_limits(limits)
        .env(OPT_IN, "1")
        .build();
    (bash, fs)
}

// =============================================================================
// Opt-in
// =============================================================================

mod opt_in {
    use super::*;

    #[tokio::test]
    async fn off_by_default() {
        assert!(!PythonLimits::default().vfs_imports);
        let mut bash = Bash::builder().python().env(OPT_IN, "1").build();
        skill(&bash).await;
        let r = bash
            .exec("cd /skill/scripts && python3 sib.py")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "ModuleNotFoundError: No module named 'helper'"
        );
    }

    #[tokio::test]
    async fn off_does_not_touch_the_vfs() {
        let (mut bash, fs) = counting_bash(PythonLimits::default());
        skill(&bash).await;
        bash.exec("cd /skill/scripts").await.unwrap();
        fs.reset();
        let r = bash.exec("python3 -c 'import helper'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            fs.calls(),
            (0, 0),
            "disabled imports must not probe the VFS"
        );
    }
}

// =============================================================================
// Search order (CPython sys.path)
// =============================================================================

mod search_order {
    use super::*;

    #[tokio::test]
    async fn sibling_of_script_from_any_cwd() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec("cd / && python3 /skill/scripts/sib.py")
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "sibling\n");
    }

    #[tokio::test]
    async fn script_run_does_not_search_cwd() {
        // CPython: sys.path[0] is the script dir, not the cwd.
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec("cd /skill && python3 scripts/fetch.py")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "ModuleNotFoundError: No module named 'lib'"
        );
    }

    #[tokio::test]
    async fn pythonpath_reaches_shared_package() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec(
                "export PYTHONPATH=/skill\n\
                 cd /skill && python3 scripts/fetch.py && python3 scripts/transform.py",
            )
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "fetched:1\n['id', 'name']\n");
    }

    #[tokio::test]
    async fn relative_pythonpath_resolves_against_cwd() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec("cd /skill && PYTHONPATH=::.: python3 scripts/fetch.py")
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "fetched:1\n");
    }

    #[tokio::test]
    async fn unexported_pythonpath_is_ignored() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec("PYTHONPATH=/skill; cd /skill/scripts && python3 fetch.py")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("No module named 'lib'"));
    }

    #[tokio::test]
    async fn inline_and_stdin_search_cwd() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec(
                "cd /skill && python3 -c 'from lib.client import fetch; print(fetch(2))'\n\
                 cd /skill && echo 'import lib.schema; print(lib.schema.FIELDS[0])' | python3",
            )
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "fetched:2\nid\n");
    }

    #[tokio::test]
    async fn script_dir_before_pythonpath() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/a/m.py", "WHO = 'script dir'\n").await;
        write(&bash, "/b/m.py", "WHO = 'pythonpath'\n").await;
        write(&bash, "/a/main.py", "import m\nprint(m.WHO)\n").await;
        let r = bash.exec("PYTHONPATH=/b python3 /a/main.py").await.unwrap();
        assert_eq!(r.stdout, "script dir\n");
    }

    #[tokio::test]
    async fn package_init_before_module() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/m.py", "WHO = 'module'\n").await;
        write(&bash, "/w/m/__init__.py", "WHO = 'package'\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import m; print(m.WHO)'")
            .await
            .unwrap();
        assert_eq!(r.stdout, "package\n");
    }

    #[tokio::test]
    async fn directory_named_like_a_module_is_skipped() {
        let mut bash = bash_with(imports_on());
        bash.fs().mkdir(Path::new("/w/m.py"), true).await.unwrap();
        let r = bash.exec("cd /w && python3 -c 'import m'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "ModuleNotFoundError: No module named 'm'"
        );
    }
}

// =============================================================================
// Module semantics
// =============================================================================

mod semantics {
    use super::*;

    #[tokio::test]
    async fn module_dunders() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec(
                "cd /skill && python3 -c 'import lib.client as c, lib\n\
                 print(c.__name__, c.__file__)\nprint(lib.__file__)'",
            )
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(
            r.stdout,
            "lib.client /skill/lib/client.py\n/skill/lib/__init__.py\n"
        );
    }

    #[tokio::test]
    async fn module_body_runs_once_per_run() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/once.py", "print('loaded')\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import once\nimport once as o2\nfrom once import __name__ as n'")
            .await
            .unwrap();
        assert_eq!(r.stdout, "loaded\n");
    }

    #[tokio::test]
    async fn each_run_reads_fresh_source() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/v.py", "N = 1\n").await;
        let r1 = bash
            .exec("cd /w && python3 -c 'import v; print(v.N)'")
            .await
            .unwrap();
        write(&bash, "/w/v.py", "N = 2\n").await;
        let r2 = bash
            .exec("cd /w && python3 -c 'import v; print(v.N)'")
            .await
            .unwrap();
        assert_eq!(
            (r1.stdout.to_string(), r2.stdout.to_string()),
            ("1\n".to_string(), "2\n".to_string())
        );
    }

    #[tokio::test]
    async fn circular_import_sees_partial_module() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/a.py", "A = 1\nimport b\nB = b.B\n").await;
        write(&bash, "/w/b.py", "import a\nB = a.A + 1\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import a; print(a.B)'")
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "2\n");
    }

    #[tokio::test]
    async fn missing_names_raise_like_cpython() {
        let mut bash = bash_with(imports_on());
        skill(&bash).await;
        let r = bash
            .exec(
                "cd /skill\n\
                 python3 -c 'import nope'\n\
                 python3 -c 'import lib.nope'\n\
                 python3 -c 'from lib import nope'\n\
                 python3 -c 'import lib.schema.deeper'",
            )
            .await
            .unwrap();
        let lines: Vec<&str> = r.stderr.lines().filter(|l| l.contains("Error:")).collect();
        assert_eq!(lines.len(), 4, "{}", r.stderr);
        assert_eq!(lines[0], "ModuleNotFoundError: No module named 'nope'");
        assert_eq!(lines[1], "ModuleNotFoundError: No module named 'lib.nope'");
        assert!(lines[2].starts_with("ImportError: cannot import name 'nope' from 'lib'"));
        assert!(lines[3].starts_with("ModuleNotFoundError: No module named 'lib.schema.deeper'"));
    }

    #[tokio::test]
    async fn import_error_is_catchable() {
        let mut bash = bash_with(imports_on());
        let r = bash
            .exec(
                "python3 -c 'try:\n    import yaml\nexcept ImportError:\n    print(\"fallback\")'",
            )
            .await
            .unwrap();
        assert_eq!(r.stdout, "fallback\n");
    }

    #[tokio::test]
    async fn relative_import_fails_cleanly() {
        // Monty does not support relative imports yet; they fail cleanly.
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/pkg/__init__.py", "from . import sib\n").await;
        write(&bash, "/w/pkg/sib.py", "X = 1\n").await;
        let r = bash.exec("cd /w && python3 -c 'import pkg'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "ImportError: attempted relative import with no known parent package"
        );
    }

    #[tokio::test]
    async fn unicode_module_name() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/модуль.py", "X = 'ok'\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import модуль; print(модуль.X)'")
            .await
            .unwrap();
        assert_eq!(r.stdout, "ok\n");
    }

    #[tokio::test]
    async fn syntax_error_in_module_points_at_vfs_file() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/bad.py", "def (:\n").await;
        let r = bash.exec("cd /w && python3 -c 'import bad'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("/w/bad.py"), "{}", r.stderr);
        assert!(r.stderr.contains("SyntaxError"), "{}", r.stderr);
    }

    #[tokio::test]
    async fn non_utf8_module_is_a_syntax_error() {
        let mut bash = bash_with(imports_on());
        bash.fs().mkdir(Path::new("/w"), true).await.unwrap();
        bash.fs()
            .write_file(Path::new("/w/bin.py"), &[0x58, 0x3d, 0xff, 0xfe, 0x0a])
            .await
            .unwrap();
        let r = bash.exec("cd /w && python3 -c 'import bin'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "SyntaxError: Non-UTF-8 code in file '/w/bin.py'"
        );
    }
}

// =============================================================================
// Security: shadowing, traversal, host isolation
// =============================================================================

mod isolation {
    use super::*;

    #[tokio::test]
    async fn vfs_files_never_shadow_bundled_modules() {
        let mut bash = bash_with(imports_on());
        for name in [
            "json", "os", "sys", "re", "math", "pathlib", "datetime", "typing", "asyncio",
        ] {
            write(
                &bash,
                &format!("/w/{name}.py"),
                "raise SystemExit('shadowed')\n",
            )
            .await;
            write(
                &bash,
                &format!("/w/{name}/__init__.py"),
                "raise SystemExit('shadowed')\n",
            )
            .await;
        }
        let r = bash
            .exec(
                "cd /w && PYTHONPATH=/w python3 -c 'import json, os, sys, re, math, pathlib, \
                 datetime, typing, asyncio; print(json.dumps([1]))'",
            )
            .await
            .unwrap();
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "[1]\n");
    }

    #[tokio::test]
    async fn host_directories_are_unreachable() {
        // A real host dir with a module, named by absolute path and by `..`.
        let host = tempfile::tempdir().unwrap();
        std::fs::write(host.path().join("hostmod.py"), "print('HOST CODE RAN')\n").unwrap();
        let host_dir = host.path().to_string_lossy().into_owned();
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/x.py", "").await;
        let script = format!(
            "cd /w\n\
             PYTHONPATH='{host_dir}' python3 -c 'import hostmod'\n\
             PYTHONPATH='/w/../../../../..{host_dir}' python3 -c 'import hostmod'\n\
             PYTHONPATH='../../../../../../{host_dir}' python3 -c 'import hostmod'"
        );
        let r = bash.exec(&script).await.unwrap();
        assert!(!r.stdout.contains("HOST CODE RAN"));
        assert_eq!(
            r.stderr
                .matches("ModuleNotFoundError: No module named 'hostmod'")
                .count(),
            3,
            "{}",
            r.stderr
        );
    }

    #[tokio::test]
    async fn dotdot_and_symlinks_stay_inside_the_vfs() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/secret/s.py", "TOKEN = 'vfs-only'\n").await;
        bash.fs().mkdir(Path::new("/w"), true).await.unwrap();
        // A symlink to a host path resolves in the VFS, where it does not exist.
        bash.fs()
            .symlink(Path::new("/nonexistent/host.py"), Path::new("/w/host.py"))
            .await
            .unwrap();
        // A symlink to another VFS file behaves like open(): readable.
        bash.fs()
            .symlink(Path::new("/secret/s.py"), Path::new("/w/link.py"))
            .await
            .unwrap();
        let r = bash
            .exec(
                "cd /w\n\
                 python3 -c 'import host'\n\
                 python3 -c 'import link; print(link.TOKEN)'\n\
                 PYTHONPATH=/w/../secret python3 -c 'import s; print(s.TOKEN)'",
            )
            .await
            .unwrap();
        assert!(r.stderr.contains("No module named 'host'"), "{}", r.stderr);
        assert_eq!(r.stdout, "vfs-only\nvfs-only\n");
    }

    #[tokio::test]
    async fn import_reaches_nothing_open_cannot() {
        // Same answer from open() and import for every probe.
        let mut bash = bash_with(imports_on());
        write(&bash, "/data/m.py", "V = 7\n").await;
        let r = bash
            .exec(
                "cd /data && python3 -c 'print(open(\"/data/m.py\").read().strip())\nimport m\nprint(m.V)'",
            )
            .await
            .unwrap();
        assert_eq!(r.stdout, "V = 7\n7\n");
    }

    #[tokio::test]
    async fn only_identifier_names_reach_the_host() {
        // Monty has no `__import__` or `importlib`, so a module name can only
        // come from an `import` statement, which the parser limits to dotted
        // identifiers. `exec` of a hostile statement is a SyntaxError and
        // must not probe the VFS. (`ImportArgs::candidates` rejects
        // non-identifier names again on the host side.)
        let (mut bash, fs) = counting_bash(imports_on());
        bash.exec("mkdir -p /w; cd /w").await.unwrap();
        fs.reset();
        let r = bash
            .exec(
                "python3 -c '\n\
                 for src in [\"import ../x\", \"import /w/x\", \"import x/y\", \"import x\\x00\", \"from .. import x\"]:\n\
                 \x20   try:\n\
                 \x20       exec(src)\n\
                 \x20   except BaseException as e:\n\
                 \x20       print(type(e).__name__)\n\
                 for probe in [\"__import__\", \"importlib\"]:\n\
                 \x20   try:\n\
                 \x20       eval(probe)\n\
                 \x20       print(\"PRESENT\", probe)\n\
                 \x20   except NameError:\n\
                 \x20       pass'",
            )
            .await
            .unwrap();
        assert!(!r.stdout.contains("PRESENT"), "{}", r.stdout);
        assert!(
            r.stdout.lines().all(|l| l != "ModuleNotFoundError"),
            "{}",
            r.stdout
        );
        assert_eq!(
            fs.calls().1,
            0,
            "hostile names probed the VFS: {}",
            r.stdout
        );
    }

    #[tokio::test]
    async fn package_path_is_capped_and_sanitized() {
        let (mut bash, fs) = counting_bash(imports_on());
        // A package that rewrites its own __path__ to many, odd directories.
        write(
            &bash,
            "/w/pkg/__init__.py",
            "__path__ = ['rel', '/nul\\x00dir', ''] + ['/d%d' % i for i in range(5000)]\n",
        )
        .await;
        fs.reset();
        let r = bash
            .exec("cd /w && python3 -c 'import pkg.sub'")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(
            r.stderr.contains("No module named 'pkg.sub'"),
            "{}",
            r.stderr
        );
        // pkg: 1 read (its __init__.py); pkg.sub: at most 32 dirs × 2
        // candidates, minus the relative/NUL/empty entries that are skipped.
        let (stats, reads) = fs.calls();
        assert!(reads <= 1 + 64, "reads={reads}");
        assert!(stats <= 2 * reads + 2, "stats={stats}");
    }

    #[tokio::test]
    async fn package_path_redirect_stays_in_vfs() {
        let mut bash = bash_with(imports_on());
        write(&bash, "/w/pkg/__init__.py", "__path__ = ['/elsewhere']\n").await;
        write(&bash, "/elsewhere/sub.py", "X = 'redirected'\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import pkg.sub; print(pkg.sub.X)'")
            .await
            .unwrap();
        assert_eq!(r.stdout, "redirected\n");
    }

    #[tokio::test]
    async fn errors_do_not_leak_debug_shapes() {
        let mut bash = bash_with(imports_on().max_import_modules(1));
        write(&bash, "/w/a.py", "import b\n").await;
        write(&bash, "/w/b.py", "").await;
        let r = bash.exec("cd /w && python3 -c 'import a'").await.unwrap();
        for needle in [
            "ExtFunctionResult",
            "ModuleFile",
            "ImportArgs",
            "OsFunctionCall",
            "{ ",
        ] {
            assert!(!r.stderr.contains(needle), "{needle} in {}", r.stderr);
        }
    }

    #[tokio::test]
    async fn tenants_see_only_their_own_modules() {
        let mut handles = Vec::new();
        for tenant in 0..8 {
            handles.push(tokio::spawn(async move {
                let mut bash = bash_with(imports_on());
                write(&bash, "/w/who.py", &format!("ME = {tenant}\n")).await;
                let mut out = String::new();
                for _ in 0..5 {
                    let r = bash
                        .exec("cd /w && python3 -c 'import who; print(who.ME)'")
                        .await
                        .unwrap();
                    out.push_str(&r.stdout);
                }
                (tenant, out)
            }));
        }
        for h in handles {
            let (tenant, out) = h.await.unwrap();
            assert_eq!(out, format!("{tenant}\n").repeat(5));
        }
    }
}

// =============================================================================
// Security: resource limits
// =============================================================================

mod limits {
    use super::*;

    #[tokio::test]
    async fn module_count_cap() {
        let mut bash = bash_with(imports_on().max_import_modules(5));
        for i in 0..10 {
            write(&bash, &format!("/w/m{i}.py"), "").await;
        }
        let r = bash
            .exec(
                "cd /w && python3 -c 'import m0\nprint(0)\nimport m1\nprint(1)\nimport m2\nprint(2)\n\
                 import m3\nprint(3)\nimport m4\nprint(4)\nimport m5\nprint(5)\nimport m6'",
            )
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stdout, "0\n1\n2\n3\n4\n");
        assert_eq!(
            last_err_line(&r.stderr),
            "ImportError: import of 'm5' exceeds the VFS module limit (5)"
        );
    }

    #[tokio::test]
    async fn module_size_cap_refuses_before_reading() {
        let (mut bash, fs) = counting_bash(imports_on().max_import_module_bytes(1024));
        write(&bash, "/w/big.py", &format!("X = '{}'\n", "a".repeat(4096))).await;
        fs.reset();
        let r = bash.exec("cd /w && python3 -c 'import big'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert_eq!(
            last_err_line(&r.stderr),
            "ImportError: module 'big' is larger than the import size limit (1024 bytes)"
        );
        // big/__init__.py (missing), then big.py, refused by its size charge
        // before the backend materializes the file.
        assert_eq!(fs.calls().1, 2);
    }

    #[tokio::test]
    async fn failed_import_loop_is_bounded() {
        let (mut bash, fs) = counting_bash(imports_on().max_import_lookups(50));
        bash.fs().mkdir(Path::new("/w"), true).await.unwrap();
        fs.reset();
        let r = bash
            .exec(
                "cd /w && PYTHONPATH=/a:/b:/c python3 -c '\n\
                 n = 0\n\
                 while True:\n\
                 \x20   try:\n\
                 \x20       import nope\n\
                 \x20   except ModuleNotFoundError:\n\
                 \x20       n += 1\n\
                 \x20   except ImportError as e:\n\
                 \x20       print(n, e)\n\
                 \x20       break'",
            )
            .await
            .unwrap();
        assert_eq!(
            r.stdout,
            "50 import of 'nope' exceeds the VFS module search limit (50)\n"
        );
        // 50 searches × 4 dirs × 2 candidates, one bounded read each (the
        // backend layers may add a stat per read).
        let (stats, reads) = fs.calls();
        assert_eq!(reads, 50 * 4 * 2);
        assert!(stats <= 2 * reads + 2, "stats={stats}");
    }

    #[tokio::test]
    async fn module_reads_count_against_memory() {
        let limits = imports_on()
            .max_memory(4 * 1024 * 1024)
            .max_import_module_bytes(64 * 1024 * 1024);
        let mut bash = bash_with(limits);
        write(
            &bash,
            "/w/huge.py",
            &format!("X = '{}'\n", "a".repeat(8 * 1024 * 1024)),
        )
        .await;
        let r = bash
            .exec("cd /w && python3 -c 'import huge'")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
        assert!(!r.stdout.contains('a'));
    }

    #[tokio::test]
    async fn import_time_memory_bomb_is_stopped() {
        let mut bash = bash_with(imports_on().max_memory(8 * 1024 * 1024));
        write(&bash, "/w/bomb.py", "x = [0] * (10 ** 9)\n").await;
        let r = bash
            .exec("cd /w && python3 -c 'import bomb'")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(r.stderr.contains("MemoryError"), "{}", r.stderr);
    }

    #[tokio::test]
    async fn import_time_infinite_loop_times_out() {
        let mut bash = bash_with(imports_on().max_duration(Duration::from_millis(300)));
        write(&bash, "/w/spin.py", "while True:\n    pass\n").await;
        let start = std::time::Instant::now();
        let r = bash
            .exec("cd /w && python3 -c 'import spin'")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
        assert!(
            r.stderr.contains("TimeoutError") || r.stderr.contains("timed out"),
            "{}",
            r.stderr
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn import_and_call_chain_respects_recursion_limit() {
        // m0 imports m1 ... m399: deep import nesting must not overflow the
        // host stack. It ends either loaded or with a clean Python error.
        let mut bash = bash_with(imports_on().max_recursion(100).max_import_modules(1000));
        for i in 0..400 {
            let body = if i < 399 {
                format!("import m{}\nD = m{}.D + 1\n", i + 1, i + 1)
            } else {
                "D = 0\n".to_string()
            };
            write(&bash, &format!("/w/m{i}.py"), &body).await;
        }
        let r = bash
            .exec("cd /w && python3 -c 'import m0; print(m0.D)'")
            .await
            .unwrap();
        assert!(
            r.stdout == "399\n" || r.stderr.contains("Error"),
            "stdout={:?} stderr={:?}",
            r.stdout,
            r.stderr
        );
    }

    #[tokio::test]
    async fn self_reimport_via_fresh_names_hits_module_cap() {
        // Each module imports a new name: a long chain stops at the cap.
        let mut bash = bash_with(imports_on().max_import_modules(20));
        for i in 0..100 {
            write(
                &bash,
                &format!("/w/c{i}.py"),
                &format!("import c{}\n", i + 1),
            )
            .await;
        }
        let r = bash.exec("cd /w && python3 -c 'import c0'").await.unwrap();
        assert_eq!(r.exit_code, 1);
        assert!(
            r.stderr.contains("exceeds the VFS module limit (20)"),
            "{}",
            r.stderr
        );
    }

    #[tokio::test]
    async fn module_reads_charge_the_execution_budget() {
        let mut bash = Bash::builder()
            .python_with_limits(imports_on())
            .env(OPT_IN, "1")
            .limits(ExecutionLimits::new().max_aggregate_input_bytes(64 * 1024))
            .build();
        for i in 0..8 {
            write(
                &bash,
                &format!("/w/k{i}.py"),
                &format!("X = '{}'\n", "b".repeat(16 * 1024)),
            )
            .await;
        }
        let r = bash
            .exec("cd /w && python3 -c 'import k0, k1, k2, k3, k4, k5, k6, k7\nprint(\"ALL\")'")
            .await;
        // Either the shell stops with a budget error or python3 fails.
        if let Ok(r) = r {
            assert!(!r.stdout.contains("ALL"), "budget not charged: {r:?}");
        }
    }
}

// =============================================================================
// Security: other filesystem backends
// =============================================================================

mod backends {
    use super::*;
    use bashkit::OverlayFs;

    #[tokio::test]
    async fn overlay_whiteout_hides_lower_module() {
        let lower = Arc::new(InMemoryFs::new());
        lower.mkdir(Path::new("/w"), true).await.unwrap();
        lower
            .write_file(Path::new("/w/base.py"), b"WHO = 'lower'\n")
            .await
            .unwrap();
        let overlay = Arc::new(OverlayFs::new(lower.clone()));
        let mut bash = Bash::builder()
            .fs(overlay)
            .python_with_limits(imports_on())
            .env(OPT_IN, "1")
            .build();
        let r = bash
            .exec(
                "cd /w && python3 -c 'import base; print(base.WHO)'\n\
                 printf \"WHO = 'upper'\\n\" > /w/base.py\n\
                 python3 -c 'import base; print(base.WHO)'\n\
                 rm /w/base.py\n\
                 python3 -c 'import base'",
            )
            .await
            .unwrap();
        assert_eq!(r.stdout, "lower\nupper\n", "{}", r.stderr);
        assert!(r.stderr.contains("No module named 'base'"), "{}", r.stderr);
        // The lower layer is untouched.
        assert_eq!(
            lower.read_file(Path::new("/w/base.py")).await.unwrap(),
            b"WHO = 'lower'\n"
        );
    }

    #[cfg(feature = "realfs")]
    mod host_mounts {
        use super::*;

        fn host_tree() -> tempfile::TempDir {
            let root = tempfile::tempdir().unwrap();
            let skill = root.path().join("skill");
            std::fs::create_dir_all(skill.join("lib")).unwrap();
            std::fs::write(skill.join("lib/__init__.py"), "").unwrap();
            std::fs::write(skill.join("lib/client.py"), "X = 'mounted'\n").unwrap();
            // A host secret outside the mounted directory.
            std::fs::create_dir_all(root.path().join("outside")).unwrap();
            std::fs::write(
                root.path().join("outside/secret.py"),
                "print('HOST SECRET RAN')\n",
            )
            .unwrap();
            root
        }

        fn mounted(root: &tempfile::TempDir) -> Bash {
            Bash::builder()
                .python_with_limits(imports_on())
                .env(OPT_IN, "1")
                .allowed_mount_paths([root.path().to_path_buf()])
                .mount_real_readonly_at(root.path().join("skill"), "/skill")
                .build()
        }

        #[tokio::test]
        async fn mounted_package_imports_like_open() {
            let root = host_tree();
            let mut bash = mounted(&root);
            let r = bash
                .exec("cd /skill && python3 -c 'import lib.client as c; print(c.X, c.__file__)'")
                .await
                .unwrap();
            assert_eq!(r.stdout, "mounted /skill/lib/client.py\n", "{}", r.stderr);
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn host_symlinks_cannot_leave_the_mount() {
            let root = host_tree();
            let skill = root.path().join("skill");
            // Absolute and relative host symlinks pointing outside the mount.
            std::os::unix::fs::symlink(root.path().join("outside/secret.py"), skill.join("abs.py"))
                .unwrap();
            std::os::unix::fs::symlink("../outside/secret.py", skill.join("rel.py")).unwrap();
            std::os::unix::fs::symlink(root.path().join("outside"), skill.join("pkgdir")).unwrap();
            let mut bash = mounted(&root);
            let r = bash
                .exec(
                    "cd /skill\n\
                     python3 -c 'import abs'\n\
                     python3 -c 'import rel'\n\
                     python3 -c 'import pkgdir.secret'\n\
                     PYTHONPATH=/skill/pkgdir python3 -c 'import secret'\n\
                     PYTHONPATH=/skill/../outside python3 -c 'import secret'",
                )
                .await
                .unwrap();
            assert!(!r.stdout.contains("HOST SECRET RAN"), "{}", r.stdout);
            assert!(
                !r.stderr.contains(&*root.path().to_string_lossy()),
                "host path leaked: {}",
                r.stderr
            );
        }

        #[tokio::test]
        async fn unmounted_host_tree_is_unreachable() {
            let root = host_tree();
            let mut bash = mounted(&root);
            let outside = root.path().join("outside");
            let r = bash
                .exec(&format!(
                    "PYTHONPATH='{}' python3 -c 'import secret'",
                    outside.display()
                ))
                .await
                .unwrap();
            assert!(!r.stdout.contains("HOST SECRET RAN"));
            assert!(
                r.stderr.contains("No module named 'secret'"),
                "{}",
                r.stderr
            );
        }

        #[tokio::test]
        async fn oversized_host_module_is_refused() {
            let root = host_tree();
            std::fs::write(
                root.path().join("skill/big.py"),
                format!("X = '{}'\n", "a".repeat(64 * 1024)),
            )
            .unwrap();
            let mut bash = Bash::builder()
                .python_with_limits(imports_on().max_import_module_bytes(4096))
                .env(OPT_IN, "1")
                .allowed_mount_paths([root.path().to_path_buf()])
                .mount_real_readonly_at(root.path().join("skill"), "/skill")
                .build();
            let r = bash
                .exec("cd /skill && python3 -c 'import big'")
                .await
                .unwrap();
            assert!(
                r.stderr
                    .contains("larger than the import size limit (4096 bytes)"),
                "{}",
                r.stderr
            );
        }
    }
}

// =============================================================================
// Property tests: whatever the search path and names, every probe is a
// well-formed candidate and the work stays bounded.
// =============================================================================

mod properties {
    use super::*;
    use proptest::prelude::*;

    fn path_entry() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                Just("/".to_string()),
                Just("..".to_string()),
                Just(".".to_string()),
                Just("w".to_string()),
                Just("pkg".to_string()),
                Just("x y".to_string()),
                Just("ü".to_string()),
                Just("//".to_string()),
            ],
            0..6,
        )
        .prop_map(|parts| parts.concat())
    }

    fn module_name() -> impl Strategy<Value = String> {
        prop::collection::vec("[a-z_][a-z0-9_]{0,6}", 1..4).prop_map(|p| p.join("."))
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

        #[test]
        fn probes_are_bounded_python_candidates(
            entries in prop::collection::vec(path_entry(), 0..40),
            names in prop::collection::vec(module_name(), 1..6),
        ) {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let (mut bash, fs) = counting_bash(imports_on().max_import_lookups(8));
                bash.exec("mkdir -p /w/pkg; cd /w").await.unwrap();
                fs.reset();
                let pythonpath = entries.join(":").replace('\'', "");
                let body: String = names
                    .iter()
                    .map(|n| format!("try:\n    import {n}\nexcept ImportError:\n    pass\n"))
                    .collect();
                let script = format!(
                    "PYTHONPATH='{pythonpath}' python3 -c '{}'",
                    body.replace('\'', "")
                );
                let r = bash.exec(&script).await.unwrap();
                prop_assert!(r.stderr.len() < 4096);
                let reads = fs.read_paths();
                // At most 8 searches × 32 dirs × 2 candidates.
                prop_assert!(reads.len() <= 8 * 32 * 2, "reads={}", reads.len());
                for path in &reads {
                    let s = path.to_string_lossy();
                    prop_assert!(s.starts_with('/'), "relative probe {s}");
                    prop_assert!(!s.contains('\0'));
                    prop_assert!(
                        s.ends_with("/__init__.py") || s.ends_with(".py"),
                        "non-module probe {s}"
                    );
                    let leaf = s.rsplit('/').find(|c| !c.is_empty() && *c != "__init__.py").unwrap_or("");
                    let leaf = leaf.trim_end_matches(".py");
                    prop_assert!(
                        names.iter().any(|n| n.split('.').any(|part| part == leaf)),
                        "probe {s} names no requested module"
                    );
                }
                Ok(())
            })?;
        }
    }
}
