//! Regression tests for embedded runtime security hardening (TM-DOS-155..158):
//! ZapCode TypeScript, JQ, SQLite, and Monty.

#[allow(unused_imports)]
use bashkit::{Bash, ExecutionLimits};
#[allow(unused_imports)]
use std::time::{Duration, Instant};

#[cfg(any(feature = "python", feature = "typescript"))]
#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

#[cfg(feature = "typescript")]
mod typescript_hardening {
    use super::*;
    use bashkit::TypeScriptLimits;

    #[tokio::test]
    async fn ts_else_if_semicolon_chain_is_rejected_by_nesting_guard() {
        let mut bash = Bash::builder()
            .typescript_with_limits(TypeScriptLimits::default())
            .build();
        let mut code = String::from("let x = 0; if (x === 0) x = 1;");
        for i in 1..1500 {
            code.push_str(&format!(" else if (x === {i}) x = {i};"));
        }
        let out = bash.exec(&format!("ts -c '{code}'")).await.unwrap();
        assert_ne!(
            out.exit_code, 0,
            "deep else-if chain separated by semicolons must be rejected: stdout={}",
            out.stdout
        );
    }

    #[tokio::test]
    async fn ts_recursive_generator_hits_stack_limit_without_overflowing_worker() {
        let mut bash = Bash::builder()
            .typescript_with_limits(TypeScriptLimits::default())
            .build();
        let script = r#"ts -c '
            function* g(): any {
                yield* g();
            }
            function* r(): any {
                const sub = r();
                yield sub.next().value;
            }
            r().next();
        '"#;
        let out = bash.exec(script).await.unwrap();
        assert_ne!(out.exit_code, 0, "recursive generator must fail cleanly");
    }

    #[tokio::test]
    async fn ts_json_utf8_slice_rest_and_rem_do_not_panic() {
        let mut bash = Bash::builder()
            .typescript_with_limits(TypeScriptLimits::default())
            .build();

        // Malformed short JSON array/object
        let out = bash.exec(r#"ts -c 'JSON.parse("[")'"#).await.unwrap();
        assert_ne!(out.exit_code, 0);
        let out = bash.exec(r#"ts -c 'JSON.parse("{")'"#).await.unwrap();
        assert_ne!(out.exit_code, 0);

        // Multi-byte UTF-8 slice / substring
        let out = bash
            .exec(r#"ts -c 'console.log("héllo🌍".slice(0, 2), "héllo🌍".substring(1, 3))'"#)
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
        assert_eq!(out.stdout.trim(), "hé él");

        // Rest param with fewer args than preceding params
        let out = bash
            .exec(r#"ts -c 'function f(a, b, ...rest) { return rest.length; } console.log(f(1))'"#)
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
        assert_eq!(out.stdout.trim(), "0");

        // i64::MIN % -1 must not panic
        let out = bash
            .exec(r#"ts -c 'console.log((-9223372036854775808) % (-1))'"#)
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    }
}

#[cfg(feature = "jq")]
mod jq_hardening {
    use super::*;

    #[tokio::test]
    async fn jq_does_not_leak_unexported_shell_local_variables_into_env() {
        let mut bash = Bash::new();
        let out = bash
            .exec(
                r#"
                LOCAL_SECRET="should_not_leak"
                export EXPORTED_OK="visible"
                jq -n '[env.LOCAL_SECRET, $ENV.LOCAL_SECRET, env.EXPORTED_OK]'
                "#,
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
        assert!(!out.stdout.contains("should_not_leak"));
        assert!(out.stdout.contains("visible"));
    }

    #[tokio::test]
    async fn jq_bigint_exponential_squaring_is_bounded() {
        let mut bash = Bash::new();
        let out = bash
            .exec(r#"jq -n 'reduce range(40) as $i (2; . * .)'"#)
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            "exponential BigInt squaring must trip the jq meter instead of OOMing"
        );
    }

    #[tokio::test]
    async fn jq_stderr_accumulation_is_capped() {
        let mut bash = Bash::builder()
            .limits(ExecutionLimits::new().max_stdout_bytes(4096))
            .build();
        let out = bash
            .exec(r#"jq -n -j 'range(500) | ("X" * 100) | stderr | ""'"#)
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            "uncapped jq stderr accumulation under -j must be rejected"
        );
    }

    #[tokio::test]
    async fn jq_altpat_quadratic_blowup_is_bounded() {
        let mut bash = Bash::new();
        let alts = (0..30)
            .map(|i| format!("$a{i}"))
            .collect::<Vec<_>>()
            .join(" ?// ");
        let body = ".".repeat(500);
        let filter = format!(". as {alts} | [{body}]");
        let start = Instant::now();
        let _ = bash.exec(&format!("jq -n '{filter}'")).await;
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "jq ?// desugaring took too long: {:?}",
            start.elapsed()
        );
    }
}

#[cfg(feature = "sqlite")]
mod sqlite_hardening {
    use super::*;
    use bashkit::SqliteLimits;

    #[tokio::test]
    async fn sqlite_pragma_utf8_input_does_not_panic_and_tvf_is_blocked() {
        let mut bash = Bash::builder()
            .sqlite_with_limits(SqliteLimits::default())
            .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
            .build();

        // Multi-byte UTF-8 where byte index 6 splits a char must not panic pragma_name.
        let out = bash
            .exec("sqlite :memory: \"SELECT 'hééé'\"")
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);

        // Starting with multi-byte chars crossing byte 6
        let out = bash.exec("sqlite :memory: \"éééé\"").await.unwrap();
        assert_ne!(out.exit_code, 0);

        // PRAGMA table-valued function matching pragma_deny must be rejected.
        let out = bash
            .exec("sqlite :memory: \"SELECT * FROM pragma_compile_options\"")
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            "pragma_compile_options TVF must be blocked by pragma_deny"
        );
        assert!(out.stderr.contains("pragma_deny"));
    }

    #[tokio::test]
    async fn sqlite_dot_read_enforces_cumulative_script_and_statement_limits() {
        let limits = SqliteLimits {
            max_statements: 10,
            max_script_bytes: 512,
            ..SqliteLimits::default()
        };
        let mut bash = Bash::builder()
            .sqlite_with_limits(limits)
            .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
            .build();
        let out = bash
            .exec(
                r#"
                printf 'SELECT 1;\n%.0s' {1..20} > /tmp/many.sql
                sqlite :memory: '.read /tmp/many.sql'
                "#,
            )
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            ".read exceeding max_statements must be rejected: stdout={}",
            out.stdout
        );
        assert!(out.stderr.contains("statements") || out.stderr.contains("limit"));
    }
}

#[cfg(feature = "python")]
mod monty_hardening {
    use super::*;
    use bashkit::PythonLimits;

    #[tokio::test]
    async fn monty_re_escape_respects_memory_limit() {
        let limits = PythonLimits::default().max_memory(64 * 1024);
        let mut bash = Bash::builder().python_with_limits(limits).build();
        let out = bash
            .exec(r#"python3 -c 'import re; s = "a" * 50000; re.escape(s)'"#)
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            "monty re.escape exceeding memory limit must fail before allocating"
        );
    }
}
