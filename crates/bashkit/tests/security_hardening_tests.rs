//! Regression tests for stack-overflow, pre-budget OOM, snapshot, parser,
//! builtin, and terminal security hardening (TM-DOS-150..153, TM-INJ-023).

use bashkit::{Bash, CheckoutPolicy, ExecutionLimits, FsLimits, SessionLimits, SnapshotOptions};
use std::time::{Duration, Instant};

#[tokio::test]
async fn deep_arithmetic_assign_and_ternary_do_not_overflow_stack() {
    let mut bash = Bash::new();

    // 500 chained assignments: `a=a=a=...=1`
    let mut assign_expr = String::new();
    for _ in 0..500 {
        assign_expr.push_str("a=");
    }
    assign_expr.push('1');
    let res = bash.exec(&format!("echo $(({assign_expr}))")).await;
    assert!(
        res.is_ok(),
        "deep arithmetic assignment should fail gracefully, not crash: {res:?}"
    );
    let out = res.unwrap();
    assert_ne!(out.exit_code, 0);

    // 500 nested ternaries: `1?1:...1?1:0...`
    let mut cond_expr = String::new();
    for _ in 0..500 {
        cond_expr.push_str("1?1:");
    }
    cond_expr.push('0');
    let res = bash.exec(&format!("echo $(({cond_expr}))")).await;
    assert!(
        res.is_ok(),
        "deep ternary arithmetic should fail gracefully, not crash: {res:?}"
    );
    let out = res.unwrap();
    assert_ne!(out.exit_code, 0);
}

#[tokio::test]
async fn deep_nested_parameter_expansion_is_bounded() {
    let mut bash = Bash::new();
    let depth = 300;
    let mut expr = String::new();
    for _ in 0..depth {
        expr.push_str("${x:-");
    }
    expr.push_str("ok");
    for _ in 0..depth {
        expr.push('}');
    }
    // Must reject at parse or runtime without overflowing the stack.
    let res = bash.exec(&format!("echo {expr}")).await;
    if let Ok(out) = res {
        assert_ne!(
            out.exit_code, 0,
            "deeply nested parameter expansion should not silently succeed"
        );
    }
}

#[tokio::test]
async fn brace_zero_padded_huge_width_does_not_oom() {
    let mut bash = Bash::new();
    let zeros = "0".repeat(5000);
    let script = format!("echo {{{zeros}1..{zeros}5}}");
    let out = bash.exec(&script).await.unwrap();
    assert_eq!(out.exit_code, 0);
    // Width cap refuses expansion and keeps the token literal (small output).
    assert!(out.stdout.len() < 16 * 1024);
}

#[tokio::test]
async fn glob_bracket_regex_repeated_unclosed_posix_class_is_linear() {
    let mut bash = Bash::new();
    let pat = "[:".repeat(2000);
    let script = format!("x=hello; echo \"${{x//{pat}/y}}\"");
    let start = Instant::now();
    let out = bash.exec(&script).await.unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "repeated unclosed [: took too long: {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn proc_sub_output_buffer_is_capped() {
    let limits = FsLimits::new().max_file_size(4096);
    let mut bash = Bash::builder().filesystem_limits(limits).build();
    let payload = "A".repeat(16 * 1024);
    let script = format!("printf '%s' '{payload}' > >(cat >/dev/null)");
    let res = bash.exec(&script).await;
    // Either exits non-zero from write error or returns an error — must not hang/OOM.
    if let Ok(out) = res {
        assert_ne!(out.exit_code, 0, "oversized >(cmd) write should fail");
    }
}

#[tokio::test]
async fn forked_background_jobs_count_against_command_and_session_limits() {
    let mut bash = Bash::builder()
        .limits(ExecutionLimits::new().max_commands(20))
        .session_limits(SessionLimits::new().max_total_commands(25))
        .build();

    // Spawning background jobs with loops inside must hit max_commands instead
    // of getting an independent fresh counter per job.
    let script = r#"
        (for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do true; done) &
        wait
    "#;
    let res = bash.exec(script).await;
    // Wait for background job: either top-level fails or job hits max_commands
    // and raises shared session_commands past the limit on the next exec.
    let next = bash.exec("true; true; true; true; true; true").await;
    assert!(
        res.is_err() || next.is_err(),
        "background job commands must count against max_commands/session limits"
    );
}

