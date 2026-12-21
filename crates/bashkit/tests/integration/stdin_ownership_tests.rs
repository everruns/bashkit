//! The shell's stdin is one source with one owner at a time (#3141-#3145).
//!
//! Classes covered, each with a builtin, a host command (`Bash::builder()
//! .command`) and both kinds of enclosing input: a streaming pipe (`seq N |`,
//! run concurrently) and buffered input (`printf ... |`, `< file`, a
//! here-document, a process substitution):
//!
//! - A command that inherits stdin and does not read it leaves it for the
//!   next reader; one that reads part of it consumes only that part.
//! - A command, group, loop, `if`, subshell or function with an input of its
//!   own never reads on into the enclosing input once its own runs out.
//! - `builtin read` / `command read` consume like `read`.
//! - `while read` over buffered input is linear in its size.
//! - Output that is collected on its way to a redirect or a variable is not
//!   cut at `max_stdout_bytes`; only the final result is, and says so.
//!
//! Expected outputs are what bash 5.2 prints for the same scripts.

use async_trait::async_trait;
use bashkit::{Bash, Command, CommandContext, CommandStatus, ExecutionLimits};

/// Never touches its stdin (`/bin/true`).
struct Noop;
#[async_trait]
impl Command for Noop {
    async fn execute(&self, _ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        Ok(CommandStatus::success())
    }
}

/// Reads stdin to the end and writes it upper-cased.
struct Upper;
#[async_trait]
impl Command for Upper {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        while let Some(chunk) = ctx.stdin.read_chunk().await? {
            ctx.stdout.write_all(&chunk.to_ascii_uppercase()).await?;
        }
        Ok(CommandStatus::success())
    }
}

/// Writes four lines, as the source of a pipe.
struct Four;
#[async_trait]
impl Command for Four {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        for n in 1..=4 {
            ctx.stdout.write_all(format!("{n}\n").as_bytes()).await?;
        }
        Ok(CommandStatus::success())
    }
}

/// Writes `SIZE` bytes to stdout (`gen`) or stderr (`generr`).
const SIZE: usize = 3 * 1024 * 1024;
struct Gen {
    stderr: bool,
}
#[async_trait]
impl Command for Gen {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        let line = [b"x".repeat(65535), b"\n".to_vec()].concat();
        for _ in 0..SIZE / line.len() {
            if self.stderr {
                ctx.stderr.write_all(&line).await?;
            } else {
                ctx.stdout.write_all(&line).await?;
            }
        }
        Ok(CommandStatus::success())
    }
}

fn shell() -> Bash {
    Bash::builder()
        .command("noop", Noop)
        .command("upper", Upper)
        .command("four", Four)
        .command("gen", Gen { stderr: false })
        .command("generr", Gen { stderr: true })
        .build()
}

