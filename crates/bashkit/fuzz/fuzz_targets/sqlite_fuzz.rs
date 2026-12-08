//! Fuzz target for the embedded `sqlite3` builtin (Turso).
//!
//! Feeds arbitrary SQL statements, dot-commands (`.read`, `.mode`, etc.), and
//! pragma queries to find:
//! - Panics or aborts in the Turso SQL parser, planner, or VM
//! - Wall-clock / statement / row / output / database size budget bypasses
//! - Pragma denylist bypasses (including `pragma_*` table-valued functions)
//! - Internal Debug shapes or host canary leaks into output
//!
//! Run with: cargo +nightly fuzz run sqlite_fuzz --features sqlite -- -max_total_time=300

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wall-clock budget per exec. SQLite gets 300 ms; slack covers setup on a
/// loaded fuzz runner.
const EXEC_BUDGET: Duration = Duration::from_secs(5);

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.is_empty() || input.len() > 512 || bashkit::testing::input_echo_would_trip(input) {
        return;
    }

    // `sqlite` bridges sync Turso IO to the async VFS via `block_in_place`,
    // which requires a multi-thread Tokio runtime.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        bashkit::testing::fuzz_init();
        let mut bash = bashkit::Bash::builder()
            .sqlite_with_limits(
                bashkit::SqliteLimits::default()
                    .max_duration(Duration::from_millis(300))
                    .max_statements(100)
                    .max_rows_per_query(500)
                    .max_script_bytes(4096)
                    .max_output_bytes(4096)
                    .max_db_bytes(512 * 1024),
            )
            .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
            .limits(
                bashkit::ExecutionLimits::new()
                    .max_commands(50)
                    .max_stdout_bytes(4096)
                    .max_stderr_bytes(4096)
                    .timeout(Duration::from_secs(2)),
            )
            .build();

        // Once per process: verify sqlite3 really runs so the target cannot
        // silently fuzz only a missing/disabled builtin.
        static CANARY: std::sync::Once = std::sync::Once::new();
        if !CANARY.is_completed() {
            let r = bash.exec("sqlite3 :memory: 'SELECT 6*7;'").await.unwrap();
            assert_eq!(
                r.stdout.to_string().trim(),
                "42",
                "[sqlite_fuzz] sqlite3 canary failed: exit={} stdout={:?} stderr={:?}",
                r.exit_code,
                r.stdout,
                r.stderr
            );
            CANARY.call_once(|| {});
        }

        let _ = bash
            .fs()
            .write_file(Path::new("/fuzz.sql"), input.as_bytes())
            .await;

        let quoted = input.replace('\'', "'\\''");
        let scripts = [
            "sqlite3 :memory: < /fuzz.sql".to_string(),
            "sqlite3 /tmp/fuzz.db '.read /fuzz.sql'".to_string(),
            format!("sqlite3 :memory: '{quoted}'"),
        ];

        for script in &scripts {
            let start = Instant::now();
            bashkit::testing::fuzz_exec(&mut bash, script, "sqlite_fuzz", &[]).await;
            let elapsed = start.elapsed();
            assert!(
                elapsed < EXEC_BUDGET,
                "[sqlite_fuzz] exec took {elapsed:?} (budget {EXEC_BUDGET:?}): {script}"
            );
        }
    });
});
