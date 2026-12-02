//! Fuzz target for `git` as upstream git compiled to WASI (`git-wasi`)
//!
//! Feeds arbitrary command lines to git in a small repository, to find:
//! - Host panics or aborts from guest traps, WASI calls, process imports or
//!   exit handling
//! - Sandbox escapes: host files, host environment (FUZZ_HOST_CANARY)
//! - Programs other than git being started (hooks, pager, editor, aliases)
//! - Internal Debug shapes leaking into stderr (TM-INF-022)
//!
//! Run with: cargo +nightly fuzz run git_fuzz --features git-wasi -- -max_total_time=300

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.len() > 256 || bashkit::testing::input_echo_would_trip(input) {
        return;
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        bashkit::testing::fuzz_init();
        let mut bash = bashkit::Bash::builder()
            .git(bashkit::GitConfig::new())
            .limits(
                bashkit::ExecutionLimits::new()
                    .max_commands(50)
                    .max_stdout_bytes(4096)
                    .max_stderr_bytes(1024)
                    .timeout(std::time::Duration::from_secs(5)),
            )
            .build();
        let _ = bash
            .exec("git init -q /r && cd /r && echo a > a && git add a && git commit -qm a")
            .await;

        // Input as git's arguments, one per whitespace-separated word.
        let quote = |w: &str| format!("'{}'", w.replace('\'', "'\\''"));
        let args: Vec<String> = input.split_whitespace().map(quote).collect();
        let script = format!("cd /r && git {}", args.join(" "));
        bashkit::testing::fuzz_exec(&mut bash, &script, "git_fuzz", &[]).await;

        // Input as one argument and as stdin.
        let quoted = input.replace('\'', "'\\''");
        let script = format!("cd /r && printf '%s' '{quoted}' | git hash-object --stdin '{quoted}'");
        bashkit::testing::fuzz_exec(&mut bash, &script, "git_fuzz", &[]).await;
    });
});
