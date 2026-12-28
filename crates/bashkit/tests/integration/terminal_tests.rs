//! End-to-end tests for the in-process terminal (`terminal` feature):
//! drive a session the way an agent would (send keys, wait for idle, read the
//! screen as text) and edit a file with `vi`.

use bashkit::hooks::{HookAction, ToolResult};
use bashkit::terminal::{Terminal, TerminalSize, TerminalStatus};
use bashkit::{
    Bash, BashBuilder, Command, CommandContext, CommandStatus, ExecutionLimits, FileSystem,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

async fn step(term: &mut Terminal, keys: &str) -> String {
    term.send(keys);
    assert_eq!(term.run_until_idle().await, TerminalStatus::Idle);
    term.screen_text()
}

#[tokio::test]
async fn agent_edits_config_with_vi_and_reads_result() {
    let mut term = Terminal::with_size(Bash::builder(), TerminalSize::new(12, 60));
    term.run_until_idle().await;
    step(
        &mut term,
        "mkdir -p /app && printf 'port=80\\nhost=localhost\\n' > /app/conf\r",
    )
    .await;

    let screen = step(&mut term, "vi /app/conf\r").await;
    assert!(term.is_alternate_screen());
    assert!(screen.starts_with("port=80\nhost=localhost\n~"), "{screen}");

    // Change 80 -> 8080 on line 1, append a line at the end, save.
    let screen = step(&mut term, ":s/80/8080/\rGodebug=true\x1b").await;
    assert!(screen.contains("port=8080"), "{screen}");
    assert!(screen.contains("debug=true"), "{screen}");
    let screen = step(&mut term, ":wq\r").await;
    assert!(!term.is_alternate_screen());
    assert!(screen.ends_with("$ vi /app/conf\n$"), "{screen}");

    let fs: Arc<dyn FileSystem> = term.fs();
    let saved = fs.read_file(Path::new("/app/conf")).await.unwrap();
    assert_eq!(saved, b"port=8080\nhost=localhost\ndebug=true\n");

    let screen = step(&mut term, "grep -c = /app/conf\r").await;
    assert!(screen.ends_with("\n3\n$"), "{screen}");

    term.send("exit\r");
    assert_eq!(term.run_until_idle().await, TerminalStatus::Exited(0));
}

#[tokio::test]
async fn raw_output_stream_replays_to_same_screen() {
    // A host renderer fed `take_output()` sees exactly what the screen model saw.
    let mut term = Terminal::new(Bash::builder());
    term.run_until_idle().await;
    step(&mut term, "echo one; echo two\r").await;
    let raw = term.take_output();
    let text = String::from_utf8(raw).unwrap();
    assert!(text.contains("one\r\ntwo\r\n"), "{text:?}");
}

#[tokio::test]
async fn resize_redraws_vi() {
    let mut term = Terminal::with_size(Bash::builder(), TerminalSize::new(10, 40));
    term.run_until_idle().await;
    let body: String = (1..=30).map(|i| format!("l{i}\n")).collect();
    term.fs()
        .write_file(Path::new("/tmp/r.txt"), body.as_bytes())
        .await
        .unwrap();
    let screen = step(&mut term, "vi /tmp/r.txt\r").await;
    assert_eq!(screen.lines().count(), 10, "{screen}");
    term.resize(TerminalSize::new(20, 40));
    term.run_until_idle().await;
    let screen = term.screen_text();
    assert!(screen.contains("l19"), "{screen}");
    step(&mut term, ":q\r").await;
}

#[tokio::test]
async fn dropping_terminal_mid_edit_is_clean() {
    let mut term = Terminal::new(Bash::builder());
    term.run_until_idle().await;
    step(&mut term, "vi /tmp/x\r").await;
    step(&mut term, "iunsaved").await;
    drop(term);
}

/// Writes its arguments one by one: `WAIT` waits for the next `go`, `2:x` goes
/// to stderr, `hex:c3` is one byte.
struct Paced(Arc<tokio::sync::Notify>);

#[async_trait::async_trait]
impl Command for Paced {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        for arg in ctx.args {
            if arg == "WAIT" {
                self.0.notified().await;
            } else if let Some(hex) = arg.strip_prefix("hex:") {
                let byte = u8::from_str_radix(hex, 16).unwrap();
                ctx.stdout.write_all(&[byte]).await?;
            } else if let Some(text) = arg.strip_prefix("2:") {
                ctx.stderr.write_all(text.as_bytes()).await?;
            } else {
                ctx.stdout.write_all(arg.as_bytes()).await?;
            }
        }
        Ok(CommandStatus::success())
    }
}

fn paced(builder: BashBuilder) -> (Terminal, Arc<tokio::sync::Notify>) {
    let go = Arc::new(tokio::sync::Notify::new());
    let term = Terminal::new(builder.command("paced", Paced(Arc::clone(&go))));
    (term, go)
}

