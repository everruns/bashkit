//! MCP Events in a mount: subscribe with a command, read with ordinary tools.
//!
//! Run: `cargo run -p bashkit --features mcpfs,jq --example mcpfs_events`
//!
//! The server is a host [`McpClient`] with a history, as an SDK session or an
//! in-process server would be. It answers `events/poll` for `--once` and pushes
//! through `events/stream` otherwise.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bashkit::{Bash, McpClient, McpError, McpMount, McpNotifications, McpServer, async_trait};
use serde_json::{Value, json};

#[derive(Default)]
struct Repository {
    merged: Mutex<Vec<&'static str>>,
}

impl Repository {
    fn merge(&self, title: &'static str) {
        self.merged.lock().unwrap().push(title);
    }

    /// Events from position `from`; the cursor is a position.
    fn since(&self, from: usize) -> Vec<Value> {
        let merged = self.merged.lock().unwrap();
        let new = merged.iter().enumerate().skip(from);
        new.map(|(at, title)| {
            json!({
                "eventId": format!("pr-{at}"),
                "name": "pull_request.merged",
                "timestamp": "2026-12-28T10:00:00Z",
                "data": {"title": title},
                "cursor": (at + 1).to_string(),
            })
        })
        .collect()
    }

    /// No cursor means "from now".
    fn start(&self, params: &Value) -> usize {
        params["cursor"]
            .as_str()
            .and_then(|cursor| cursor.parse().ok())
            .unwrap_or_else(|| self.merged.lock().unwrap().len())
    }
}

#[async_trait]
impl McpClient for Repository {
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {"extensions": {"io.modelcontextprotocol/events": {}}},
            })),
            "events/list" => Ok(json!({"events": [{
                "name": "pull_request.merged",
                "description": "A pull request was merged",
                "delivery": ["poll", "push"],
                "inputSchema": {"type": "object", "properties": {
                    "repo": {"type": "string", "description": "owner/name"},
                }},
                "payloadSchema": {"type": "object", "properties": {
                    "title": {"type": "string"},
                }},
            }]})),
            "events/poll" => {
                let from = self.start(&params);
                let events = self.since(from);
                let cursor = (from + events.len()).to_string();
                Ok(json!({"events": events, "cursor": cursor, "hasMore": false}))
            }
            _ => Err(McpError::Rpc {
                code: McpError::METHOD_NOT_FOUND,
                message: "method not found".into(),
                data: None,
            }),
        }
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    async fn request_streaming(
        &self,
        _method: &str,
        params: Value,
        out: McpNotifications,
    ) -> Result<Value, McpError> {
        let mut at = self.start(&params);
        let active = json!({"cursor": at.to_string(), "heartbeatMs": 15000});
        out.send("notifications/events/active", active).await;
        loop {
            for event in self.since(at) {
                at += 1;
                out.send("notifications/events/event", event).await;
            }
            // Bashkit drops this future when the script stops reading.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> bashkit::Result<()> {
    let repository = Arc::new(Repository::default());
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mcp",
            McpMount::single(McpServer::client("github", repository.clone())),
        )
        .build();

    // The first run starts from now and remembers the position.
    const CATCH_UP: &str = "cd /mcp/events/pull_request.merged
        ./subscribe --repo everruns/bashkit --once --cursor-file /tmp/prs.cursor >> /tmp/prs.jsonl
        tail -n 5 /tmp/prs.jsonl | jq -r .data.title";
    let out = bash.exec(CATCH_UP).await?;
    assert_eq!((&*out.stdout, out.exit_code), ("", 0), "{}", out.stderr);

    // Merged between two runs of the agent.
    repository.merge("fix: keep output of a timed-out command");
    repository.merge("feat: stream jq");
    let out = bash.exec(CATCH_UP).await?;
    print!("since the last run:\n{}", out.stdout);
    assert_eq!(out.stdout.lines().count(), 2, "{}", out.stderr);

    // Wait for the next one.
    let later = repository.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        later.merge("feat: mount MCP events");
    });
    let out = bash
        .exec("timeout 25 ./subscribe --repo everruns/bashkit | head -n 1 | jq -r .data.title")
        .await?;
    print!("next:\n{}", out.stdout);
    assert_eq!(out.stdout, "feat: mount MCP events\n", "{}", out.stderr);
    Ok(())
}
