//! Chat with BISCUIT, an agent that is one bash loop (`agent.sh`) in a bashkit
//! shell with the `llm` command and two MCP servers mounted as files.
//!
//! ```text
//! OPENAI_API_KEY=... cargo run
//! ```
//!
//! Without a key, scripted replies stand in for the model. See README.md.

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bashkit::{Bash, Command, CommandContext, CommandStatus, ExecutionLimits, async_trait};
use bashkit_llm::{Llm, LlmLimits, Provider, drivers};
use everruns_llmsim::{LlmSimConfig, LlmSimDriver};
use tokio::io::{AsyncBufReadExt, BufReader, Lines, Stdin, stdin};

#[path = "../../../contrib/llm/examples/common/cast.rs"]
mod cast;
mod ship;

/// What the captain says in the recording and in an offline run.
const DEMO: [&str; 2] = [
    "Morning! I need coffee. And what was that knocking last night?",
    "Ha! Give our guest a disco.",
];
const READING_TIME: Duration = Duration::from_millis(2500);
const READING_TIME_PER_BYTE: Duration = Duration::from_millis(9);

/// The captain's keyboard.
enum Keyboard {
    Human(Lines<BufReader<Stdin>>),
    Demo(std::array::IntoIter<&'static str, 2>),
}

type Recording = Arc<Mutex<cast::Recording>>;

/// The `ask` command: the only way from the script to the keyboard.
struct Ask {
    keyboard: tokio::sync::Mutex<Keyboard>,
    recording: Recording,
}

#[async_trait]
impl Command for Ask {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        // What the script printed is delivered while this command waits. Let it
        // come out before the prompt.
        tokio::time::sleep(Duration::from_millis(20)).await;
        show(&self.recording, b"\n\x1b[1;32mcaptain>\x1b[0m ");
        let line = match &mut *self.keyboard.lock().await {
            Keyboard::Human(lines) => lines.next_line().await?,
            Keyboard::Demo(lines) => lines.next().map(|line| {
                let mut recording = self.recording.lock().unwrap();
                recording.skip(READING_TIME);
                recording.type_line(line);
                println!("{line}");
                line.to_string()
            }),
        };
        let Some(line) = line else {
            return Ok(CommandStatus::with_code(1));
        };
        ctx.stdout.write_all(format!("{line}\n").as_bytes()).await?;
        Ok(CommandStatus::success())
    }
}

/// Write to the terminal and to the recording.
fn show(recording: &Recording, bytes: &[u8]) {
    let mut out = std::io::stdout();
    // A closed terminal ends the chat at the next question.
    let _ = out.write_all(bytes).and_then(|()| out.flush());
    recording.lock().unwrap().write(bytes);
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // `--record OUT.cast` plays the demo and records it.
    let mut args = std::env::args().skip(1);
    let record: Option<PathBuf> = match args.next().as_deref() {
        None => None,
        Some("--record") => Some(args.next().ok_or("usage: --record OUT.cast")?.into()),
        Some(other) => return Err(format!("unknown argument: {other}").into()),
    };

    let from_env = [
        drivers::openai::from_env("openai"),
        drivers::anthropic::from_env("anthropic"),
        drivers::gemini::from_env("gemini"),
        drivers::openrouter::from_env("openrouter"),
    ];
    // An error here means that the provider's key is not set.
    let mut providers: Vec<_> = from_env.into_iter().flatten().collect();
    let offline = providers.is_empty();
    let mut llm = Llm::builder().limits(LlmLimits::default().max_calls(Some(200)));
    if offline {
        println!("No API key found: this is a scripted demo.");
        let replies: Vec<serde_json::Value> = serde_json::from_str(include_str!("offline.json"))?;
        let replies = replies.iter().map(ToString::to_string).collect();
        let driver = LlmSimDriver::new(LlmSimConfig::sequence(replies));
        providers.push(Provider::new("llmsim", driver));
        llm = llm.default_model("llmsim-default");
    }
    for provider in providers {
        llm = llm.provider(provider);
    }

    let recording: Recording = Arc::new(Mutex::new(cast::Recording::start()));
    let keyboard = if offline || record.is_some() {
        Keyboard::Demo(DEMO.into_iter())
    } else {
        Keyboard::Human(BufReader::new(stdin()).lines())
    };
    let ask = Ask {
        keyboard: keyboard.into(),
        recording: recording.clone(),
    };
    let mut shell = Bash::builder()
        .command("llm", llm.build()?)
        .command("ask", ask)
        .mcp_mount("/mcp", ship::mount())
        // The whole chat is one script, so it may take as long as the captain likes.
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(24 * 3600)));
    if let Ok(model) = std::env::var("LLM_MODEL") {
        shell = shell.env("LLM_MODEL", model);
    }

    let sink = |recording: &Recording| {
        let recording = recording.clone();
        move |bytes: Vec<u8>| {
            show(&recording, &bytes);
            // Time to read it, in the recording only.
            let time = READING_TIME_PER_BYTE * bytes.len() as u32;
            recording.lock().unwrap().skip(time);
            std::future::ready(Ok(()))
        }
    };
    let result = shell
        .build()
        .execute(include_str!("agent.sh"))
        .stdout_fn(sink(&recording))
        .stderr_fn(sink(&recording))
        .await?;
    if let Some(path) = record {
        let recording = recording.lock().unwrap();
        recording.save(&path, "BISCUIT, an agent in one bash loop", (100, 34))?;
    }
    std::process::exit(result.exit_code);
}
