//! LLM Agent example using Bashkit as a Bash tool
//!
//! Demonstrates a real AI agent using Claude to execute bash commands
//! in a virtual Bashkit session.
//!
//! Run with: ANTHROPIC_API_KEY=your-key cargo run --example agent_tool --features http_client
//!
//! Optional: `ANTHROPIC_BASE_URL` points it at any Anthropic Messages-compatible
//! endpoint (CI uses `https://openrouter.ai/api` with an OpenRouter key) and
//! `ANTHROPIC_MODEL` overrides the model (default `claude-sonnet-5-5`).
//!
//! The agent will autonomously create folders and write poems using the Bash tool.

use bashkit::{Bash, InMemoryFs};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ============================================================================
// Anthropic API Types
// ============================================================================

#[derive(Debug, Serialize)]
struct MessagesRequest {
    model: String,
    max_tokens: u32,
    system: String,
    tools: Vec<Tool>,
    messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Message {
    role: String,
    content: MessageContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
    },
    // Newer Claude models think before acting. These blocks must be sent back
    // unchanged with the tool results, so they are kept, not dropped.
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    #[serde(rename = "redacted_thinking")]
    RedactedThinking { data: String },
}

#[derive(Debug, Serialize)]
struct Tool {
    name: &'static str,
    description: &'static str,
    input_schema: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct MessagesResponse {
    content: Vec<ContentBlock>,
    stop_reason: Option<String>,
}

// ============================================================================
// Agent Implementation
// ============================================================================

struct Agent {
    bash: Bash,
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
    messages: Vec<Message>,
}

impl Agent {
    fn new(api_key: String, base_url: String, model: String) -> Self {
        let fs = Arc::new(InMemoryFs::new());
        Self {
            bash: Bash::builder().fs(fs).build(),
            client: reqwest::Client::new(),
            api_key,
            base_url,
            model,
            messages: Vec::new(),
        }
    }

    fn bash_tool() -> Tool {
        Tool {
            name: "bash",
            description: "Execute bash commands in a virtual session. \
                         Variables and functions persist between calls. \
                         Available commands: echo, cat, printf, grep, sed, awk, jq, \
                         cd, pwd, test, for/while/if, functions, redirections (> >>).",
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "The bash command to execute"
                    }
                },
                "required": ["command"]
            }),
        }
    }

    async fn execute_bash(&mut self, command: &str) -> String {
        match self.bash.exec(command).await {
            Ok(result) => {
                let mut output = String::new();
                if !result.stdout.is_empty() {
                    output.push_str(&result.stdout);
                }
                if !result.stderr.is_empty() {
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str("stderr: ");
                    output.push_str(&result.stderr);
                }
                if result.exit_code != 0 {
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str(&format!("exit code: {}", result.exit_code));
                }
                if output.is_empty() {
                    "(command completed successfully)".to_string()
                } else {
                    output
                }
            }
            Err(e) => format!("error: {}", e),
        }
    }

    async fn call_claude(&self, messages: &[Message]) -> anyhow::Result<MessagesResponse> {
        let request = MessagesRequest {
            model: self.model.clone(),
            max_tokens: 1024,
            system: "You are an agent with access to a virtual bash environment. \
                    Your task is to create a few text files with short poems about different topics. \
                    Use echo with redirection to create files (e.g., echo 'poem' > /topic.txt). \
                    After creating files, read them back with cat to verify. \
                    Be concise. When done, say DONE."
                .to_string(),
            tools: vec![Self::bash_tool()],
            messages: messages.to_vec(),
        };

        let response = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&request)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await?;
            // Gracefully handle billing/auth errors in CI
            // 402 is OpenRouter's out-of-credits status.
            if status.as_u16() == 402
                || (status.as_u16() == 400 && body.to_lowercase().contains("credit balance"))
            {
                eprintln!("API key has no credits — skipping example (not a code error)");
                std::process::exit(0);
            }
            if status.as_u16() == 401 {
                eprintln!("Invalid API key — skipping example (not a code error)");
                std::process::exit(0);
            }
            anyhow::bail!("API error {}: {}", status, body);
        }

        Ok(response.json().await?)
    }

    async fn run(&mut self, task: &str) -> anyhow::Result<()> {
        println!("Task: {}\n", task);

        // Initial user message
        self.messages.push(Message {
            role: "user".to_string(),
            content: MessageContent::Text(task.to_string()),
        });

        let mut turn = 0;
        loop {
            turn += 1;
            println!("--- Turn {} ---", turn);

            let response = self.call_claude(&self.messages).await?;

            // Process response content
            let mut tool_uses = Vec::new();
            let mut has_text = false;

            for block in &response.content {
                match block {
                    ContentBlock::Text { text } => {
                        println!("Claude: {}", text);
                        has_text = true;
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        if name == "bash"
                            && let Some(cmd) = input.get("command").and_then(|v| v.as_str())
                        {
                            println!("$ {}", cmd);
                            let result = self.execute_bash(cmd).await;
                            println!("{}", result);
                            tool_uses.push((id.clone(), result));
                        }
                    }
                    _ => {}
                }
            }

            // Add assistant message
            self.messages.push(Message {
                role: "assistant".to_string(),
                content: MessageContent::Blocks(response.content),
            });

            // If there were tool uses, add results and continue
            if !tool_uses.is_empty() {
                let tool_results: Vec<ContentBlock> = tool_uses
                    .into_iter()
                    .map(|(id, result)| ContentBlock::ToolResult {
                        tool_use_id: id,
                        content: result,
                    })
                    .collect();

                self.messages.push(Message {
                    role: "user".to_string(),
                    content: MessageContent::Blocks(tool_results),
                });
            } else if has_text && response.stop_reason.as_deref() == Some("end_turn") {
                // No tool calls and natural stop - we're done
                break;
            }

            // Safety limit
            if turn >= 15 {
                println!("(reached turn limit)");
                break;
            }

            println!();
        }

        Ok(())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // reqwest is built with `rustls-no-provider`, so a CryptoProvider must be
    // installed process-wide before `reqwest::Client::new()` is called.
    #[cfg(feature = "aws-lc-rs")]
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // `allow(deprecated)`: ring's provider, see
    // `network::client::install_default_crypto_provider`.
    #[cfg(all(feature = "ring", not(feature = "aws-lc-rs")))]
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    println!("=== Bashkit LLM Agent Example ===\n");

    let api_key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_else(|_| {
        eprintln!("Error: ANTHROPIC_API_KEY environment variable not set");
        eprintln!(
            "Usage: ANTHROPIC_API_KEY=your-key cargo run --example agent_tool --features http_client"
        );
        std::process::exit(1);
    });

    let base_url = std::env::var("ANTHROPIC_BASE_URL")
        .unwrap_or_else(|_| "https://api.anthropic.com".to_string());
    let model =
        std::env::var("ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-sonnet-5-5".to_string());
    let mut agent = Agent::new(api_key, base_url.trim_end_matches('/').to_string(), model);

    agent
        .run("Create 3 short poems (4 lines each) about: nature, space, and ocean. Save each to a file, then display them all.")
        .await?;

    println!("\n=== Agent completed ===");
    Ok(())
}