/// Run the session until its output ends in `until`, `\r` left out. The
/// command must still be at work then.
async fn busy(term: &mut Terminal, until: &str) -> String {
    let mut seen = String::new();
    for _ in 0..200 {
        let ran = tokio::time::timeout(Duration::from_millis(25), term.run_until_idle()).await;
        seen += &String::from_utf8_lossy(&term.take_output()).replace('\r', "");
        assert!(ran.is_err(), "the command ended: {seen}");
        if seen.ends_with(until) {
            break;
        }
    }
    seen
}

// Issue 3266: the output of a live command appeared only when it ended.
#[tokio::test]
async fn live_output_shows_while_the_command_runs() {
    for line in [
        "paced one WAIT two",
        "for i in 1; do paced one WAIT two; done",
        "f() { paced one WAIT two; }; f",
        "bash -c 'paced one WAIT two'",
        "paced 2:one WAIT 2:two",
        "paced 2:one WAIT 2:two 2>&1",
        "paced one WAIT two | cat",
        "echo x | paced one WAIT two",
    ] {
        let (mut term, go) = paced(Bash::builder());
        term.run_until_idle().await;
        term.take_output();
        term.send(format!("{line}\r"));
        let expected = format!("{line}\none");
        assert_eq!(busy(&mut term, &expected).await, expected, "{line}");
        go.notify_one();
        assert_eq!(term.run_until_idle().await, TerminalStatus::Idle);
        let rest = String::from_utf8(term.take_output()).unwrap();
        assert_eq!(rest, "two$ ", "{line}");
        let record = term.take_transcript().pop().unwrap();
        assert_eq!(record.output, "onetwo", "{line}");
        assert_eq!(record.exit_code, 0, "{line}");
    }
}

#[tokio::test]
async fn output_that_goes_elsewhere_does_not_show() {
    let (mut term, _) = paced(Bash::builder());
    term.run_until_idle().await;
    for (line, output) in [
        ("paced one > /tmp/f", ""),
        ("x=$(paced one)", ""),
        ("paced one 2:err > /dev/null", "err"),
        ("paced one | tr a-z A-Z", "ONE"),
        ("cat /tmp/f; echo $x", "oneone\n"),
        // Both streams, in the order written.
        ("paced a 2:b c 2:d", "abcd"),
        (
            "paced a; ls /nope; paced b",
            "als: cannot access '/nope': No such file or directory\nb",
        ),
    ] {
        step(&mut term, &format!("{line}\r")).await;
        assert_eq!(term.take_transcript()[0].output, output, "{line}");
    }
}

#[tokio::test]
async fn a_character_written_in_two_parts_is_whole() {
    let (mut term, _) = paced(Bash::builder());
    term.run_until_idle().await;
    let screen = step(&mut term, "paced hex:c3 hex:a9 hex:0a\r").await;
    assert!(screen.contains("\né\n"), "{screen}");
    assert_eq!(term.take_transcript()[0].output, "é\n");
}

#[tokio::test]
async fn a_long_record_ends_at_a_whole_character() {
    let mut term = Terminal::new(Bash::builder());
    term.run_until_idle().await;
    for lead in ["", "a", "ab", "abc"] {
        let line = format!("printf '{lead}'; printf '€%.0s' {{1..30000}}\r");
        step(&mut term, &line).await;
        let record = term.take_transcript().pop().unwrap();
        assert!(record.output_truncated);
        let chars = (64 * 1024 - lead.len()) / 3;
        assert!(
            record.output == format!("{lead}{}", "€".repeat(chars)),
            "{lead}"
        );
    }
}

#[tokio::test]
async fn ctrl_c_stops_a_live_command_and_keeps_what_it_wrote() {
    let (mut term, _) = paced(Bash::builder());
    term.run_until_idle().await;
    term.send("paced one WAIT two\r");
    busy(&mut term, "\none").await;
    step(&mut term, "\x03").await;
    let record = term.take_transcript().pop().unwrap();
    assert_eq!((record.output.as_str(), record.exit_code), ("one", 130));
    let screen = step(&mut term, "echo $?\r").await;
    assert!(screen.ends_with("\n130\n$"), "{screen}");
}

// A command that never waits must still let the host run.
#[tokio::test]
async fn ctrl_c_reaches_a_command_that_writes_without_a_pause() {
    for line in [
        "while :; do echo y; done",
        "while :; do printf 'y\\n%4000s\\n'; done",
    ] {
        let limits = ExecutionLimits::new()
            .max_commands(usize::MAX)
            .max_loop_iterations(usize::MAX)
            .max_total_loop_iterations(usize::MAX);
        let mut term = Terminal::new(Bash::builder().limits(limits));
        term.run_until_idle().await;
        term.send(format!("{line}\r"));
        let mut seen = String::new();
        while !seen.contains("\r\ny\r\n") {
            let ran = tokio::time::timeout(Duration::from_millis(25), term.run_until_idle()).await;
            assert!(ran.is_err(), "{line}");
            seen += &String::from_utf8_lossy(&term.take_output());
        }
        step(&mut term, "\x03").await;
        assert_eq!(term.take_transcript()[0].exit_code, 130, "{line}");
    }
}