async fn check(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (script, expected) in cases {
        let mut bash = shell();
        let setup = "printf 'a\\nb\\n' > /G\n";
        let result = bash.exec(&format!("{setup}{script}")).await.unwrap();
        if result.stdout != *expected || result.exit_code != 0 || !result.stderr.is_empty() {
            failures.push(format!(
                "{script}\n  want {expected:?}\n  got  {:?} (exit {}, stderr {:?})",
                result.stdout.text_lossy(),
                result.exit_code,
                result.stderr.text_lossy()
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Both kinds of enclosing input for a script written against `SRC`.
fn sources(script: &str) -> Vec<String> {
    ["seq 1 4", "printf '1\\n2\\n3\\n4\\n'", "four"]
        .iter()
        .map(|src| script.replace("SRC", src))
        .collect()
}

async fn check_sources(cases: &[(&str, &str)]) {
    let expanded: Vec<(String, &str)> = cases
        .iter()
        .flat_map(|(script, want)| sources(script).into_iter().map(move |s| (s, *want)))
        .collect();
    let borrowed: Vec<(&str, &str)> = expanded.iter().map(|(s, w)| (s.as_str(), *w)).collect();
    check(&borrowed).await;
}

// #3141: a command that does not read its inherited stdin leaves it.
#[tokio::test]
async fn unread_inherited_stdin_stays_for_the_next_reader() {
    let all = "got 1\ngot 2\ngot 3\ngot 4\n";
    check_sources(&[
        ("SRC | while read -r n; do noop; echo \"got $n\"; done", all),
        (
            "SRC | { read -r a; noop; read -r b; echo \"a=$a b=$b\"; }",
            "a=1 b=2\n",
        ),
        ("SRC | { noop; cat; }", "1\n2\n3\n4\n"),
        (
            "SRC | while read -r n; do echo x | noop; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do ( noop ); echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do x=$(noop); echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do command noop; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do cat /G >/dev/null; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do grep -q a /G; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do wc -l /G >/dev/null; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | while read -r n; do date >/dev/null; echo \"got $n\"; done",
            all,
        ),
        (
            "SRC | { read -r n; cat /G >/dev/null; read -r m; echo \"n=$n m=$m\"; }",
            "n=1 m=2\n",
        ),
        (
            "SRC | { read -r a; x=$(cat /G); read -r b; echo \"$a $b\"; }",
            "1 2\n",
        ),
    ])
    .await;
}

// #3141: a command with a pipe of its own reads only that pipe.
#[tokio::test]
async fn own_pipe_does_not_run_on_into_the_enclosing_input() {
    check_sources(&[
        ("SRC | { read -r n; echo own | cat; }", "own\n"),
        ("SRC | { read -r n; echo own | grep -c .; }", "1\n"),
        ("SRC | { read -r n; echo own | upper; }", "OWN\n"),
        ("SRC | { read -r n; echo own | tr a-z A-Z; }", "OWN\n"),
        (
            "SRC | while read -r n; do if echo \"$n\" | grep -q '[24]'; then echo \"even $n\"; fi; done",
            "even 2\neven 4\n",
        ),
    ])
    .await;
}

// A reader of the inherited stdin uses it up; the next reader sees the rest.
#[tokio::test]
async fn readers_of_inherited_stdin_consume_what_they_read() {
    check_sources(&[
        (
            "SRC | { cat; read -r x; echo \"x=$x\"; }",
            "1\n2\n3\n4\nx=\n",
        ),
        ("SRC | { wc -l; read -r x; echo \"x=$x\"; }", "4\nx=\n"),
        (
            "SRC | { upper; read -r x; echo \"x=$x\"; }",
            "1\n2\n3\n4\nx=\n",
        ),
        ("SRC | { cat; cat; }", "1\n2\n3\n4\n"),
        (
            "f() { read -r a; }; SRC | { f; read -r b; echo \"b=$b\"; }",
            "b=2\n",
        ),
        (
            "SRC | { eval 'read -r a'; read -r b; echo \"$a $b\"; }",
            "1 2\n",
        ),
        (
            "SRC | { bash -c 'read -r a'; read -r b; echo \"b=$b\"; }",
            "b=2\n",
        ),
    ])
    .await;
    // A seekable input: `head` leaves the rest (GNU head rewinds a file).
    check(&[(
        "seq 1 4 > /f; { head -n 1; read -r x; echo \"x=$x\"; } < /f",
        "1\nx=2\n",
    )])
    .await;
}

// #3142: an input of its own replaces the whole stdin of a compound.
#[tokio::test]
async fn compound_with_its_own_input_never_reads_the_enclosing_one() {
    check_sources(&[
        ("SRC | { { wc -l; } < /G; }", "2\n"),
        ("SRC | { { wc -l; } <<< one; }", "1\n"),
        ("SRC | { if true; then wc -l; fi < /G; }", "2\n"),
        ("SRC | { ( wc -l ) < /G; }", "2\n"),
        ("SRC | { read -r n; echo own | { wc -l; }; }", "1\n"),
        (
            "SRC | { while read -r q; do echo \"loop:$q\"; done </dev/null; echo --; while read -r r; do echo \"rest:$r\"; done; }",
            "--\nrest:1\nrest:2\nrest:3\nrest:4\n",
        ),
        (
            "SRC | while read -r p; do while read -r q; do echo \"$p$q\"; done < /G; done",
            "1a\n1b\n2a\n2b\n3a\n3b\n4a\n4b\n",
        ),
        (
            "SRC | while read -r p; do while read -r q; do echo \"$p$q\"; done <<EOF\nx\nEOF\ndone",
            "1x\n2x\n3x\n4x\n",
        ),
        (
            "SRC | while read -r p; do printf 'x\\n' | while read -r q; do echo \"$p$q\"; done; done",
            "1x\n2x\n3x\n4x\n",
        ),
        (
            "f() { while read -r q; do echo \"f:$q\"; done; }; SRC | { f < /G; echo --; while read -r r; do echo \"rest:$r\"; done; }",
            "f:a\nf:b\n--\nrest:1\nrest:2\nrest:3\nrest:4\n",
        ),
        (
            "SRC | { wc -l < /G; read -r x; echo \"next:$x\"; }",
            "2\nnext:1\n",
        ),
    ])
    .await;
}

// #3145: `builtin read` and `command read` are `read`.
#[tokio::test]
async fn wrapped_read_consumes_like_read() {
    check_sources(&[
        (
            "SRC | { builtin read -r a; builtin read -r b; command read -r c; echo \"$a $b $c\"; }",
            "1 2 3\n",
        ),
        (
            "SRC | while builtin read -r n; do echo \"got $n\"; done",
            "got 1\ngot 2\ngot 3\ngot 4\n",
        ),
        (
            "SRC | while command -p read -r n; do echo \"got $n\"; done",
            "got 1\ngot 2\ngot 3\ngot 4\n",
        ),
        (
            "SRC | { builtin -- read -r a; read -r b; echo \"$a $b\"; }",
            "1 2\n",
        ),
    ])
    .await;
    check(&[(
        "while builtin read -r n; do echo \"got $n\"; done < <(printf '1\\n2\\n')",
        "got 1\ngot 2\n",
    )])
    .await;
}

// #3144: every `read` takes one record in O(record), and the commands of
// the loop body are not charged for the whole rest of the input. Before the
// fix each `echo` cost the remaining input against the aggregate-input
// budget, so this loop over 20,000 lines exhausted a 64 MiB budget.
#[tokio::test]
async fn while_read_over_buffered_input_is_linear() {
    let n = 20_000;
    let limits = ExecutionLimits::new()
        .max_commands(1_000_000)
        .max_loop_iterations(1_000_000)
        .max_total_loop_iterations(1_000_000)
        .max_aggregate_input_bytes(64 * 1024 * 1024)
        // Linearity is asserted by the input budget above, not the clock.
        // ~7 s native is past the 30 s default under nightly ASan (~15x).
        .timeout(std::time::Duration::from_secs(600));
    for script in [
        format!(
            "seq 1 {n} > /f; c=0; while read -r x; do echo \"$x\" >/dev/null; c=$((c+1)); done < /f; echo $c"
        ),
        format!(
            "c=0; while read -r x; do date >/dev/null; c=$((c+1)); done < <(seq 1 {n}); echo $c"
        ),
        format!(
            "seq 1 {n} | {{ c=0; while read -r x; do wc -l /dev/null >/dev/null; c=$((c+1)); done; echo $c; }}"
        ),
    ] {
        let mut bash = Bash::builder()
            .limits(limits.clone())
            .session_limits(bashkit::SessionLimits::unlimited())
            .build();
        let result = bash.exec(&script).await.unwrap();
        assert_eq!(
            result.stdout,
            format!("{n}\n"),
            "{script}: {:?}",
            result.stderr
        );
    }
}

// #3143: collected output is not cut at `max_stdout_bytes`.
#[tokio::test]
async fn collected_output_is_not_cut_at_the_result_limit() {
    let full = SIZE.to_string();
    let cases = [
        ("gen > /out; wc -c < /out", full.clone()),
        ("{ gen; } > /out; wc -c < /out", full.clone()),
        ("( gen ) > /out; wc -c < /out", full.clone()),
        ("f() { gen; }; f > /out; wc -c < /out", full.clone()),
        (
            "for i in 1; do gen; done > /out; wc -c < /out",
            full.clone(),
        ),
        ("if true; then gen; fi > /out; wc -c < /out", full.clone()),
        ("{ gen; } >> /out; wc -c < /out", full.clone()),
        ("{ generr; } 2> /out; wc -c < /out", full.clone()),
        ("{ gen; } 2>/dev/null | wc -c", full.clone()),
        ("eval gen > /out; wc -c < /out", full.clone()),
        ("bash -c gen > /out; wc -c < /out", full.clone()),
        ("x=$(gen); echo $((${#x} + 1))", full.clone()),
        ("wc -c < <(gen)", full.clone()),
        (
            "gen > /big; eval 'cat /big' > /out; wc -c < /out",
            full.clone(),
        ),
        (
            "gen > /big; bash -c 'cat /big' > /out; wc -c < /out",
            full.clone(),
        ),
        (
            "gen > /big; echo 'cat /big' > /s.sh; . /s.sh > /out; wc -c < /out",
            full.clone(),
        ),
    ];
    for (script, expected) in cases {
        let mut bash = shell();
        let result = bash.exec(script).await.unwrap();
        assert_eq!(result.stdout.text_lossy().trim(), expected, "{script}");
        assert_eq!(result.exit_code, 0, "{script}: {:?}", result.stderr);
        assert!(!result.stdout_truncated, "{script}");
    }

    // The final result is still capped, and says so.
    let mut bash = shell();
    let result = bash.exec("gen").await.unwrap();
    assert_eq!(result.stdout.len(), 1_048_576);
    assert!(result.stdout_truncated);
    let result = bash.exec("{ gen; }").await.unwrap();
    assert_eq!(result.stdout.len(), 1_048_576);
    assert!(result.stdout_truncated);
}

// Collected output stays bounded: past the live-memory budget it is an
// error, not a silently shortened file.
#[tokio::test]
async fn collected_output_past_the_memory_budget_is_an_error() {
    let mut bash = Bash::builder()
        .command("gen", Gen { stderr: false })
        .limits(ExecutionLimits::new().max_live_intermediate_bytes(1024 * 1024))
        .build();
    let outcome = bash.exec("{ gen; } > /out; echo done").await;
    match outcome {
        Err(error) => assert!(error.to_string().contains("live"), "{error}"),
        Ok(result) => panic!(
            "expected a limit error, got exit {} stdout {:?}",
            result.exit_code,
            result.stdout.text_lossy()
        ),
    }
}
