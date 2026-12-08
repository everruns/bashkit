//! Fuzz target for the in-process `Terminal` (VT100/ANSI screen model) and `vi`.
//!
//! Exercises:
//! - `TerminalSize` clamping (TM-DOS-154: capped at 512x512)
//! - Raw ANSI/VT100 escape sequence parsing and resize state transitions
//! - `vi` ex/command-line editing against arbitrary inputs
//!
//! Run with: cargo +nightly fuzz run terminal_fuzz --features terminal -- -max_total_time=300

#![no_main]

use bashkit::FileSystem;
use bashkit::terminal::{Terminal, TerminalSize};
use libfuzzer_sys::fuzz_target;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 || data.len() > 2048 {
        return;
    }

    let rows = u16::from_le_bytes([data[0], data[1]]);
    let cols = u16::from_le_bytes([data[2], data[3]]);
    let payload = &data[4..];

    // Security invariant (TM-DOS-154): TerminalSize::new must clamp dimensions.
    let clamped = TerminalSize::new(rows, cols);
    assert!(
        clamped.rows <= 512 && clamped.cols <= 512,
        "[terminal_fuzz] TerminalSize::new failed to clamp ({rows}, {cols}) -> {clamped:?}"
    );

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
        let _ = fs.write_file(Path::new("/tmp/ansi.bin"), payload).await;

        let builder = bashkit::Bash::builder().fs(fs.clone()).limits(
            bashkit::ExecutionLimits::new()
                .max_commands(30)
                .max_stdout_bytes(4096)
                .max_stderr_bytes(4096)
                .timeout(Duration::from_millis(300)),
        );

        let raw_size = TerminalSize { rows, cols };
        let mut term = Terminal::with_size(builder, raw_size);
        term.send("cat /tmp/ansi.bin\n");
        let _ = tokio::time::timeout(Duration::from_secs(2), term.run_until_idle()).await;
        term.resize(TerminalSize {
            rows: cols,
            cols: rows,
        });
        let _ = term.screen_text();

        // Also exercise `vi` ex-mode parsing on valid UTF-8 inputs.
        if let Ok(text) = std::str::from_utf8(payload) {
            if text.len() <= 512 && !bashkit::testing::input_echo_would_trip(text) {
                let mut bash = bashkit::Bash::builder()
                    .fs(fs)
                    .limits(
                        bashkit::ExecutionLimits::new()
                            .max_commands(30)
                            .max_stdout_bytes(4096)
                            .max_stderr_bytes(4096)
                            .timeout(Duration::from_millis(300)),
                    )
                    .build();
                let quoted = text.replace('\'', "'\\''");
                let script = format!(
                    "printf 'a\\nb\\n' > /tmp/vi.txt; vi -c '{quoted}' -c 'q!' /tmp/vi.txt"
                );
                bashkit::testing::fuzz_exec(&mut bash, &script, "terminal_fuzz", &[]).await;
            }
        }
    });
});