#[tokio::test]
async fn output_and_typed_answers_keep_their_order() {
    let mut term = Terminal::new(Bash::builder());
    term.run_until_idle().await;
    term.take_output();
    // The answer waits in the queue before the question is asked.
    let screen = step(&mut term, "printf 'Name? '; read x; echo \"hi $x\"\rBo\r").await;
    assert!(screen.ends_with("\nName? Bo\nhi Bo\n$"), "{screen}");
}

// Waiting for a typed answer is not run time (TM-DOS-120).
#[tokio::test]
async fn an_answer_may_take_longer_than_the_timeout() {
    let limits = ExecutionLimits::new().timeout(Duration::from_millis(1000));
    let (mut term, _) = paced(Bash::builder().limits(limits));
    term.run_until_idle().await;
    // `jq` has a deadline of its own; not every build has `jq`.
    let last = if cfg!(feature = "jq") {
        "jq -n 1"
    } else {
        "echo 1"
    };
    let screen = step(
        &mut term,
        &format!("paced 'Name? '; read x; paced \"hi $x\"; {last}\r"),
    )
    .await;
    assert!(screen.ends_with("\nName?"), "{screen}");
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let screen = step(&mut term, "Bo\r").await;
    assert!(screen.ends_with("\nName? Bo\nhi Bo1\n$"), "{screen}");

    term.send("paced one WAIT two\r");
    term.run_until_idle().await;
    let record = term.take_transcript().pop().unwrap();
    assert!(record.output.starts_with("onebash: "), "{record:?}");
    assert_ne!(record.exit_code, 0);
}

#[tokio::test]
async fn output_limits_apply_to_each_stream() {
    let limits = ExecutionLimits::new()
        .max_stdout_bytes(10)
        .max_stderr_bytes(5);
    let (mut term, _) = paced(Bash::builder().limits(limits));
    term.run_until_idle().await;
    step(&mut term, "paced 123456 2:abc 789xyz 2:defg; echo no\r").await;
    let record = term.take_transcript().pop().unwrap();
    assert_eq!(record.output, "123456abc789xde");
    assert!(record.output_truncated);
    // The shell's own message still fits in the record.
    step(&mut term, "echo 1234567890123; ${x?gone}; )\r").await;
    let record = term.take_transcript().pop().unwrap();
    assert!(record.output.contains("bash: "), "{record:?}");
    // The next line starts afresh.
    step(&mut term, "echo yes\r").await;
    let record = term.take_transcript().pop().unwrap();
    assert_eq!(
        (record.output.as_str(), record.output_truncated),
        ("yes\n", false)
    );
}

// A hook that changes output must see all of it before anyone else does.
#[tokio::test]
async fn an_after_tool_hook_gets_the_output_first() {
    let builder = Bash::builder().after_tool(Box::new(|mut event: ToolResult| {
        event.stdout = event.stdout.replace("secret", "***");
        HookAction::Continue(event)
    }));
    let (mut term, go) = paced(builder);
    term.run_until_idle().await;
    term.take_output();
    term.send("paced secret WAIT ' end'\r");
    assert_eq!(busy(&mut term, "\n").await, "paced secret WAIT ' end'\n");
    go.notify_one();
    term.run_until_idle().await;
    assert_eq!(term.take_transcript()[0].output, "*** end");
    assert!(!String::from_utf8_lossy(&term.take_output()).contains("secret"));
}

// `man` and `watch` read what their commands print; none of it may show.
#[tokio::test]
async fn output_read_by_a_command_does_not_show() {
    let mut term = Terminal::new(Bash::builder());
    term.run_until_idle().await;
    step(&mut term, "man nosuch\r").await;
    let record = term.take_transcript().pop().unwrap();
    assert_eq!(record.output, "No manual entry for nosuch\n");
    let screen = step(&mut term, "man sort\r").await;
    assert!(term.is_alternate_screen());
    assert!(screen.starts_with("SORT(1)\n\nUsage: sort"), "{screen}");
    step(&mut term, "q").await;
    assert_eq!(term.take_transcript()[0].output, "");
    step(
        &mut term,
        "watch -g -n 0.1 'echo x >> /tmp/n; wc -l < /tmp/n; echo e >&2'\r",
    )
    .await;
    assert_eq!(term.take_transcript()[0].output, "");
}
