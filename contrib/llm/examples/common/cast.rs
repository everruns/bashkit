//! Writes an asciicast v2 file. Shared by the examples that record a demo.

use std::path::Path;
use std::time::{Duration, Instant};

const KEY_DELAY: Duration = Duration::from_millis(35);

pub struct Recording {
    events: Vec<String>,
    /// Typing and reading time, which nobody waits for while recording.
    skipped: Duration,
    started: Instant,
}

impl Recording {
    pub fn start() -> Self {
        Self {
            events: Vec::new(),
            skipped: Duration::ZERO,
            started: Instant::now(),
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let time = (self.started.elapsed() + self.skipped).as_secs_f64();
        let text = String::from_utf8_lossy(bytes).replace('\n', "\r\n");
        self.events
            .push(serde_json::json!([time, "o", text]).to_string());
    }

    /// Let time pass in the recording only.
    pub fn skip(&mut self, time: Duration) {
        self.skipped += time;
    }

    /// Leave time out of the recording that passed just now.
    #[allow(dead_code)] // Not every example waits for a human.
    pub fn leave_out(&mut self, time: Duration) {
        self.started += time;
    }

    /// Type a line key by key, then press Enter.
    pub fn type_line(&mut self, line: &str) {
        for key in line.chars() {
            self.skip(KEY_DELAY);
            self.write(key.to_string().as_bytes());
        }
        self.skip(KEY_DELAY * 8);
        self.write(b"\n");
    }

    pub fn save(
        &self,
        path: &Path,
        title: &str,
        (width, height): (u16, u16),
    ) -> std::io::Result<()> {
        let header = serde_json::json!({
            "version": 2, "width": width, "height": height,
            "env": {"TERM": "xterm-256color"}, "title": title,
        });
        std::fs::write(path, format!("{header}\n{}\n", self.events.join("\n")))
    }
}
