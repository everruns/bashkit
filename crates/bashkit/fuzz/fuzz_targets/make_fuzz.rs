//! Fuzz target for the `make` builtin.
//!
//! Exercises Makefile parsing, recursive variable expansion, target dependency
//! graphs, and recipe execution against bounded execution limits.
//!
//! Run with: cargo +nightly fuzz run make_fuzz -- -max_total_time=300

#![no_main]

use bashkit::FileSystem;
use libfuzzer_sys::fuzz_target;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const EXEC_BUDGET: Duration = Duration::from_secs(5);

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.is_empty() || input.len() > 1024 || bashkit::testing::input_echo_would_trip(input) {
        return;
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        bashkit::testing::fuzz_init();
        let fs = Arc::new(bashkit::InMemoryFs::with_limits(
            bashkit::FsLimits::new()
                .max_total_bytes(512 * 1024)
                .max_file_size(64 * 1024)
                .max_file_count(64),
        ));
        let _ = fs.mkdir(Path::new("/work"), true).await;
        let _ = fs
            .write_file(Path::new("/work/Makefile"), input.as_bytes())
            .await;

        let mut bash = bashkit::Bash::builder()
            .fs(fs)
            .limits(
                bashkit::ExecutionLimits::new()
                    .max_commands(50)
                    .max_loop_iterations(100)
                    .max_function_depth(16)
                    .max_subst_depth(4)
                    .max_stdout_bytes(4096)
                    .max_stderr_bytes(4096)
                    .timeout(Duration::from_millis(300)),
            )
            .build();

        for script in [
            "cd /work && make -n -f /work/Makefile",
            "cd /work && make -f /work/Makefile",
        ] {
            let start = Instant::now();
            bashkit::testing::fuzz_exec(&mut bash, script, "make_fuzz", &[]).await;
            let elapsed = start.elapsed();
            assert!(
                elapsed < EXEC_BUDGET,
                "[make_fuzz] exec took {elapsed:?} (budget {EXEC_BUDGET:?})"
            );
        }
    });
});
