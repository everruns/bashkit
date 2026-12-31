# The llm command

Let scripts call language models with the syntax of Simon Willison's
[llm](https://llm.datasette.io/) command line. Prompts, pipes, templates,
schemas and logs work as they do there, and models already know how to write
these commands.

<div data-terminal-recording="/casts/llm-command.cast"></div>

```bash
cat file.py | llm -m claude-sonnet-5.6 "Review this code"
llm -m gpt-6-luna -s "You are terse" "What is 2+2?"
```

The command is opt-in, for Python, Node and Rust hosts. It lives in packages of
its own ([`contrib/llm`](https://github.com/everruns/bashkit/tree/main/contrib/llm)).
Bashkit without them contains no model code. Calls go through the
[Everruns](https://github.com/everruns) model drivers.

## Set it up

[Optional commands](optional-commands.md) compares all commands that are off by default.

### Python

```bash
pip install "bashkit[llm]"
```

```python
from bashkit import Bash
from bashkit_llm import llm

command = llm(
    anthropic_key=key,  # stays in the host; the shell never sees it
    openai_key=other_key,
    default_model="claude-sonnet-5.6",
    aliases={"fast": "gpt-6-luna"},
    max_calls=50,
)
bash = Bash(commands=[command], timeout_seconds=300)
print(bash.execute_sync("echo '2+2' | llm -s 'Only the number'").stdout)
print(command.calls_used, command.tokens_used, command.cost_usd)
```

### Node

```bash
npm install @everruns/bashkit @everruns/bashkit-llm
```

```typescript
import { Bash } from "@everruns/bashkit";
import { llm } from "@everruns/bashkit-llm";

const command = llm({
  anthropicKey: key, // stays in the host; the shell never sees it
  openaiKey: otherKey,
  defaultModel: "claude-sonnet-5.6",
  aliases: { fast: "gpt-6-luna" },
  maxCalls: 50,
});
const bash = new Bash({ commands: [command], timeoutMs: 300_000 });
const reply = await bash.execute("echo '2+2' | llm -s 'Only the number'");
console.log(reply.stdout, command.callsUsed, command.tokensUsed, command.costUsd);
```

### Options in Python and Node

The packages come with Bashkit 0.27. Each key turns its provider on, and at least
one is needed.

| Python | Node | Meaning |
|---|---|---|
| `anthropic_key`, `openai_key`, `gemini_key`, `openrouter_key` | `anthropicKey`, `openaiKey`, `geminiKey`, `openrouterKey` | the providers |
| `base_urls` | `baseUrls` | another endpoint for a provider: `{"openai": "http://localhost:8000/v1"}` |
| `default_model` | `defaultModel` | the model without `-m` |
| `aliases` | `aliases` | short names for models |
| `allow_models` | `allowModels` | allow only these models |
| `max_calls`, `max_total_tokens` | `maxCalls`, `maxTotalTokens` | totals over the life of the command |
| `max_output_tokens`, `max_input_bytes`, `max_response_bytes`, `timeout_seconds` | `maxOutputTokens`, `maxInputBytes`, `maxResponseBytes`, `timeoutSeconds` | limits of one call |

Make one command for each tenant: its totals count over all shells that have it.
Model calls go to the providers directly. The shell's `network` allowlist neither
allows nor blocks them, so use `allow_models` and the limits. Callbacks for each
call, other providers and keys that rotate need the Rust crate.

### Rust

Add the crate by path or git; it is not on crates.io. It needs Rust 1.100 or later. Take `bashkit` from
the same source, so that both use one copy:

```toml
[dependencies]
bashkit = { git = "https://github.com/everruns/bashkit" }
bashkit-llm = { git = "https://github.com/everruns/bashkit" }
```

Then register the command. This is a complete program:

```rust,no_run
use std::time::Duration;
use bashkit::{Bash, ExecutionLimits};
use bashkit_llm::{Llm, drivers};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The secret stays in the host. The shell never sees it.
    let api_key = std::env::var("ANTHROPIC_API_KEY")?;

    let llm = Llm::builder()
        .provider(drivers::anthropic::provider("anthropic", api_key))
        .default_model("claude-sonnet-5.6")
        .build()?;

    let mut bash = Bash::builder()
        .command("llm", llm)
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(300)))
        .build();

    let result = bash.exec("echo '2+2' | llm -s 'Only the number'").await?;
    println!("{}", result.stdout);
    Ok(())
}
```

Raise the shell's own timeout as shown. Its default of 30 seconds covers the
whole script and is too short for many replies.

Anthropic, OpenAI, Gemini and OpenRouter are included by default. Cargo features
add `bedrock`, `cloudflare`, `fireworks`, `groq`, `mistral` and `vercel`.

## Use it from the Rust API

### Providers and secrets

`provider(id, api_key)` takes the key as a string, so it can come from any
secret store. The id is the name that scripts use in `-m id/model`:

```rust,no_run
use bashkit_llm::{Llm, drivers};

# fn secret(_name: &str) -> String { String::new() }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let llm = Llm::builder()
    .provider(drivers::anthropic::provider("anthropic", secret("anthropic-key")))
    .provider(drivers::openai::provider("openai", secret("openai-key")))
    // The same vendor again, with another account and endpoint.
    .provider(
        drivers::openai::provider("openai-eu", secret("openai-eu-key"))
            .base_url("https://eu.api.openai.com/v1"),
    )
    .build()?;
# Ok(())
# }
```

If several providers have the same model, the first one serves it. For local
programs, `drivers::anthropic::from_env("anthropic")` reads the vendor's usual
variable.

A key that rotates is better looked up for each request. Implement
`ProviderAuth`:

```rust,no_run
use bashkit::async_trait;
use bashkit_llm::contracts::{ProviderAuth, ProviderAuthRequest, Result};
use bashkit_llm::{Llm, drivers};

struct Vault;

impl Vault {
    async fn current_key(&self) -> Result<String> {
        // Ask your secret store here.
#       Ok(String::new())
    }
}

#[async_trait]
impl ProviderAuth for Vault {
    async fn headers(&self, _: ProviderAuthRequest<'_>) -> Result<Vec<(String, String)>> {
        let key = self.current_key().await?;
        Ok(vec![("x-api-key".into(), key)])
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

# fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let llm = Llm::builder()
    .provider(drivers::anthropic::provider("anthropic", "").auth(Vault))
    .build()?;
# Ok(())
# }
```

Anthropic takes the key in `x-api-key`. OpenAI and OpenRouter take
`authorization: Bearer KEY`.

### Limits, allowed models and metering

```rust,no_run
use bashkit_llm::{Llm, LlmLimits, LlmOutcome, drivers};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let api_key = "";
let llm = Llm::builder()
    .provider(drivers::anthropic::provider("anthropic", api_key))
    .allow_models(["claude-sonnet-5.6", "claude-haiku-5.5"])
    .default_model("claude-sonnet-5.6")
    .alias("fast", "claude-haiku-5.5")
    .limits(
        LlmLimits::default()
            .max_calls(Some(50))
            .max_total_tokens(Some(200_000))
            .max_output_tokens(Some(4096)),
    )
    .on_call(|call| {
        println!("{} {:?} tokens, {:?} USD", call.model, call.output_tokens, call.cost_usd);
        if let LlmOutcome::Failed(error) = &call.outcome {
            eprintln!("{error}"); // the full text, which the script does not see
        }
    })
    .build()?;

// A clone shares the counters, so the host can read them later.
let usage = llm.clone();
let bash = bashkit::Bash::builder().command("llm", llm).build();
println!("{} calls, {} tokens", usage.calls_used(), usage.tokens_used());
# Ok(())
# }
```

All limits are listed under [limits and security](#limits-and-security).

### Show replies as they arrive

`exec()` returns the output when the script ends. With `execute()`, a reply
goes to your writer or callback while the model writes it:

```rust,no_run
# async fn run(mut bash: bashkit::Bash) -> bashkit::Result<()> {
bash.execute("llm 'Tell me a story'")
    .stdout(&mut tokio::io::stdout())
    .stderr(&mut tokio::io::stderr())
    .await?;
# Ok(())
# }
```

See [streaming](streaming.md) for callbacks and capture.

### Test without a model

A provider is a `ChatDriver` with a name, so tests can use the simulated one
from the `everruns-llmsim` crate, or your own:

```rust
use bashkit::Bash;
use bashkit_llm::{Llm, Provider};
use everruns_llmsim::{LlmSimConfig, LlmSimDriver};

# #[tokio::main]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let driver = LlmSimDriver::new(LlmSimConfig::fixed("Looks good."));
let llm = Llm::builder()
    .provider(Provider::new("test", driver))
    .default_model("llmsim-default")
    .build()?;

let mut bash = Bash::builder().command("llm", llm).build();
let result = bash.exec("echo code | llm 'Review this'").await?;
assert_eq!(result.stdout, "Looks good.\n");
# Ok(())
# }
```

## Prompts

```bash
llm "Five names for a pet pelican"
git diff | llm -s "Write a commit message"        # stdin goes before the prompt
llm -f notes.md -f spec.md "What is missing?"     # text files
llm -a photo.png "Describe this image"            # images, PDF, audio
llm -o temperature 0.2 -o max_tokens 500 "..."    # options
llm -x "A Python function that reverses a string" > reverse.py   # only the code
llm -c "Now with type hints"                      # continue the conversation
```

The reply goes to stdout. Reasoning, token usage (`-u`) and errors go to stderr.
A failed call exits with status 1 and wrong arguments with 2.

`llm prompt --help` lists all options.

## Choose a model

`-m` takes a model id, an alias or `provider/model`. Dots and dashes in a Claude
version mean the same: `claude-haiku-5.5` is `claude-haiku-5-5`. Models that are
newer than the built-in list work too, by their full id.

```bash
llm models                      # what is available
llm models -q gpt -q mini       # filter
llm models default gpt-6-luna   # change the default
llm aliases set quick claude-haiku-5.5
```

Without `-m`, the command uses `LLM_MODEL`, then the default set by the script,
then the one set by the host.

## Schemas

```bash
llm --schema 'name, age int, bio: one sentence' "Invent a dog" | jq -r .name
llm --schema-multi 'name, age int' "Invent three dogs" | jq -c '.items[]'
llm --schema person.schema.json "..."
```

Where the Everruns driver can enforce a schema (currently OpenAI and Mistral,
and some models on OpenRouter and Bedrock), the provider guarantees the format.
For other models, such as Claude and Gemini, the command asks the model to
follow the schema and checks the reply: field names, types and `enum` values. A
reply that does not fit is an error, not output, so a script never reads broken
JSON.

## Templates

```bash
llm --save review -s "Review this code for bugs. Be brief."
cat file.py | llm -t review

llm --save translate 'Translate into $language: $input'
echo "Good morning" | llm -t translate -p language French
```

Templates are YAML files in the same format as in llm.

## Logs

```bash
llm logs                # the last three calls
llm logs -r             # only the last reply
llm logs -q pelican     # search
llm logs --json -n 0    # everything, as JSON
llm logs off            # stop logging
```

Files are in the shell's virtual filesystem, under
`~/.config/io.datasette.llm` or `$LLM_USER_PATH`. The log is `logs.jsonl`, one
JSON object for each call. It contains prompts and replies, and it is lost with
the shell unless the host keeps the filesystem.

## Limits and security

Scripts are not trusted, and model calls cost money. The host decides:

| Setting | Default |
|---------|---------|
| `max_calls`: model calls in total | 1000 |
| `max_total_tokens`: input and output tokens in total | none |
| `max_output_tokens`: output tokens of one call | the model's own |
| `max_input_bytes`: input of one call, with files and history | 20 MiB |
| `max_response_bytes`: size of one reply | 8 MiB |
| `timeout`: time of one call | 10 minutes |
| `allow_models`: models that a script may use | all of the providers |

Totals count for the life of one `Llm` and its clones, so make one for each
tenant. The token total is checked before a call, so the last call can pass it;
set `max_output_tokens` to bound by how much. `on_call` reports every call with
its tokens, estimated cost, duration and full error, also when the script was
cancelled.

- **Keys stay in the host.** `--key` and `llm keys` are refused, and key
  variables in the shell have no effect.
- **No URLs.** Attachments and fragments must be files. A provider that fetched
  a URL for the script would go around the shell's
  [network allowlist](networking.md). Use `curl -o` for allowed hosts.
- **Data does leave the shell.** Everything a script puts in a prompt goes to the
  provider, whatever the network allowlist says. Register the command only where
  that is acceptable.
- **Replies are untrusted.** Do not pipe them to `bash` without a check. An agent
  that runs what the model writes needs a shell of its own, with nothing in it
  that the model must not touch. See the
  [chat agent example](https://github.com/everruns/bashkit/tree/main/examples/chat-agent):
  one bash loop, `llm` and MCP servers as files. Its
  [version for Linear](https://github.com/everruns/bashkit/tree/main/examples/linear-agent)
  asks the human before a call that changes something.

## Differences from llm

- No tools (`-T`, `--functions`). Run commands in the shell and pipe their output.
- No `chat`, embeddings, plugins, or stored fragments. These commands say that
  they are not available, instead of being sent as a prompt.
- Logs are JSON lines, not SQLite.
- Options are `temperature`, `max_tokens`, `reasoning_effort` and `verbosity`.
