//! #3159: an endless device (`/dev/zero`, `/dev/urandom`) is never cut
//! short in silence. A reader that says how much it wants gets exactly that;
//! past `DEVICE_READ_MAX` (the `dd` ceiling, 64 MiB) the command fails with a
//! message instead of returning less with status 0.
//!
//! Byte-count cases against bash live in
//! `spec_cases/bash/endless-devices.test.sh`; these cover the ceiling and the
//! nondeterministic random bytes, which a recorded expectation cannot.

use bashkit::{Bash, ExecutionLimits};
use std::time::Duration;

const PAST_CEILING: usize = 64 * 1024 * 1024 + 1;

/// These cases assert the device ceiling, not the clock. Pushing 64 MiB
/// through a pipeline takes seconds natively and blew the 30 s default under
/// nightly ASan (~15x), so the deadline is out of the way.
const SLOW_BUILD_TIMEOUT: Duration = Duration::from_secs(600);

async fn run(script: &str) -> bashkit::ExecResult {
    Bash::builder()
        .limits(ExecutionLimits::new().timeout(SLOW_BUILD_TIMEOUT))
        .build()
        .exec(script)
        .await
        .expect("script runs")
}

#[tokio::test]
async fn sized_reads_past_the_ceiling_fail_loudly() {
    for script in [
        format!("head -c {PAST_CEILING} /dev/zero | wc -c; echo \"rc=${{PIPESTATUS[0]}}\""),
        format!("head -c {PAST_CEILING} < /dev/zero | wc -c; echo \"rc=${{PIPESTATUS[0]}}\""),
        format!("od -An -N {PAST_CEILING} /dev/zero | wc -c; echo \"rc=${{PIPESTATUS[0]}}\""),
    ] {
        let result = run(&script).await;
        assert_eq!(result.stdout.to_string(), "0\nrc=1\n", "{script}");
        assert!(
            result
                .stderr
                .to_string()
                .contains("read limit of 67108864 bytes"),
            "{script}: {:?}",
            result.stderr.to_string()
        );
    }
}

#[tokio::test]
async fn a_streaming_reader_that_never_stops_is_told_at_the_ceiling() {
    // bash would loop forever; bashkit stops at the ceiling and says so. A
    // pipeline stage streams, so the 64 MiB pass through without being held.
    let result = run("tr -d '\\0' < /dev/zero | cat; echo \"rc=${PIPESTATUS[0]}\"").await;
    assert_eq!(result.stdout.to_string(), "rc=1\n");
    assert!(result.stderr.to_string().contains("/dev/zero: read limit"));
}

#[tokio::test]
async fn random_bytes_are_exact_and_not_repeated() {
    let result = run(
        "a=$(head -c 30000 /dev/urandom | od -An -tx1 | tr -d ' \\n'); \
         b=$(head -c 30000 /dev/urandom | od -An -tx1 | tr -d ' \\n'); \
         echo ${#a}; [ \"$a\" != \"$b\" ] && echo differ",
    )
    .await;
    assert_eq!(result.stdout.to_string(), "60000\ndiffer\n");
}

#[tokio::test]
async fn a_live_device_feed_stops_when_its_reader_does() {
    // `head` closes the pipe after 5 bytes; the device feed must stop too,
    // not run on to the ceiling.
    let result = run("tr '\\0' x < /dev/zero | head -c 5; echo; echo done").await;
    assert_eq!(result.stdout.to_string(), "xxxxx\ndone\n");
    assert_eq!(result.stderr.to_string(), "");
}
