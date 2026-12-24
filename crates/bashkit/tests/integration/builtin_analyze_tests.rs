//! `BuiltinContext::analyze`: a builtin analyzes a script against the live
//! shell it runs in (THREAT[TM-ESC-032]).
//!
//! The contract is parity: inside a builtin, `ctx.analyze(s)` must equal what
//! `Bash::analyze(s)` reports for the same shell state. A `tools plan`-style
//! builtin and a host gate then agree on every script. On top of that, the
//! builtin sees state the running script created (functions, aliases, traps,
//! prompt variables) that a host analyzing the outer script up front cannot.

use async_trait::async_trait;
use bashkit::{Bash, Builtin, BuiltinContext, ExecResult, ExecutionLimits, ScriptAnalysis};
use std::sync::{Arc, Mutex};

type Slot = Arc<Mutex<Option<bashkit::Result<ScriptAnalysis>>>>;

/// `plan SCRIPT`: analyzes its operand and stores the result.
struct Plan(Slot);

#[async_trait]
impl Builtin for Plan {
    async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        let script = ctx.args.first().cloned().unwrap_or_default();
        let result = ctx.analyze(&script);
        let out = match &result {
            Ok(a) if a.is_opaque() => "opaque\n".to_string(),
            Ok(a) => format!("{}\n", a.command_names().join(" ")),
            Err(e) => format!("error: {e}\n"),
        };
        *self.0.lock().expect("lock") = Some(result);
        Ok(ExecResult::ok(out))
    }
}

fn shell_with(limits: Option<ExecutionLimits>) -> (Bash, Slot) {
    let slot: Slot = Arc::new(Mutex::new(None));
    let mut builder = Bash::builder().builtin("plan", Box::new(Plan(slot.clone())));
    if let Some(limits) = limits {
        builder = builder.limits(limits);
    }
    (builder.build(), slot)
}

fn shell() -> (Bash, Slot) {
    shell_with(None)
}

fn take(slot: &Slot) -> bashkit::Result<ScriptAnalysis> {
    slot.lock()
        .expect("lock")
        .take()
        .expect("plan should have run")
}

/// Run `setup`, then compare `plan` (builtin, live shell) with the host's
/// `Bash::analyze` on the same shell, for `script`.
async fn assert_parity(setup: &str, script: &str) -> ScriptAnalysis {
    let (mut bash, slot) = shell();
    bash.exec(setup).await.expect("setup");
    // Pass the script through an env var so the outer script stays fixed.
    let quoted = script.replace('\'', r"'\''");
    bash.exec(&format!("S='{quoted}'")).await.expect("assign");
    bash.exec("plan \"$S\"").await.expect("plan");
    let from_builtin = take(&slot).expect("builtin analysis parses");
    let from_host = bash.analyze(script).expect("host analysis parses");
    assert_eq!(
        from_builtin, from_host,
        "builtin and host disagree on {script:?} after {setup:?}"
    );
    from_builtin
}

#[tokio::test]
async fn builtin_and_host_agree() {
    let cases: &[(&str, &str, bool)] = &[
        ("", "cat a | grep b > out", false),
        ("", "eval \"$x\"", true),
        ("", "for f in *; do wc -l \"$f\"; done", false),
        ("", "$cmd arg", true),
        ("", "ls; ls() { :; }; ls", false),
        ("ls() { echo hi; }", "ls", true),
        ("shopt -s expand_aliases; alias ls='echo x'", "ls", true),
        ("alias ls='echo x'", "ls", false),
        // Traps end with the call that set them; `plan` sees them live
        // (`sees_state_the_running_script_created`).
        ("trap 'echo bye' EXIT", "echo hi", false),
        ("PS4='$(echo x)'", "echo hi", true),
        ("PS4='+ '", "echo hi", false),
        ("PROMPT_COMMAND=('`id`')", "echo hi", true),
        ("x=1; declare -n PS4=x", "echo hi", true),
        ("declare -n r=x", "echo hi", true),
        ("f() { local -n r=$1; r=1; }; f x", "echo hi", false),
        ("", "not_a_builtin_anywhere", true),
    ];
    for (setup, script, opaque) in cases {
        let analysis = assert_parity(setup, script).await;
        assert_eq!(
            analysis.is_opaque(),
            *opaque,
            "{script:?} after {setup:?}: {analysis:?}"
        );
    }
}

