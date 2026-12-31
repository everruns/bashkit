//! What a [`Command`] learns from the shell, and commands that run others.

use std::time::UNIX_EPOCH;

use bashkit::{
    Bash, BuiltinContext, Command, CommandContext, CommandInput, CommandStatus, ExecResult,
    ExecutionPlan, PlanDriver, PlanStep, Result, SubCommand, async_trait,
};

/// Prints its clock and home. With arguments it runs them as a command, with
/// its own input reversed on `$REV`.
struct Probe;

struct RunIt {
    input: CommandInput,
    words: Vec<String>,
    asked: bool,
}

#[async_trait]
impl PlanDriver for RunIt {
    async fn next(&mut self, last: Option<ExecResult>) -> Result<PlanStep> {
        if self.asked {
            let last = last.expect("a result after a command");
            let text = format!("[{}]", last.stdout.trim_end());
            return Ok(PlanStep::Done(ExecResult::with_code(text, last.exit_code)));
        }
        self.asked = true;
        let mut text = Vec::new();
        while let Some(chunk) = self.input.read_chunk().await? {
            text.extend(chunk);
        }
        text.reverse();
        let mut args = self.words.split_off(1);
        args.push(String::from_utf8_lossy(&text).into_owned());
        let command = SubCommand {
            name: self.words.remove(0),
            args,
            stdin: None,
            assignments: Vec::new(),
        };
        Ok(PlanStep::Capture { command, cwd: None })
    }
}

#[async_trait]
impl Command for Probe {
    async fn execution_plan(&self, ctx: &BuiltinContext<'_>) -> Result<Option<ExecutionPlan>> {
        if ctx.args.is_empty() {
            return Ok(None);
        }
        Ok(Some(ExecutionPlan::Driver(Box::new(RunIt {
            input: CommandInput::of(ctx)?,
            words: ctx.args.to_vec(),
            asked: false,
        }))))
    }

    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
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
async fn a_plan_runs_commands_of_the_shell() {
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

/// The driver keeps to the limits of the call that it is part of.
#[tokio::test]
async fn a_plan_that_runs_itself_ends_at_a_limit() {
    let script = "f() { probe f < /dev/null; }; f";
    let out = shell().exec(script).await;
    assert!(out.map_or(true, |out| out.exit_code != 0));
}
