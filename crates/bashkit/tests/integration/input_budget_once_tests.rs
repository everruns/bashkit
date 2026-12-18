//! One input is charged once against the live-intermediate budget,
//! whatever route it takes to the command (#3164).
//!
//! Before: a pipe took ~31 MB of the 32 MB default, `cmd < <(producer)`
//! about 7 MB. The input was held as bytes plus a duplicate text view, the
//! process substitution's capture was copied instead of drained, the
//! command leased its stdin again on entry, and geometric buffer growth was
//! refused near the ceiling although the bytes fit.

use bashkit::{Bash, ExecutionLimits};

const BUDGET: u64 = 1_000_000;

fn shell() -> Bash {
    Bash::builder()
        .limits(ExecutionLimits::new().max_live_intermediate_bytes(BUDGET))
        .build()
}

/// Run `route` on a file of `size` bytes named `one`; return stdout.
async fn feed(route: &str, size: usize) -> String {
    let mut bash = shell();
    let script = format!(
        "dd if=/dev/zero bs=1000 count={} 2>/dev/null | tr '\\0' x > one\n{route}",
        size / 1000
    );
    let r = bash.exec(&script).await.unwrap_or_else(|e| {
        panic!("{route} with {size} bytes: {e}");
    });
    assert_eq!(r.exit_code, 0, "{route}: {}", r.stderr);
    r.stdout.to_string()
}

#[tokio::test]
async fn every_stdin_route_takes_what_a_pipe_takes() {
    // 90% of the budget: one copy fits, two do not.
    let size = 900_000;
    for route in [
        "cat one | wc -c",
        "wc -c < <(cat one)",
        "{ wc -c; } < <(cat one)",
        "wc -c <(cat one)",
        "wc -c < one",
    ] {
        let out = feed(route, size).await;
        assert_eq!(out.split_whitespace().next(), Some("900000"), "{route}");
    }
}

#[tokio::test]
async fn here_string_from_substitution_takes_half_the_budget() {
    // `<<< "$(p)"` holds the substitution's output and the word it becomes
    // at once (as bash does); the here-string itself adds no third copy.
    let out = feed(r#"wc -c <<< "$(cat one)""#, 450_000).await;
    assert_eq!(out.trim(), "450001");
}

#[tokio::test]
async fn invalid_utf8_input_still_counts_its_decoded_view() {
    // Bytes that are not UTF-8 keep a lossy text copy beside them, so the
    // budget still bounds the real footprint (TM-DOS-103).
    let mut bash = shell();
    let r = bash
        .exec(
            "dd if=/dev/zero bs=1000 count=600 2>/dev/null | tr '\\0' '\\377' > bad\n\
             wc -c < bad",
        )
        .await;
    assert!(
        r.is_err() || r.as_ref().unwrap().exit_code != 0,
        "600 KB of invalid UTF-8 decodes to 1.8 MB of text and must not fit 1 MB"
    );
}

#[tokio::test]
async fn reading_a_process_substitution_drains_it() {
    // A pipe is read once: a second redirect from the same fd sees EOF.
    let mut bash = Bash::new();
    let r = bash
        .exec("f() { cat < \"$1\"; echo \"[$(cat < \"$1\")]\"; }; f <(echo hi)")
        .await
        .unwrap();
    assert_eq!(r.stdout, "hi\n[]\n");
}