#[tokio::test]
async fn template_each_boundary_brace_cannot_inject_directive() {
    let mut bash = Bash::builder()
        .env("SECRET_TOKEN", "TOP_SECRET_999")
        .build();
    let script = r#"
        cat <<'EOF' > /tmp/data.json
{"items": ["{", "{SECRET_TOKEN}}"]}
EOF
        cat <<'EOF' > /tmp/tpl.txt
{{#each items}}{{.}}{{/each}}
EOF
        template -d /tmp/data.json /tmp/tpl.txt
    "#;
    let out = bash.exec(script).await.unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        !out.stdout.contains("TOP_SECRET_999"),
        "template #each must not splice boundary braces into directives: {}",
        out.stdout
    );
    assert_eq!(out.stdout.trim(), "{{SECRET_TOKEN}}");
}

#[tokio::test]
async fn template_utf8_if_and_each_blocks_preserve_trailing_text() {
    let mut bash = Bash::new();
    let script = r#"
        cat <<'EOF' > /tmp/data.json
{"show": true, "items": ["α", "β"]}
EOF
        cat <<'EOF' > /tmp/tpl.txt
{{#if show}}héllo 世界{{/if}}|{{#each items}}•{{.}}{{/each}}|END
EOF
        template -d /tmp/data.json /tmp/tpl.txt
    "#;
    let out = bash.exec(script).await.unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout.trim(), "héllo 世界|•α•β|END");
}

#[tokio::test]
async fn seq_huge_precision_and_width_are_bounded_without_oom() {
    let mut bash = Bash::new();
    let res = bash.exec("seq 1e-100000 1 2").await.unwrap();
    assert_eq!(res.exit_code, 0, "stderr: {}", res.stderr);
    assert!(
        res.stdout.len() < 4096,
        "clamped precision output must stay tiny, got {} bytes",
        res.stdout.len()
    );

    let zeros = "0".repeat(2000);
    let res = bash
        .exec(&format!("seq -w {zeros}1 {zeros}2"))
        .await
        .unwrap();
    assert_eq!(res.exit_code, 0, "stderr: {}", res.stderr);
    assert!(
        res.stdout.len() <= 4096,
        "clamped width output must stay bounded, got {} bytes",
        res.stdout.len()
    );
}

#[tokio::test]
async fn parallel_placeholder_substitution_is_single_pass() {
    let mut bash = Bash::new();
    // If `{}` expands to `{.}.txt`, a sequential replace would re-substitute `{.}`
    // and corrupt or amplify the command. Single-pass keeps `{.}` literal.
    let out = bash
        .exec(r#"parallel --dry-run echo {} {.} ::: '{.}.txt'"#)
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout.lines().last(), Some("echo {.}.txt {.}"));
}

#[tokio::test]
async fn sed_and_make_huge_numeric_ranges_do_not_panic() {
    let mut bash = Bash::new();

    let sed_out = bash
        .exec("printf 'a\\nb\\n' | sed -n '1,+18446744073709551615p'")
        .await
        .unwrap();
    assert_eq!(sed_out.exit_code, 0);

    let make_out = bash
        .exec(
            r#"
            cat <<'EOF' > /tmp/Makefile
all:
	@echo $(wordlist 1,18446744073709551615,one two three)
EOF
            make -f /tmp/Makefile
            "#,
        )
        .await
        .unwrap();
    assert_eq!(make_out.exit_code, 0);
    assert_eq!(make_out.stdout.trim(), "one two three");
}

#[tokio::test]
async fn parser_nested_escaped_backticks_stay_linear_and_sibling_cmd_subst_shares_fuel() {
    // Nested escaped backticks should parse quickly without exponential blowup.
    let mut script = String::from("echo ");
    let depth = 18;
    for level in 0..depth {
        let bs = "\\".repeat((1usize << level) - 1);
        script.push_str(&bs);
        script.push('`');
        script.push_str("echo ");
    }
    script.push_str("hi");
    for level in (0..depth).rev() {
        let bs = "\\".repeat((1usize << level) - 1);
        script.push_str(&bs);
        script.push('`');
    }
    let start = Instant::now();
    let _ = bashkit::parser::Parser::with_limits(&script, 64, 50_000).parse();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "nested escaped backticks took too long: {:?}",
        start.elapsed()
    );

    // Sibling $(...) substitutions share parent parser fuel.
    let sibling_script = "$(echo a) ".repeat(100);
    let err = bashkit::parser::Parser::with_limits(&sibling_script, 64, 50).parse();
    assert!(
        err.is_err(),
        "sibling $(...) substitutions must exhaust shared parser fuel"
    );
}

#[tokio::test]
async fn strict_checkout_rejects_legacy_v1_snapshot() {
    let bash = Bash::new();
    let v1_bytes = bash
        .snapshot_state(SnapshotOptions::default())
        .to_bytes()
        .unwrap();
    // Confirm v1 restores under default (BestEffort) policy
    let mut target_default = Bash::new();
    target_default.restore_snapshot(&v1_bytes).unwrap();

    // Under CheckoutPolicy::Strict, unauthenticated legacy v1 snapshots are refused.
    let mut target_strict = Bash::new();
    let err = target_strict
        .restore_snapshot_with_policy(&v1_bytes, CheckoutPolicy::Strict)
        .unwrap_err();
    assert!(
        err.to_string().contains("legacy v1") || err.to_string().contains("Strict"),
        "expected Strict v1 rejection, got: {err}"
    );
}

#[cfg(feature = "terminal")]
#[test]
fn terminal_size_clamps_upper_bound_to_prevent_oom() {
    use bashkit::terminal::{Terminal, TerminalSize};

    let clamped = TerminalSize::new(u16::MAX, u16::MAX);
    assert_eq!(clamped.rows, 512);
    assert_eq!(clamped.cols, 512);

    // Struct-literal oversized TerminalSize must also be clamped when creating a Terminal.
    let huge = TerminalSize {
        rows: u16::MAX,
        cols: u16::MAX,
    };
    let term = Terminal::with_size(Bash::builder(), huge);
    term.resize(huge);
    let actual = term.size();
    assert!(
        actual.rows <= 512 && actual.cols <= 512,
        "got {}x{}",
        actual.rows,
        actual.cols
    );
}
