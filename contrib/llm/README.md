# bashkit-llm

An `llm` command for [bashkit](https://github.com/everruns/bashkit) shells. It
follows the command line of Simon Willison's [llm](https://llm.datasette.io/)
and calls models through the [Everruns](https://github.com/everruns) drivers.

```bash
cat file.py | llm -m claude-sonnet-5.6 "Review this code"
llm -m gpt-6-luna -s "You are terse" "What is 2+2?"
```

The command is opt-in: a shell has it only if the host registers it. Python and
Node hosts install a package, [`bashkit[llm]`](python/README.md) or
[`@everruns/bashkit-llm`](node/README.md). The crate
is not published, and it has its own workspace because the Everruns crates need
Rust 1.100, which is newer than what bashkit needs. Depend on it by path or git:

```toml
[dependencies]
bashkit = { git = "https://github.com/everruns/bashkit" }
bashkit-llm = { git = "https://github.com/everruns/bashkit" }
```

Both must come from the same source, so that they share one `bashkit`.

## Use

```rust
use std::time::Duration;
use bashkit::{Bash, ExecutionLimits};
use bashkit_llm::{Llm, LlmLimits, drivers};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
# let (anthropic_key, openai_key) = ("a", "b");
let llm = Llm::builder()
    .provider(drivers::anthropic::provider("anthropic", anthropic_key))
    .provider(drivers::openai::provider("openai", openai_key))
    .default_model("claude-sonnet-5.6")
    .alias("fast", "gpt-6-luna")
    .limits(LlmLimits::default().max_calls(Some(50)).max_output_tokens(Some(4096)))
    .on_call(|call| println!("{}: {:?} USD", call.model, call.cost_usd))
    .build()?;

let mut bash = Bash::builder()
    .command("llm", llm)
    // Models can take longer than the shell's default of 30 seconds.
    .limits(ExecutionLimits::new().timeout(Duration::from_secs(300)))
    .build();
bash.exec("llm aliases").await?;
# Ok(())
# }
```

Make one `Llm` for each tenant: its limits count over its whole lifetime, and
clones share them. Providers can be shared. Keys stay in the host; a script
cannot read or replace them.

Anthropic, OpenAI, Gemini and OpenRouter are on by default. The features
`bedrock`, `cloudflare`, `fireworks`, `groq`, `mistral` and `vercel` add more,
and any Everruns `ChatDriver` works through `Provider::new`.

See [the guide](https://github.com/everruns/bashkit/blob/main/docs/llm-command.md)
for the command itself, its limits and what differs from llm.

## Try it

```bash
ANTHROPIC_API_KEY=... cargo run --example shell -- 'echo "2+2" | llm -s "Only the number"'
```

Without a key the example answers with a simulated model.

[BISCUIT](../../examples/chat-agent/README.md) is a chat agent in one bash loop, with
MCP servers mounted as files.
