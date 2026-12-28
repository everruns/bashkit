//! Record the demo of docs/llm-command.md: types each line of `demo.txt`, runs
//! it against real models and writes an asciicast v2 file with real timing.
//!
//! ```text
//! cargo run --example record -- ../../site/public/casts/llm-command.cast
//! ```
//!
//! Needs the keys of Anthropic, OpenAI and Gemini in the environment.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bashkit::Bash;
use bashkit_llm::{Llm, drivers};

#[path = "common/cast.rs"]
mod cast;
use cast::Recording;

const SIZE: (u16, u16) = (92, 24);
const READING_TIME: Duration = Duration::from_millis(2000);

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
    let recording = Arc::new(Mutex::new(Recording::start()));
    let write = |bytes: &[u8]| recording.lock().unwrap().write(bytes);

    write(b"$ ");
    for line in include_str!("demo.txt").lines() {
        recording.lock().unwrap().type_line(line);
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
        recording.lock().unwrap().skip(READING_TIME);
    }
    write(b"");

    let recording = recording.lock().unwrap();
    recording.save(path.as_ref(), "llm in a bashkit shell", SIZE)?;
    Ok(())
}
