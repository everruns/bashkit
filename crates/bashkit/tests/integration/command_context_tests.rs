//! What a [`Command`] learns from the shell, and commands that run others.

use std::time::UNIX_EPOCH;

use bashkit::{Bash, Command, CommandContext, CommandStatus, Result, SubCommand, async_trait};

/// Prints its clock and home. With arguments it runs them as a command, with
/// its own input reversed on `$REV`.
struct Probe;

#[async_trait]
impl Command for Probe {
    fn runs_commands(&self, args: &[String]) -> bool {
        !args.is_empty()
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
        let Some(shell) = ctx.shell() else {
            return about(&ctx).await;
        };
        let mut text = Vec::new();
        while let Some(chunk) = ctx.stdin.read_chunk().await? {
            text.extend(chunk);
        }
        text.reverse();
        let mut args = ctx.args[1..].to_vec();
        args.push(String::from_utf8_lossy(&text).into_owned());
        let command = SubCommand {
            name: ctx.args[0].clone(),
            args,
            stdin: None,
            assignments: Vec::new(),
        };
        let done = shell.capture(command, None).await?;
        let text = format!("[{}]", done.stdout.trim_end());
        ctx.stdout.write_all(text.as_bytes()).await?;
        Ok(CommandStatus::with_code(done.exit_code))
    }
}

async fn about(ctx: &CommandContext<'_>) -> Result<CommandStatus> {
    let time = ctx.now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let text = format!(
        "{} {} {}\n",
        time.as_secs(),
        ctx.home().unwrap_or("-"),
        ctx.env.get("HOME").map_or("-", |_| "exported")
    );
    ctx.stdout.write_all(text.as_bytes()).await?;
    Ok(CommandStatus::success())
}

fn shell() -> Bash {
    let builder = Bash::builder().command("probe", Probe);
    builder.fixed_epoch(1_700_000_000).build()
}

#[tokio::test]
async fn clock_and_home_are_those_of_the_script() {
    let script = "HOME=/h; probe; export HOME; probe; HOME=/x probe; unset HOME; probe";
    let out = shell().exec(script).await.unwrap();
    let t = 1_700_000_000;
    assert_eq!(
        out.stdout,
        format!("{t} /h -\n{t} /h exported\n{t} /x exported\n{t} - -\n")
    );
}

/// TM-INF-018: without a fixed time it is the shell's clock, the same that
/// `date` shows.
#[tokio::test]
async fn clock_agrees_with_date() {
    let mut bash = Bash::builder().command("probe", Probe).build();
    let out = bash.exec("a=$(date +%s); probe").await.unwrap();
    let out2 = bash.exec("date +%s").await.unwrap();
    let time = |s: &str| s.split(' ').next().unwrap().trim().parse::<i64>().unwrap();
    assert!((time(&out2.stdout) - time(&out.stdout)).abs() <= 5);
}

#[tokio::test]
async fn a_command_runs_commands_of_the_shell() {
    let cases = [
        // Functions of the script, its input from a pipe and from a file.
        (
            "f() { echo \"$1-$2\"; }; printf abc | probe f x",
            "[x-cba]",
            0,
        ),
        ("printf 12 > /tmp/i; probe echo < /tmp/i", "[21]", 0),
        ("probe false < /dev/null", "[]", 1),
        ("probe nosuch < /dev/null 2>/dev/null", "[]", 127),
        // Below another plan, and in a substitution.
        ("printf ab | probe eval echo | cat", "[ba]", 0),
        ("x=$(printf ab | probe echo); echo \"<$x>\"", "<[ba]>\n", 0),
    ];
    for (script, want, code) in cases {
        let out = shell().exec(script).await.unwrap();
        assert_eq!((&*out.stdout, out.exit_code), (want, code), "{script}");
    }
}

/// What it starts counts for the call that it is part of.
#[tokio::test]
async fn a_command_that_runs_itself_ends_at_a_limit() {
    let script = "f() { probe f < /dev/null; }; f";
    let out = shell().exec(script).await;
    assert!(out.map_or(true, |out| out.exit_code != 0));
}
