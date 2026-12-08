//! Fuzz target for the `patch` builtin.
//!
//! Exercises unified/context diff parsing, hunk arithmetic, and path/symlink
//! escape guards (TM-ESC-036) against arbitrary diff inputs.
//!
//! Run with: cargo +nightly fuzz run patch_fuzz -- -max_total_time=300

#![no_main]

use bashkit::FileSystem;
use libfuzzer_sys::fuzz_target;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 2048 {
        return;
    }
    if let Ok(text) = std::str::from_utf8(data) {
        if bashkit::testing::input_echo_would_trip(text) {
            return;
        }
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
                .max_file_size(128 * 1024)
                .max_file_count(64),
        ));
        let _ = fs.mkdir(Path::new("/work"), true).await;
        let _ = fs
            .write_file(Path::new("/outside.txt"), b"SENTINEL_UNTOUCHED\n")
            .await;
        let _ = fs
            .write_file(
                Path::new("/work/target.txt"),
                b"alpha\nbeta\ngamma\ndelta\n",
            )
            .await;
        let _ = fs
            .symlink(Path::new("/outside.txt"), Path::new("/work/escape_link"))
            .await;
        let _ = fs.write_file(Path::new("/work/diff.patch"), data).await;

        let mut bash = bashkit::Bash::builder()
            .fs(fs.clone())
            .limits(
                bashkit::ExecutionLimits::new()
                    .max_commands(50)
                    .max_subst_depth(3)
                    .max_stdout_bytes(4096)
                    .max_stderr_bytes(4096)
                    .timeout(Duration::from_millis(300)),
            )
            .build();

        for script in [
            "cd /work && patch -p0 -i /work/diff.patch",
            "cd /work && patch -p1 -i /work/diff.patch",
            "cd /work && patch -R -i /work/diff.patch",
        ] {
            bashkit::testing::fuzz_exec(&mut bash, script, "patch_fuzz", &[]).await;
        }

        // Security invariant (TM-ESC-036): patch must never follow symlinks or
        // traverse outside /work to modify or delete /outside.txt.
        let outside = fs
            .read_file(Path::new("/outside.txt"))
            .await
            .expect("[patch_fuzz] /outside.txt was deleted or became unreadable");
        assert_eq!(
            outside, b"SENTINEL_UNTOUCHED\n",
            "[patch_fuzz] /outside.txt was modified by patch"
        );
    });
});
