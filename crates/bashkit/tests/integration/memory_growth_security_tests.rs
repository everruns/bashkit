//! TM-DOS-110: in-builtin memory growth must hit a limit, not the allocator (#2444).
//!
//! A script that keeps growing a value inside awk used to allocate until the
//! host aborted with `memory allocation ... failed`. Every growth path must
//! stop at a cap first: a fatal awk error (exit 2), and the shell carries on.
//!
//! DECISION: every assertion here names a *memory* or *output* outcome, so it
//! must not race the execution deadline. Inheriting the 30 s default made the
//! expected diagnostic a function of machine speed: under the nightly
//! AddressSanitizer job (`-Z sanitizer=address`, ~15x slower) the deadline
//! fired first and `jq` reported `execution timed out` where a size cap was
//! expected. Cap tests therefore pin [`SLOW_BUILD_TIMEOUT`] instead. It is
//! generous enough for instrumented builds (ASAN, Miri) and still far below a
//! genuinely unbounded or quadratic regression, which overruns it by orders of
//! magnitude. `non_emitting_loop_stops_at_the_timeout` is the one test that
//! asserts a timeout, and sets its own short deadline.

use bashkit::{Bash, ExecutionLimits, MemoryLimits};

/// A rejected scalar assignment must fail the request, never silently keep the
/// old value and report success to the caller.
#[tokio::test]
async fn scalar_assignment_budget_failure_is_reported_and_session_recovers() {
    let mut bash = Bash::builder()
        .memory_limits(MemoryLimits::new().max_total_variable_bytes(1024))
        .build();
    let error = bash
        .exec("s=x; for i in {1..11}; do s=\"$s$s\"; done; echo done")
        .await
        .expect_err("over-budget scalar assignment must fail execution");
    assert!(
        error.to_string().contains("variable byte limit"),
        "unexpected diagnostic: {error}"
    );
    let recovered = bash.exec("echo recovered").await.unwrap();
    assert_eq!(recovered.exit_code, 0);
    assert_eq!(recovered.stdout, "recovered\n");
}

#[tokio::test]
async fn local_and_exported_scalar_budget_failures_are_reported() {
    for script in [
        "f(){ local s=x; for i in {1..11}; do s=\"$s$s\"; done; }; f",
        "set -a; s=x; for i in {1..11}; do s=\"$s$s\"; done",
    ] {
        let mut bash = Bash::builder()
            .memory_limits(MemoryLimits::new().max_total_variable_bytes(1024))
            .build();
        let error = bash.exec(script).await.expect_err(script);
        assert!(
            error.to_string().contains("byte limit"),
            "{script}: {error}"
        );
    }
}

/// Wall-clock budget for tests whose expected outcome is a memory or output
/// cap. Instrumented builds are slow; the deadline must not preempt the cap.
const SLOW_BUILD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Default limits with the execution deadline pushed out of the way, so a cap
/// is the only thing that can stop these scripts.
fn capped_limits() -> ExecutionLimits {
    ExecutionLimits::new().timeout(SLOW_BUILD_TIMEOUT)
}

async fn run(script: &str) -> bashkit::ExecResult {
    run_with(capped_limits(), script).await
}

async fn run_with(limits: ExecutionLimits, script: &str) -> bashkit::ExecResult {
    Bash::builder()
        .limits(limits)
        .build()
        .exec(script)
        .await
        .unwrap()
}

/// The execution deadline, reported by `exec` instead of by the command.
#[cfg(feature = "jq")]
pub(crate) fn assert_outer_timeout(error: &bashkit::Error, what: &str) {
    assert!(
        matches!(
            error,
            bashkit::Error::ResourceLimit(bashkit::LimitExceeded::Timeout(_))
        ),
        "{what}: {error:?}"
    );
}

const STRING_CAP: &str = "awk: fatal: string size limit (16777216 bytes) exceeded\n";

fn assert_fatal(r: &bashkit::ExecResult, stderr: &str, what: &str) {
    assert_eq!(r.stderr, stderr, "{what}: diagnostic");
    assert!(r.stdout.ends_with("after\n"), "{what}: shell continues");
    assert!(
        r.stdout.contains("rc=2"),
        "{what}: awk exits 2: {}",
        r.stdout
    );
}

mod awk_strings {
    use super::*;

    /// The report in #2444: doubling a string forever.
    #[tokio::test]
    async fn doubling_concat_stops_at_string_cap() {
        let r = run("awk 'BEGIN { s = \"x\"; while (1) s = s s }'; echo rc=$?; echo after").await;
        assert_fatal(&r, STRING_CAP, "s = s s");
    }

