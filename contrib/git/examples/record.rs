//! Record the demo of docs/git.md: types each line of `demo.txt`, runs it and
//! writes an asciicast v2 file with real timing. Needs the internet.
//!
//! ```text
//! cargo run --release -p bashkit-git --example record -- site/public/casts/git.cast
//! ```

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bashkit::{Bash, FsLimits, HttpLimits, NetworkAllowlist};
use bashkit_git::Git;

#[path = "common/curl.rs"]
mod curl;

const SIZE: (u16, u16) = (92, 26);
const KEY: Duration = Duration::from_millis(35);
const READING_TIME: Duration = Duration::from_millis(2000);

struct Recording {
    events: Vec<String>,
    /// Typing and reading time, which nobody waits for while recording.
    skipped: Duration,
    started: Instant,
}

impl Recording {
    fn write(&mut self, text: &str) {
        let time = (self.started.elapsed() + self.skipped).as_secs_f64();
        let text = text.replace('\n', "\r\n");
        self.events
            .push(serde_json::json!([time, "o", text]).to_string());
    }

    fn type_line(&mut self, line: &str) {
        for key in line.chars() {
            self.skipped += KEY;
            self.write(&key.to_string());
        }
        self.skipped += KEY * 8;
        self.write("\n");
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: record OUT.cast")?;
    let mut bash = Bash::builder()
        .command("git", Git::new().author("Agent", "agent@example.com"))
        .network(
            NetworkAllowlist::new()
                .allow("https://github.com/everruns/")
                // Names are looked up by the proxy, if there is one.
                .block_private_ips(false),
        )
        .http_transport(Arc::new(curl::Curl))
        .http_limits(HttpLimits::default().max_response_bytes(100_000_000))
        .filesystem_limits(FsLimits::new().max_file_size(100_000_000))
        .build();
    let recording = Arc::new(Mutex::new(Recording {
        events: Vec::new(),
        skipped: Duration::ZERO,
        started: Instant::now(),
    }));
    let write = |text: &str| recording.lock().unwrap().write(text);

    write("$ ");
    for line in include_str!("demo.txt").lines() {
        recording.lock().unwrap().type_line(line);
        let sink = |recording: &Arc<Mutex<Recording>>| {
            let recording = Arc::clone(recording);
            move |bytes: Vec<u8>| {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                recording.lock().unwrap().write(&text);
                std::future::ready(Ok(()))
            }
        };
        bash.execute(line)
            .stdout_fn(sink(&recording))
            .stderr_fn(sink(&recording))
            .await?;
        write("$ ");
        recording.lock().unwrap().skipped += READING_TIME;
    }
    write("");

    let header = serde_json::json!({
        "version": 2, "width": SIZE.0, "height": SIZE.1,
        "env": {"TERM": "xterm-256color"}, "title": "git in a bashkit shell",
    });
    let events = recording.lock().unwrap().events.join("\n");
    std::fs::write(path, format!("{header}\n{events}\n"))?;
    Ok(())
}
