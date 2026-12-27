//! Work grows with the input, not with its square. `head -n` on
//! a pipe recounted all input for each chunk, and 80,000 lines took 6 s.
//!
//! Decisions:
//! - Every filter and builder runs at one size and at four times that size and
//!   the times are compared. Linear work takes about 4 times as long, quadratic
//!   work 16; the line is at 10, so a busy runner does not fail the test.
//! - A run under `FLOOR` says nothing about growth and passes. The sizes are
//!   chosen so that a quadratic command is well above it in a debug build.
//! - A case that looks quadratic is measured again, and only the best time of
//!   each size counts: noise only ever makes a run slower.

use bashkit::Bash;
use std::time::{Duration, Instant};

const FLOOR: Duration = Duration::from_millis(400);
const RATIO: f64 = 10.0;
const ATTEMPTS: usize = 3;

/// `f` holds N lines of `NUMBER word NUMBER`, `one` the same as a single line.
const CASES: &[&str] = &[
    "cat f | head -n 1000000",
    "cat f | { head -n 1000000; } | cat",
    "cat f | { while read -r l; do :; done; }",
    "cat f | sed -n '1000000q;p'",
    "cat f | tail -n 1000000",
    "cat f | tee g",
    "awk '{ s = s $0 } END { print length(s) }' f",
    "awk '{ s = s \"\\n\" $0 } END { print length(s) }' f",
    "awk '{ a[NR] = $0 } END { for (i = NR; i; i--) print a[i] }' f",
    "sed ':a;N;$!ba;s/\\n/,/g' one",
    "sed 's/word/x/g' one",
    "sort f",
    "sort -n f | uniq -c",
    "tr a-z A-Z < one",
    "expand f",
    "unexpand -a f",
    "fold -w 10 one",
    "cut -d' ' -f2 one",
    "paste -s f",
    "tac f",
    "rev one",
    "nl f",
    "grep -o word one",
    "rg --json word f",
    "rg -n word f",
    "xargs -n 50 true < f",
    "base64 f | base64 -d",
    "gzip -c f | gzip -dc",
    "column -t f",
    "mapfile -t a < f; echo ${#a[@]}",
    "s=$(cat f); echo ${#s}",
    "s=$(cat f); t=${s//word/x}; echo ${#t}",
    "for w in $(cat f); do :; done",
];

async fn elapsed(case: &str, lines: usize) -> Duration {
    let mut shell = Bash::builder()
        .limits(
            bashkit::ExecutionLimits::new()
                .max_stdout_bytes(50_000_000)
                .max_live_intermediate_bytes(500_000_000)
                .max_commands(10_000_000)
                .max_loop_iterations(10_000_000)
                .max_total_loop_iterations(10_000_000),
        )
        .build();
    shell
        .exec(&format!(
            "awk 'BEGIN {{ for (i = 0; i < {lines}; i++) print i, \"word\", i }}' > f; tr '\\n' ' ' < f > one"
        ))
        .await
        .unwrap();
    let start = Instant::now();
    let result = shell.exec(case).await;
    let took = start.elapsed();
    let result = result.unwrap_or_else(|e| panic!("{case} with {lines} lines: {e}"));
    assert_eq!(result.exit_code, 0, "{case}: {}", result.stderr);
    took
}

#[tokio::test]
async fn cost_grows_with_the_input_not_its_square() {
    let mut slow = Vec::new();
    for case in CASES {
        let (mut small, mut large) = (Duration::MAX, Duration::MAX);
        let mut fine = false;
        for _ in 0..ATTEMPTS {
            small = small.min(elapsed(case, 5_000).await);
            large = large.min(elapsed(case, 20_000).await);
            if large < FLOOR || large.as_secs_f64() < RATIO * small.as_secs_f64() {
                fine = true;
                break;
            }
        }
        if !fine {
            slow.push(format!(
                "{case}: {small:?} for 5,000 lines, {large:?} for 20,000"
            ));
        }
    }
    assert!(slow.is_empty(), "quadratic:\n{}", slow.join("\n"));
}
