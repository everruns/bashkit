//! Record the demo of docs/llm-command.md: types each line of `demo.txt`, runs
//! it against real models and writes an asciicast v2 file with real timing.
//!
//! ```text
//! cargo run --example record -- ../../site/public/casts/llm-command.cast
//! ```
//!
//! Needs the keys of Anthropic, OpenAI and Gemini in the environment.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bashkit::Bash;
use bashkit_llm::{Llm, drivers};

const COLUMNS: usize = 92;
const ROWS: usize = 24;
const KEY_DELAY: Duration = Duration::from_millis(35);
const READING_TIME: Duration = Duration::from_millis(2000);

struct Recording {
    events: Vec<String>,
    /// Typing and reading time, which nobody waits for while recording.
    skipped: Duration,
    started: Instant,
}

impl Recording {
    fn write(&mut self, bytes: &[u8]) {
        let time = (self.started.elapsed() + self.skipped).as_secs_f64();
        let text = String::from_utf8_lossy(bytes).replace('\n', "\r\n");
        self.events
            .push(serde_json::json!([time, "o", text]).to_string());
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: record OUT.cast")?;
    let llm = Llm::builder()
        .provider(drivers::anthropic::from_env("anthropic")?)
        .provider(drivers::openai::from_env("openai")?)
        .provider(drivers::gemini::from_env("gemini")?)
        .default_model("claude-sonnet-5.6")
        .build()?;
    let mut bash = Bash::builder().command("llm", llm).build();
    let recording = Arc::new(Mutex::new(Recording {
        events: Vec::new(),
        skipped: Duration::ZERO,
        started: Instant::now(),
    }));
    let write = |bytes: &[u8]| recording.lock().unwrap().write(bytes);
    let skip = |time| recording.lock().unwrap().skipped += time;

    write(b"$ ");
    for line in include_str!("demo.txt").lines() {
        for key in line.chars() {
            skip(KEY_DELAY);
            write(key.to_string().as_bytes());
        }
        skip(KEY_DELAY * 8);
        write(b"\n");
        let sink = |recording: &Arc<Mutex<Recording>>| {
            let recording = Arc::clone(recording);
            move |bytes: Vec<u8>| {
                recording.lock().unwrap().write(&bytes);
                std::future::ready(Ok(()))
            }
        };
        bash.execute(line)
            .stdout_fn(sink(&recording))
            .stderr_fn(sink(&recording))
            .await?;
        write(b"$ ");
        skip(READING_TIME);
    }
    write(b"");

    let header = serde_json::json!({
        "version": 2, "width": COLUMNS, "height": ROWS,
        "env": {"TERM": "xterm-256color"}, "title": "llm in a bashkit shell",
    });
    let events = recording.lock().unwrap().events.join("\n");
    std::fs::write(path, format!("{header}\n{events}\n"))?;
    Ok(())
}
