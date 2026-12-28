# The llm command

Let scripts call language models with the syntax of Simon Willison's
[llm](https://llm.datasette.io/) command line. Prompts, pipes, templates,
schemas and logs work as they do there, and models already know how to write
these commands.

<div data-terminal-recording="/casts/llm-command.cast"></div>

```bash
cat file.py | llm -m claude-sonnet-5.5 "Review this code"
llm -m gpt-6-luna -s "You are terse" "What is 2+2?"
```

The command is opt-in and for Rust hosts. It lives in its own crate,
[`contrib/llm`](https://github.com/everruns/bashkit/tree/main/contrib/llm), which is not published to crates.io.
Bashkit without this crate contains no model code. Calls go through the
[Everruns](https://github.com/everruns) model drivers.

## Set it up

Add the crate by path or git. It needs Rust 1.100 or later. Take `bashkit` from
the same source, so that both use one copy:

```toml
[dependencies]
bashkit = { git = "https://github.com/everruns/bashkit" }
bashkit-llm = { git = "https://github.com/everruns/bashkit" }
```

Then make providers and register the command:

```rust,ignore
use std::time::Duration;
use bashkit::{Bash, ExecutionLimits};
use bashkit_llm::{Llm, LlmLimits, drivers};

let llm = Llm::builder()
    .provider(drivers::anthropic::provider("anthropic", anthropic_key))
    .provider(drivers::openai::provider("openai", openai_key))
    .default_model("claude-sonnet-5.5")
    .alias("fast", "gpt-6-luna")
    .limits(LlmLimits::default().max_calls(Some(50)))
    .on_call(|call| meter(call))
    .build()?;

let mut bash = Bash::builder()
    .command("llm", llm)
    .limits(ExecutionLimits::new().timeout(Duration::from_secs(300)))
    .build();
```

Raise the shell's own timeout as shown. Its default of 30 seconds covers the
whole script and is too short for many replies.

To show a reply while the model writes it, run scripts with
`bash.execute(script).stdout(...)`, see [streaming](streaming.md). `exec()`
returns the output when the script ends.

Anthropic, OpenAI, Gemini and OpenRouter are included by default. Cargo features
add `bedrock`, `cloudflare`, `fireworks`, `groq`, `mistral` and `vercel`. Any
other Everruns `ChatDriver` works through `Provider::new(id, driver)`.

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
version mean the same: `claude-haiku-4.5` is `claude-haiku-4-5`. Models that are
newer than the built-in list work too, by their full id.

```bash
llm models                      # what is available
llm models -q gpt -q mini       # filter
llm models default gpt-6-luna   # change the default
llm aliases set quick claude-haiku-4.5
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
- **Replies are untrusted.** Do not pipe them to `bash` without a check.

## Differences from llm

- No tools (`-T`, `--functions`). Run commands in the shell and pipe their output.
- No `chat`, embeddings, plugins, or stored fragments. These commands say that
  they are not available, instead of being sent as a prompt.
- Logs are JSON lines, not SQLite.
- Options are `temperature`, `max_tokens`, `reasoning_effort` and `verbosity`.