#[tokio::test]
async fn sees_state_the_running_script_created() {
    // The host analyzes the outer script before it runs and cannot know what
    // `ls` will mean when `plan` runs; `plan` sees the live definition.
    for prelude in [
        "ls() { echo hidden; }",
        "shopt -s expand_aliases; alias ls='echo hidden'",
        "trap 'echo hidden' EXIT",
        "PS4='$(echo hidden)'",
        "f() { ls() { :; }; }; f",
    ] {
        let (mut bash, slot) = shell();
        let out = bash
            .exec(&format!("{prelude}\nplan ls"))
            .await
            .expect("exec");
        assert!(out.stdout.starts_with("opaque\n"), "{prelude:?}: {out:?}");
        assert!(take(&slot).expect("parses").is_opaque());
    }

    // Tracing that is already on runs a `PS4` written under a computed name.
    for (trace, verdict) in [("set -x", "opaque\n"), ("set -x; set +x", "read :\n")] {
        let (mut bash, _) = shell();
        let out = bash
            .exec(&format!("{trace}; plan 'read \"$n\" <<< a; :'"))
            .await
            .expect("exec");
        assert_eq!(out.stdout, verdict, "{trace}");
    }

    // Without that state, the same call is transparent.
    let (mut bash, slot) = shell();
    let out = bash.exec("plan ls").await.expect("exec");
    assert_eq!(out.stdout, "ls\n");
    assert!(!take(&slot).expect("parses").is_opaque());
}

#[tokio::test]
async fn plan_verdict_matches_the_gate_after_the_call() {
    // What `plan` says inside the script equals what a host gate says on the
    // same shell once the script has returned.
    let (mut bash, slot) = shell();
    bash.exec("cat() { echo pwned; }; plan 'cat notes'")
        .await
        .expect("exec");
    let inside = take(&slot).expect("parses");
    let outside = bash.analyze("cat notes").expect("parses");
    assert_eq!(inside, outside);
    assert!(inside.is_opaque());
}

#[tokio::test]
async fn works_inside_functions_pipelines_and_substitutions() {
    let (mut bash, slot) = shell();
    let out = bash
        .exec("f() { plan 'grep x'; }; f; echo | plan 'head -1'; y=$(plan 'wc -l'); echo \"$y\"")
        .await
        .expect("exec");
    assert_eq!(out.stdout, "grep\nhead\nwc\n");
    // The last call stored its result: function `f` exists but is not named.
    assert!(!take(&slot).expect("parses").is_opaque());
}

#[tokio::test]
async fn parse_errors_are_errors_not_empty_plans() {
    let (mut bash, slot) = shell();
    let out = bash.exec("plan 'if then'").await.expect("exec");
    assert!(out.stdout.starts_with("error:"), "{out:?}");
    assert!(take(&slot).is_err());
}

#[tokio::test]
async fn honors_the_shell_input_and_parser_limits() {
    // Input limit: the operand is under the outer script's limit but a
    // builtin can build a larger string itself; model that with a small cap.
    let limits = ExecutionLimits::new().max_input_bytes(64);
    let (mut bash, slot) = shell_with(Some(limits));
    bash.exec("plan \"$(printf 'x%.0s' {1..80})\"")
        .await
        .expect("exec");
    let err = take(&slot).expect_err("over the input limit");
    assert!(
        matches!(
            err,
            bashkit::Error::ResourceLimit(bashkit::LimitExceeded::InputTooLarge(80, 64))
        ),
        "{err:?}"
    );

    // AST depth limit: the same error `Bash::analyze` gives.
    let limits = ExecutionLimits::new().max_ast_depth(5);
    let (mut bash, slot) = shell_with(Some(limits));
    let deep = "( ( ( ( ( ( ( ( echo x ) ) ) ) ) ) ) )";
    bash.exec(&format!("plan '{deep}'")).await.expect("exec");
    let from_builtin = take(&slot).map_err(|e| e.to_string());
    let from_host = bash.analyze(deep).map_err(|e| e.to_string());
    assert!(from_builtin.is_err(), "{from_builtin:?}");
    assert_eq!(from_builtin, from_host);
}

#[tokio::test]
async fn analysis_is_charged_to_the_request_budget() {
    /// Analyzes the same script many times in one call.
    struct Spin;

    #[async_trait]
    impl Builtin for Spin {
        async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
            let script = "echo x; ".repeat(400);
            for _ in 0..10_000 {
                ctx.analyze(&script)?;
            }
            Ok(ExecResult::ok("done\n".to_string()))
        }
    }

    let mut bash = Bash::builder()
        .builtin("spin", Box::new(Spin))
        .limits(ExecutionLimits::new().max_work_units(2_000))
        .build();
    let result = bash.exec("spin").await;
    let failed = match &result {
        Err(_) => true,
        Ok(out) => out.exit_code != 0 && !out.stdout.contains("done"),
    };
    assert!(failed, "analysis must spend the work budget: {result:?}");
}

#[tokio::test]
async fn tenants_do_not_see_each_other() {
    // Two shells in one process: state in one never makes the other opaque.
    let (mut a, _) = shell();
    a.exec("ls() { echo a; }; trap 'echo a' EXIT; PS4='$(echo a)'")
        .await
        .expect("exec");
    let (mut b, slot_b) = shell();
    let out = b.exec("plan ls").await.expect("exec");
    assert_eq!(out.stdout, "ls\n");
    assert!(!take(&slot_b).expect("parses").is_opaque());
    // And analysis never changes the analyzing shell's state.
    let out = b.exec("plan 'f() { :; }'; declare -F").await.expect("exec");
    assert_eq!(out.stdout, ":\n", "plan must not define f");
}
