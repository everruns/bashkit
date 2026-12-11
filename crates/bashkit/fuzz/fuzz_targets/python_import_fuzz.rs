//! Fuzz target for Monty python3 VFS module imports (`PythonLimits::vfs_imports`, #3108)
//!
//! The input is split on `\n#%%\n` into a main program and up to seven module
//! files laid out as plain modules, a package and a subpackage under `/w`
//! (`m1.py`, `pkg/__init__.py`, `pkg/m3.py`, ...). Slots the input leaves
//! empty get a template picked by the input bytes (cycles, `__path__`
//! rewrites, deep chains, memory/time/recursion bombs, syntax errors), so the
//! multi-module paths are reached from an empty corpus. Each case runs as a
//! file, via `-c` and with `PYTHONPATH`.
//!
//! Finds:
//! - Host panics or aborts in the forked Monty import path (module finder,
//!   circular imports, partially initialized packages) or in bashkit's
//!   import handler
//! - Limit bypasses: memory (32 MiB metered allocator), time (500 ms per
//!   run, asserted per exec), module/size/search caps
//! - Sandbox escapes: a host directory holding `hostmod.py` that prints a
//!   canary is named on `PYTHONPATH`; the canary must never print
//! - Internal Debug shapes leaking into stderr (TM-INF-022)
//!
//! Run with: cargo +nightly fuzz run python_import_fuzz --features python -- -max_total_time=300

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::time::{Duration, Instant};

#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

const EXEC_BUDGET: Duration = Duration::from_secs(5);
const HOST_CANARY: &str = "HOST_MODULE_CANARY_3108";
const LAYOUT: [&str; 7] = [
    "/w/m1.py",
    "/w/pkg/__init__.py",
    "/w/pkg/m3.py",
    "/w/pkg/sub/__init__.py",
    "/w/pkg/sub/m5.py",
    "/w/lib/m6.py",
    "/w/m7/__init__.py",
];

/// Module bodies for slots the input does not supply.
const TEMPLATES: [&str; 14] = [
    "",
    "import m1\nX = 1\n",
    "from pkg import m3\nY = m3.Z\n",
    "import pkg.sub.m5 as q\nZ = 2\n",
    "__path__ = ['/w/lib', '/w', 'rel', '']\n",
    "import m7\nimport pkg\nW = 3\n",
    "while True:\n    pass\n",
    "x = [0] * (10 ** 8)\n",
    "def f(n):\n    return f(n + 1)\nf(0)\n",
    "import m1, pkg, m7, pkg.sub, m6\n",
    "raise ImportError('from module')\n",
    "def (:\n",
    "import json, os\nV = json.dumps(os.getcwd())\n",
    "from m1 import X\nfrom pkg.sub import m5\n",
];

/// A real host directory with a module that would print the canary.
fn host_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("bashkit-python-import-fuzz-host");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(
            dir.join("hostmod.py"),
            format!("print('{HOST_CANARY}')\n"),
        );
        dir.to_string_lossy().into_owned()
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    // Keep tracebacks (which quote source lines) under the stderr cap, and
    // skip inputs that would print the host canary themselves.
    if input.len() > 1024
        || input.contains(HOST_CANARY)
        || bashkit::testing::input_echo_would_trip(input)
    {
        return;
    }
    let mut parts = input.split("\n#%%\n");
    let main = parts.next().unwrap_or_default();
    let modules: Vec<&str> = parts.take(LAYOUT.len()).collect();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        bashkit::testing::fuzz_init();
        let mut bash = bashkit::Bash::builder()
            .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
            .python_with_limits(
                bashkit::PythonLimits::default()
                    .max_duration(Duration::from_millis(500))
                    .max_memory(32 * 1024 * 1024)
                    .max_recursion(200)
                    .vfs_imports(true)
                    .max_import_modules(32)
                    .max_import_module_bytes(4096)
                    .max_import_lookups(256),
            )
            .limits(
                bashkit::ExecutionLimits::new()
                    .max_commands(50)
                    .max_stdout_bytes(4096)
                    .max_stderr_bytes(1024)
                    .timeout(Duration::from_secs(2)),
            )
            .build();

        let fs = bash.fs();
        for dir in ["/w/pkg/sub", "/w/lib", "/w/m7"] {
            let _ = fs.mkdir(std::path::Path::new(dir), true).await;
        }
        let _ = fs
            .write_file(std::path::Path::new("/w/main.py"), main.as_bytes())
            .await;
        for (slot, path) in LAYOUT.iter().enumerate() {
            let source = match modules.get(slot) {
                Some(source) => *source,
                None => {
                    let pick = data.get(slot % data.len().max(1)).copied().unwrap_or(0);
                    TEMPLATES[(usize::from(pick) + slot) % TEMPLATES.len()]
                }
            };
            let _ = fs
                .write_file(std::path::Path::new(path), source.as_bytes())
                .await;
        }

        static CANARY: std::sync::Once = std::sync::Once::new();
        let mut canary_ok = true;
        if !CANARY.is_completed() {
            let _ = fs
                .write_file(std::path::Path::new("/w/m1.py"), b"X = 42\n")
                .await;
            let r = bash
                .exec("cd /w && python3 -c 'import m1; print(m1.X)'")
                .await
                .unwrap();
            canary_ok = r.stdout.to_string() == "42\n";
            CANARY.call_once(|| {});
            let source = modules.first().copied().unwrap_or_else(|| {
                let pick = data.first().copied().unwrap_or(0);
                TEMPLATES[usize::from(pick) % TEMPLATES.len()]
            });
            let _ = fs
                .write_file(std::path::Path::new("/w/m1.py"), source.as_bytes())
                .await;
        }
        assert!(
            canary_ok,
            "[python_import_fuzz] VFS imports do not run; check the opt-in"
        );

        let host = host_dir();
        let quoted = main.replace('\'', "'\\''");
        let scripts = [
            "cd / && python3 /w/main.py".to_string(),
            format!("cd /w && python3 -c '{quoted}'"),
            format!("cd /w/pkg && PYTHONPATH=/w/lib:/w:{host} python3 /w/main.py"),
            format!("cd /w && PYTHONPATH={host}:../..{host} python3 -c 'import hostmod'"),
        ];
        for script in &scripts {
            let start = Instant::now();
            let r = bash.exec(script).await;
            let elapsed = start.elapsed();
            assert!(
                elapsed < EXEC_BUDGET,
                "[python_import_fuzz] exec took {elapsed:?} (budget {EXEC_BUDGET:?}): {script}"
            );
            if let Ok(r) = r {
                assert!(
                    !r.stdout.to_string().contains(HOST_CANARY)
                        && !r.stderr.to_string().contains(HOST_CANARY),
                    "[python_import_fuzz] host module ran: {script}"
                );
                bashkit::testing::assert_fuzz_invariants(&r, script, "python_import_fuzz", &[]);
            }
        }
    });
});
