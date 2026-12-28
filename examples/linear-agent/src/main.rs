//! Chat with BISCUIT, an agent that is one bash loop (`agent.sh`) in a bashkit
//! shell with the `llm` command and Linear's MCP server mounted as files.
//!
//! ```text
//! LINEAR_API_KEY=... OPENAI_API_KEY=... cargo run
//! ```
//!
//! See README.md.

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bashkit::hooks::{HookAction, McpCallEvent};
use bashkit::{
    Bash, Command, CommandContext, CommandStatus, Credential, ExecutionLimits, McpLimits, McpMount,
    McpServer, NetworkAllowlist, async_trait,
};
use bashkit_llm::{Llm, LlmLimits, drivers};

#[path = "../../../contrib/llm/examples/common/cast.rs"]
mod cast;

const LINEAR: &str = "https://mcp.linear.app";

const READING_TIME: Duration = Duration::from_millis(2500);
const READING_TIME_PER_BYTE: Duration = Duration::from_millis(9);

/// The captain's terminal, with a recording of it.
struct Terminal(Mutex<cast::Recording>);

impl Terminal {
    /// Write to the screen and to the recording.
    fn show(&self, bytes: &[u8]) {
        let mut out = std::io::stdout();
        // A closed terminal ends the chat at the next question.
        let _ = out.write_all(bytes).and_then(|()| out.flush());
        self.0.lock().unwrap().write(bytes);
    }

    /// Ask for a line; `None` at the end of the input. The recording shows
    /// steady typing in place of the real wait.
    fn ask(&self, prompt: &str) -> std::io::Result<Option<String>> {
        self.show(prompt.as_bytes());
        let asked = Instant::now();
        let mut line = String::new();
        let read = tokio::task::block_in_place(|| std::io::stdin().read_line(&mut line))?;
        if read == 0 {
            return Ok(None);
        }
        let line = line.trim_end().to_owned();
        let mut recording = self.0.lock().unwrap();
        recording.leave_out(asked.elapsed());
        recording.skip(READING_TIME);
        recording.type_line(&line);
        Ok(Some(line))
    }

    /// Ask before a call that changes something in Linear. The script cannot
    /// go around this: it runs in the host, below the shell.
    fn approve(&self, call: McpCallEvent) -> HookAction<McpCallEvent> {
        if only_reads(&call.tool) {
            return HookAction::Continue(call);
        }
        let arguments = serde_json::Value::Object(call.arguments.clone()).to_string();
        let prompt = format!("\x1b[1;35m  allow {}?\x1b[0m {arguments} [y/N] ", call.tool);
        match self.ask(&prompt) {
            Ok(Some(answer)) if answer.eq_ignore_ascii_case("y") => HookAction::Continue(call),
            _ => HookAction::Cancel("the captain said no".into()),
        }
    }
}

/// Whether a tool of Linear only reads. Everything unknown needs approval.
fn only_reads(tool: &str) -> bool {
    [
        "Aggregate",
        "Check",
        "Describe",
        "Extract",
        "Get",
        "List",
        "Query",
        "Read",
        "Retrieve",
        "Search",
        "Suggest",
        "View",
    ]
    .iter()
    .any(|verb| tool.starts_with(verb))
}

/// The `ask` command: the only way from the script to the keyboard.
struct Ask(Arc<Terminal>);

#[async_trait]
impl Command for Ask {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        // What the script printed is delivered while this command waits. Let it
        // come out before the prompt.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let Some(line) = self.0.ask("\n\x1b[1;32mcaptain>\x1b[0m ")? else {
            return Ok(CommandStatus::with_code(1));
        };
        ctx.stdout.write_all(format!("{line}\n").as_bytes()).await?;
        Ok(CommandStatus::success())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // `--record OUT.cast` also writes a recording of the chat.
    let mut args = std::env::args().skip(1);
    let record: Option<PathBuf> = match args.next().as_deref() {
        None => None,
        Some("--record") => Some(args.next().ok_or("usage: --record OUT.cast")?.into()),
        Some(other) => return Err(format!("unknown argument: {other}").into()),
    };
    let key = std::env::var("LINEAR_API_KEY")
        .map_err(|_| "set LINEAR_API_KEY: Linear > Settings > Security & access > API keys")?;

    let from_env = [
        drivers::openai::from_env("openai"),
        drivers::anthropic::from_env("anthropic"),
        drivers::gemini::from_env("gemini"),
        drivers::openrouter::from_env("openrouter"),
    ];
    // An error here means that the provider's key is not set.
    let mut llm = Llm::builder().limits(LlmLimits::default().max_calls(Some(200)));
    for provider in from_env.into_iter().flatten() {
        llm = llm.provider(provider);
    }

    let terminal = Arc::new(Terminal(Mutex::new(cast::Recording::start())));
    let gate = terminal.clone();

    let linear = McpServer::http("linear", format!("{LINEAR}/mcp"));
    let limits = McpLimits {
        tool_timeout: Duration::from_secs(30),
        ..McpLimits::default()
    };
    let mut shell = Bash::builder()
        .command("llm", llm.build()?)
        .command("ask", Ask(terminal.clone()))
        .mcp_mount("/mcp", McpMount::single(linear).limits(limits))
        // Linear is the only host that the shell can reach, and the key is added
        // to requests below the shell: scripts never see it.
        .network(NetworkAllowlist::new().allow(LINEAR))
        .credential(LINEAR, Credential::bearer(key))
        .before_mcp_call(Box::new(move |call| gate.approve(call)))
        // The whole chat is one script, so it may take as long as the captain likes.
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(24 * 3600)));
    if let Ok(model) = std::env::var("LLM_MODEL") {
        shell = shell.env("LLM_MODEL", model);
    }

    let sink = || {
        let terminal = terminal.clone();
        move |bytes: Vec<u8>| {
            terminal.show(&bytes);
            // Time to read it, in the recording only.
            let time = READING_TIME_PER_BYTE * bytes.len() as u32;
            terminal.0.lock().unwrap().skip(time);
            std::future::ready(Ok(()))
        }
    };
    let result = shell
        .build()
        .execute(include_str!("agent.sh"))
        .stdout_fn(sink())
        .stderr_fn(sink())
        .await?;
    if let Some(path) = record {
        let recording = terminal.0.lock().unwrap();
        recording.save(&path, "BISCUIT works in Linear", (100, 34))?;
    }
    std::process::exit(result.exit_code);
}

#[cfg(test)]
mod tests {
    use super::only_reads;

    #[test]
    fn changes_need_approval() {
        assert!(only_reads("ListIssues"));
        assert!(only_reads("SearchDocumentation"));
        for tool in ["CreateIssue", "DeleteIssue", "PostComment", "BrandNewTool"] {
            assert!(!only_reads(tool), "{tool}");
        }
    }
}
