# BISCUIT, an agent in one bash loop

![Chat with BISCUIT: the captain asks for coffee and about a noise at night](demo.gif)

A chat with the computer of a small cargo ship. There is no agent framework:
the agent is a bash loop, [`agent.sh`](src/agent.sh), that runs inside a bashkit
shell.

```bash
while message=$(ask); do                      # a line from the human
  for step in {1..12}; do
    reply=$(llm "${chat[@]}" --schema "$reply_shape" -- "$message") || break
    chat=(-c)                                 # continue the conversation
    # ... take `say` and `run` out of the reply with jq, and print them ...
    [[ -n $run ]] || break                    # nothing to run: the turn is over
    message=$(bash -c "$run" 2>&1 | head -c 4000)
  done
done
```

| Part | What it does |
|---|---|
| [`llm`](../../contrib/llm/README.md) | Calls the model. `-c` keeps the conversation and `--schema` gives a reply that `jq` can read |
| [mcpfs](../../crates/bashkit/docs/mcpfs.md) | Mounts two MCP servers at `/mcp`. The model finds tools with `ls` and calls them as commands |
| `ask` | A small host command in [`main.rs`](src/main.rs) that reads a line from the keyboard |
| [`ship.rs`](src/ship.rs) | The MCP servers `ship` and `galley`, in memory |

The model writes the scripts, so the sandbox matters. They run in the virtual
shell: they see its files and the two MCP servers, but no host files, processes
or network, and never the API key.

## Run it

From `examples/chat-agent`, with Rust 1.100 or later:

```bash
OPENAI_API_KEY=... cargo run
```

A key of Anthropic, Gemini or OpenRouter works too. `LLM_MODEL=claude-haiku-5.5`
picks a model. Without a key you get the same scene with scripted replies.

Things to try:

- `Who is on board? Check every deck.`
- `Bring me the cat.`
- `Write a haiku about last night to /tmp/haiku.txt, then read it to me.`

To use a real MCP server, replace `ship::mount()` in `main.rs`, for example with
`McpMount::new().server(McpServer::http("crm", "https://crm.example/mcp"))`. That
needs the `http_client` feature of bashkit and an allowlist entry for the URL.

## Record the demo

```bash
LLM_MODEL=gpt-6-luna cargo run -- --record demo.cast
```

This plays the two lines of the demo with real replies. The GIF above is such a
recording with GPT-6 Luna. Only the typing and the pauses for reading are
simulated.