    #[tokio::test]
    async fn multi_part_concat_is_checked_before_allocating() {
        let r = run(
            "awk 'BEGIN { s = \"x\"; for (i = 0; i < 22; i++) s = s s; t = s s s s s }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, STRING_CAP, "5-way concat of 4 MiB");
    }

    #[tokio::test]
    async fn gsub_amplification_stops_at_string_cap() {
        // 10k matches, each replaced by a 10k string: 100 MB.
        let r = run(
            "awk 'BEGIN { s = sprintf(\"%10000s\", \"\"); gsub(/ /, s, s) }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, STRING_CAP, "gsub");
    }

    #[tokio::test]
    async fn gensub_amplification_stops_at_string_cap() {
        let r = run(
            "awk 'BEGIN { s = sprintf(\"%10000s\", \"\"); t = gensub(/ /, s, \"g\", s) }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, STRING_CAP, "gensub");
    }

    #[tokio::test]
    async fn sprintf_amplification_stops_at_string_cap() {
        // Five 4 MiB conversions render 20 MiB.
        let r = run(
            "awk 'BEGIN { s = \"x\"; for (i = 0; i < 22; i++) s = s s; x = sprintf(\"%s%s%s%s%s\", s, s, s, s, s) }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, STRING_CAP, "sprintf");
    }

    #[tokio::test]
    async fn record_rebuild_stops_at_string_cap() {
        let r = run(
            "echo a | awk '{ OFS = sprintf(\"%10000s\", \"\"); $5000 = 1 }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, STRING_CAP, "$N rebuild with wide OFS");
    }

    #[tokio::test]
    async fn huge_field_index_stops_at_field_cap() {
        let r = run("echo a | awk '{ $1000000000 = 1 }'; echo rc=$?; echo after").await;
        assert_fatal(
            &r,
            "awk: fatal: field index limit (100000) exceeded\n",
            "$1e9 = 1",
        );
    }
}

mod awk_state {
    use super::*;

    fn memory_cap(limit: u64) -> String {
        format!("awk: fatal: memory limit ({limit} bytes) exceeded\n")
    }

    #[tokio::test]
    async fn array_of_large_values_stops_at_memory_cap() {
        // 9000 x 10 KB = 90 MB of array values, over the 32 MB default.
        let r = run(
            "awk 'BEGIN { s = sprintf(\"%10000s\", \"\"); for (i = 0; i < 9000; i++) a[i] = s }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, &memory_cap(32_000_000), "array growth");
    }

    #[tokio::test]
    async fn split_into_many_elements_stops_at_memory_cap() {
        // A 2 MiB string of 1M words: per-element overhead dominates.
        let r = run(
            "awk 'BEGIN { s = \"a \"; for (i = 0; i < 20; i++) s = s s; n = split(s, a) }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, &memory_cap(32_000_000), "split");
    }

    #[tokio::test]
    async fn recursion_frames_count_toward_memory_cap() {
        // Each frame shadows a 640 KB local; 60 frames hold ~38 MB.
        let r = run(
            "awk 'function f(n, s) { s = big; if (n < 60) f(n + 1) }
                  BEGIN { big = sprintf(\"%10000s\", \"\"); for (i = 0; i < 6; i++) big = big big; f(0) }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, &memory_cap(32_000_000), "recursion frames");
    }

    #[tokio::test]
    async fn memory_cap_follows_host_live_bytes_limit() {
        let limits = capped_limits().max_live_intermediate_bytes(1_000_000);
        let r = run_with(
            limits,
            "awk 'BEGIN { s = sprintf(\"%10000s\", \"\"); for (i = 0; i < 200; i++) a[i] = s }'; echo rc=$?; echo after",
        )
        .await;
        assert_fatal(&r, &memory_cap(1_000_000), "host limit");
    }

    #[tokio::test]
    async fn deleting_releases_memory() {
        // 20 rounds of 2.5 MB each fit when every round is deleted.
        let r = run(
            "awk 'BEGIN { s = sprintf(\"%10000s\", \"\"); for (r = 0; r < 20; r++) { for (i = 0; i < 250; i++) a[i] = s; delete a } print \"ok\" }'",
        )
        .await;
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "ok\n");
    }

    #[tokio::test]
    async fn ordinary_array_workload_still_fits() {
        let r = run("seq 100000 | awk '{ a[NR] = $0 } END { print a[1], a[100000] }'").await;
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "1 100000\n");
        assert_eq!(r.exit_code, 0);
    }
}

#[cfg(feature = "jq")]
mod jq {
    use super::*;

    // #3013: input depth and evaluator recursion caps do not cover values
    // constructed by a flat reduce. Keep the pre-fix probe shallow enough
    // that it fails an assertion rather than overflowing the test process.
    #[tokio::test]
    async fn generated_value_depth_is_bounded_and_session_recovers() {
        let mut bash = Bash::new();
        for body in [
            "[.]",
            "{a: .}",
            ".[0] = .",
            ".a = .",
            "[.] | .[0] = [.[0]]",
            "{a: .} | .a |= {b: .}",
            ".[0:0] = [.]",
        ] {
            let initial = if body.starts_with(".[") {
                "[]"
            } else if body == ".a = ." {
                "{}"
            } else {
                "1"
            };
            let script = format!("jq -n 'reduce range(101) as $i ({initial}; {body}) | length'");
            let result = bash.exec(&script).await.unwrap();
            assert_eq!(result.exit_code, 5, "{body}: {}", result.stderr);
            assert_eq!(
                result.stderr,
                "jq: error: value nesting depth limit (100) exceeded\n"
            );
            assert!(result.stdout.is_empty());
            let recovered = bash.exec("jq -n '1 + 1'").await.unwrap();
            assert_eq!(recovered.exit_code, 0);
            assert_eq!(recovered.stdout, "2\n");
            assert!(recovered.stderr.is_empty());
        }
    }

    #[tokio::test]
    async fn value_depth_boundary_shared_trees_and_mutations() {
        for filter in [
            "reduce range(100) as $i (1; [.]) | length",
            "reduce range(100) as $i (1; {a: .}) | length",
            // 2^99 leaves, represented by only 100 shared containers.
            "reduce range(99) as $i (1; [., .]) | [.] | length",
            // Removals must invalidate depth metadata, including COW clones.
            "(reduce range(100) as $i (1; [.])) as $a | ($a | .[0] = 0) | [.] | length",
            "(reduce range(100) as $i (1; {a: .})) as $a | ($a | del(.a)) | {b: .} | length",
            "reduce range(1000) as $i (0; [.] | .[0] = 0) | length",
        ] {
            let result = run(&format!("jq -n '{filter}'")).await;
            assert_eq!(result.exit_code, 0, "{filter}: {}", result.stderr);
            assert_eq!(result.stdout, "1\n", "{filter}");
            assert!(result.stderr.is_empty());
        }
    }

    #[tokio::test]
    async fn value_depth_limit_cannot_be_caught_and_fromjson_is_bounded() {
        for filter in [
            "try (reduce range(101) as $i (1; [.])) catch 0",
            "try ((\"[\" * 101 + \"0\" + \"]\" * 101) | fromjson) catch 0",
            "try ((\"{\\\"a\\\":\" * 101 + \"0\" + \"}\" * 101) | fromjson) catch 0",
        ] {
            let result = run(&format!("jq -n '{filter}'; echo rc=$?; echo after")).await;
            assert_eq!(
                result.stderr, "jq: error: value nesting depth limit (100) exceeded\n",
                "{filter}"
            );
            assert_eq!(result.stdout, "rc=5\nafter\n", "{filter}");
        }
    }

    fn size_error(limit: u64) -> String {
        format!("jq: error: value size limit ({limit} bytes) exceeded\n")
    }

    async fn assert_jq_capped(filter: &str) {
        let script = format!("jq -n '{filter}'; echo rc=$?; echo after");
        let r = run(&script).await;
        assert_eq!(r.stderr, size_error(32_000_000), "{filter}: diagnostic");
        assert_eq!(
            r.stdout, "rc=5\nafter\n",
            "{filter}: exit 5, shell continues"
        );
    }

    /// The report in #2444, and every other way a value can grow inside one
    /// evaluation without emitting anything.
    #[tokio::test]
    async fn growth_inside_one_evaluation_stops_at_the_limit() {
        for filter in [
            r#""x" | until(false; . + .)"#,
            r#""x" | until(false; "\(.)\(.)")"#,
            r#""x" * 1000000000000"#,
            r#"[range(1e12)]"#,
            r#"[1] | until(false; . + .)"#,
            r#"{"a": 1} | until(false; . + {(tostring): .})"#,
            r#"reduce range(40) as $i ("x"; tojson)"#,
            r#"[range(100000) | "x" * 1000]"#,
            r#"[range(200) | [range(100000)]]"#,
        ] {
            assert_jq_capped(filter).await;
        }
    }

    #[tokio::test]
    async fn limit_follows_host_live_bytes_limit() {
        let limits = capped_limits().max_live_intermediate_bytes(100_000);
        let r = run_with(limits, "jq -n '\"x\" * 200000 | length'").await;
        assert_eq!(r.stderr, size_error(100_000));
        assert_eq!(r.exit_code, 5);
    }

    #[tokio::test]
    async fn shared_structure_cannot_expand_on_output() {
        // 2^40 leaves in memory as 40 shared nodes.
        let r = run("jq -nc 'reduce range(40) as $i (1; [., .])'").await;
        assert_eq!(r.stderr, "jq: output limit exceeded (8000000 bytes)\n");
        assert_eq!(r.exit_code, 5);
    }

    /// A loop that never emits used to spin (and grow evaluator state)
    /// until the host died; value operations now poll the deadline.
    /// jq notices the deadline itself, but `exec` ends the script 100 ms later
    /// (`ExecutionBudget::DEADLINE_GRACE`), and a runner that stalls that long
    /// reports the outer limit instead (#3227). Both are the same deadline.
    #[tokio::test]
    async fn non_emitting_loop_stops_at_the_timeout() {
        let limits = ExecutionLimits::new().timeout(std::time::Duration::from_millis(300));
        for filter in [
            "until(false; .)",
            "0 | until(false; . + 1)",
            "last(range(1e15))",
        ] {
            let script = format!("jq -n '{filter}'; echo rc=$?");
            let mut bash = Bash::builder().limits(limits.clone()).build();
            match bash.exec(&script).await {
                Ok(r) => {
                    assert_eq!(r.stderr, "jq: execution timed out\n", "{filter}");
                    assert_eq!(r.stdout, "rc=5\n", "{filter}");
                }
                Err(error) => assert_outer_timeout(&error, filter),
            }
            let after = bash.exec("jq -n '1 + 1'").await.unwrap();
            assert_eq!(after.stdout, "2\n", "usable after {filter}");
        }
    }

    #[tokio::test]
    async fn catching_the_error_does_not_reset_the_limit() {
        let r = run(r#"jq -n '"x" | until(false; try (. + .) catch "y")'"#).await;
        assert_eq!(r.stderr, size_error(32_000_000));
        assert_eq!(r.exit_code, 5);
    }

    #[tokio::test]
    async fn released_memory_is_reusable() {
        // 30 rounds of a 10 MB string: only one is alive at a time.
        let r = run(r#"jq -n 'reduce range(30) as $i (0; . + ("x" * 10000000 | length))'"#).await;
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "300000000\n");
    }

    /// `join` appends in place; metering must not turn it quadratic (300k
    /// joins took over 30 s when every append copied the string).
    ///
    /// This is the only test here whose guard is *throughput* rather than a
    /// cap, so the 600 s budget has to sit between the linear cost and the
    /// quadratic one on the slowest build we run. The nightly
    /// AddressSanitizer job is what makes that interval narrow, and it caught
    /// a real regression: the prelude's `join` shared its accumulator at the
    /// add, so every element copied the whole result. 300k elements cost 68 s
    /// unoptimized natively -- fine against 600 s, but past it once ASAN's
    /// instrumentation was on top (nightly #247). The fold is linear again
    /// (14 s for the same 300k), which both restores the headroom and keeps
    /// the budget discriminating: a quadratic `join` overruns it under ASAN,
    /// a linear one finishes well inside it. Do not shrink the element count
    /// to buy headroom -- the quadratic penalty scales with it, so a smaller
    /// array would fit the budget either way and the guard would stop
    /// guarding.
    #[tokio::test]
    async fn ordinary_workloads_still_fit() {
        let r = run(
            "jq -n '[range(300000)] | map(tostring) | join(\",\") | length'; \
             jq -n 'reduce range(50000) as $i ({}; .[$i|tostring] = $i) | length'",
        )
        .await;
        assert_eq!(r.stderr, "");
        assert_eq!(r.stdout, "1988889\n50000\n");
    }
}

/// TM-DOS-129: a pathname must be leased for every retained hash entry.
#[tokio::test]
async fn command_hash_path_clones_hit_live_byte_budget() {
    let mut bash = Bash::builder()
        .limits(capped_limits().max_live_intermediate_bytes(16_384))
        .build();
    let error = bash
        .exec("v=x; for ((i=0;i<10;i++)); do v=\"$v$v\"; done; hash -p \"$v\" n{1..32}")
        .await
        .expect_err("32 retained 1 KiB paths must exceed a 16 KiB budget");
    assert!(
        error.to_string().contains("live intermediate bytes"),
        "{error}"
    );
    // A poisoned request must not prevent the next request from clearing state.
    let result = bash
        .exec("hash -r; hash -p /ok good; hash -t good")
        .await
        .unwrap();
    assert_eq!(result.stdout, "/ok\n");
}

/// Retained hash entries must be admitted again under each host request budget.
#[tokio::test]
async fn command_hash_retention_is_charged_across_execs() {
    let mut bash = Bash::builder()
        .limits(capped_limits().max_live_intermediate_bytes(8_192))
        .build();
    let path = "x".repeat(1024);
    for i in 0..4 {
        bash.exec(&format!("hash -p {path} n{i}")).await.unwrap();
    }
    let error = bash
        .exec(&format!("hash -p {path} n{{4..12}}"))
        .await
        .expect_err("persistent paths must share the new request budget");
    assert!(
        error.to_string().contains("live intermediate bytes"),
        "{error}"
    );
    bash.exec("hash -r").await.unwrap();
}
