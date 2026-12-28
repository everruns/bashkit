# BISCUIT does the paperwork, an agent for Linear in one bash loop

![Chat with BISCUIT: the captain has issues changed in Linear and confirms each change](demo.gif)

[Watch it with narration](https://www.youtube.com/watch?v=6tW8Hx9jBnw), one minute.

The agent of [chat-agent](../chat-agent/README.md) with a real server:
[Linear's MCP server](https://linear.app/docs/mcp), mounted as files. There is
no Linear client and no agent framework, only a bash loop,
[`agent.sh`](src/agent.sh), in a bashkit shell.

```bash
ls /mcp/tools                                   # CreateIssue ListIssues PostComment ...
/mcp/search --tools comment                     # find a tool
/mcp/tools/ListTeams --help                     # its options, from the MCP schema
/mcp/tools/ListTeams '{}' | jq -r '.teams[].name'
```

| Part | What it does |
|---|---|
| [`llm`](../../contrib/llm/README.md) | Calls the model. `-c` keeps the conversation and `--schema` gives a reply that `jq` can read |
| [mcpfs](../../crates/bashkit/docs/mcpfs.md) | Mounts `https://mcp.linear.app/mcp` at `/mcp`. The model finds tools with `ls` and `search` and calls them as commands |
| `ask` | A small host command in [`main.rs`](src/main.rs) that shows a prompt and reads a line from the keyboard |

The agent is told to say what it will change and to wait until you approve. That is
an instruction to the model, not a lock. For a hard limit, use a key with read access
only, or refuse calls in the host with a `before_mcp_call` hook.

The host in `main.rs` keeps two things to itself:

- **The API key.** It is added to requests below the shell. No script can read it.
- **The network.** The shell reaches `mcp.linear.app` and nothing else.

What the agent reads goes to the provider of the model.

## Run it

Create a key in Linear under *Settings > Security & access > Personal API keys*. A
key with read access only is enough to ask questions. Then, from
`examples/linear-agent`, with Rust 1.100 or later:

```bash
LINEAR_API_KEY=... OPENAI_API_KEY=... cargo run
```

A key of Anthropic, Gemini or OpenRouter works too. `LLM_MODEL=claude-haiku-5.5`
picks a model.

Things to try:

- `What is on my plate this week?`
- `Which issues in team ENG have had no activity for a month?`
- `File a bug: the export button does nothing on Safari.`

Without the agent, the `bashkit` command mounts Linear as well:

```bash
cargo run -p bashkit-cli --features mcpfs -- --mcp-mount /mcp \
  --mcp https://mcp.linear.app/mcp --mcp-bearer-env LINEAR_API_KEY \
  -c '/mcp/tools/SearchDocumentation --query triage | jq -r ".results[].title"'
```

## Record a chat

```bash
cargo run -- --record demo.cast
```

This writes your chat as an [asciicast](https://docs.asciinema.org/manual/asciicast/v2/),
which `agg demo.cast demo.gif` turns into a GIF. The replies and results are
real. Typing is shown at a steady speed, the time you spent thinking is left out,
and pauses for reading are added.
