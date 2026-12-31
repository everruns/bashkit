# Bashkit Examples

## realfs_mount.sh

Mount host directories into a sandboxed bashkit session. Demonstrates
`--mount-ro` (readonly) and `--mount-rw` (read-write) CLI flags.

```bash
cargo build -p bashkit-cli --features realfs
bash examples/realfs_mount.sh
```

## ticket-cli.sh

Run the [wedow/ticket](https://github.com/wedow/ticket) issue tracker inside
bashkit. Exercises plugin discovery via PATH, awk-heavy scripts, YAML
frontmatter parsing, dependency trees, and filtered listing, all interpreted.

```bash
cargo build -p bashkit-cli --features realfs
bash examples/ticket-cli.sh
```

`ticket-cli.sh` checks out a pinned `wedow/ticket` commit by default for
reproducibility/supply-chain safety. Override with `TICKET_REF=<commit>`.

## harness-openai-joke.sh

Run the [wedow/harness](https://github.com/wedow/harness) agent framework inside
bashkit, with OpenAI as its model.

```bash
cargo build -p bashkit-cli --features realfs
OPENAI_API_KEY=your_key bash examples/harness-openai-joke.sh
```

## bashkit-pi/

[pi](https://pi.dev/) extension that runs the agent's tools
in bashkit. See [bashkit-pi/README.md](bashkit-pi/README.md).

## hyperlight/

Bashkit as a WebAssembly component without JavaScript and WASI, the shape that a
[Hyperlight](https://github.com/hyperlight-dev/hyperlight) micro virtual machine needs. See [hyperlight/README.md](hyperlight/README.md).

## mcp-events/

A small MCP server that announces made-up deploys through the MCP Events
extension, to follow with ordinary shell tools. Python standard library only.

```bash
python3 examples/mcp-events/server.py &
cargo run -p bashkit-cli --features mcpfs -- --mcp-mount /mcp --mcp http://127.0.0.1:8808/mcp \
  -c 'timeout 15 /mcp/events/deploy.finished/subscribe | jq -c .data'
```

`record.py` makes the recording in the
[mcpfs guide](../crates/bashkit/docs/mcpfs.md#events).

## chat-agent/

A chat with the computer of a cargo ship. The agent is one bash loop inside
bashkit: `llm` calls the model and two MCP servers are mounted as files. Runs
offline with scripted replies when no API key is set. See
[chat-agent/README.md](chat-agent/README.md) for a recording.

```bash
cd examples/chat-agent
OPENAI_API_KEY=your_key cargo run
```

## linear-agent/

The same kind of agent with a real server: it works on your issues in
[Linear](https://linear.app) through `mcp.linear.app`, mounted as files. The
agent asks in the chat before it changes something. See
[linear-agent/README.md](linear-agent/README.md) for a recording.

```bash
cd examples/linear-agent
LINEAR_API_KEY=your_key OPENAI_API_KEY=your_key cargo run
```

## blood/

Experimental [Blood](https://github.com/anomalyco/blood) package over the
`libbashkit` C API, with a small program that uses it. See
[blood/README.md](blood/README.md) for setup.

## Python

Python examples use [PEP 723](https://peps.python.org/pep-0723/) inline script metadata.
`uv run` resolves dependencies automatically, bashkit installs from PyPI as a pre-built wheel (no Rust toolchain needed).

### bash_basics.py / k8s_orchestrator.py

Core features, live output callbacks, and ScriptedTool orchestration:

```bash
uv run crates/bashkit-python/examples/bash_basics.py
uv run crates/bashkit-python/examples/k8s_orchestrator.py
```

### treasure_hunt_agent.py

LangChain agent with Bashkit sandbox.

```bash
export ANTHROPIC_API_KEY=your_key
uv run examples/treasure_hunt_agent.py
```

### deepagent_coding_agent.py

Deep Agents with Bashkit middleware + backend.

```bash
export ANTHROPIC_API_KEY=your_key
uv run examples/deepagent_coding_agent.py
```

### pydantic_ai_bash_agent.py

PydanticAI agent that writes and tests a bash script in the virtual filesystem.

```bash
export ANTHROPIC_API_KEY=your_key
uv run examples/pydantic_ai_bash_agent.py
```

### jupyter_basics.ipynb / runtime_external_functions.ipynb

Bashkit in a notebook: `await bash.execute()`, custom builtins and context
variables, and host functions that Python and TypeScript in the sandbox can call.

### docs-grep-agent/

Minimal LangChain/LangGraph console agent for Bashkit docs Q&A. It exposes
Bashkit's built-in bash tool to the model, which writes compact `rg`, `grep`,
and `sed` search scripts against real docs and a curated examples view mounted
read-only under `/docs`. The whole session filesystem is read-only, so
copy/write attempts into `/tmp` fail too.

```bash
cd examples/docs-grep-agent
export OPENAI_API_KEY=sk-...
uv run docs-grep-agent "what is bashkit"
uv run docs-grep-agent --show-tools "give me example on how to use bashkit cli"
```

## JavaScript / TypeScript

JS examples install `@everruns/bashkit` from npm. All dependencies are in
`examples/package.json`:

```bash
cd examples && pnpm install
```

### bash_basics.mjs

Core features: execution, pipelines, variables, loops, jq, error handling, reset.

```bash
node examples/bash_basics.mjs
```

### data_pipeline.mjs

Real-world data tasks: CSV processing, JSON transformation, log analysis, report generation.

```bash
node examples/data_pipeline.mjs
```

### llm_tool.mjs

Wire BashTool into any AI framework: tool definition, simulated tool-call loop, generic adapter.

```bash
node examples/llm_tool.mjs
```

### custom_builtins.mjs

Register JS callbacks as persistent bash builtins via `customBuiltins` and
`addBuiltin()`. Covers sync + async callbacks, VFS persistence across
`execute()` calls, post-construction registration without rebuilding the
interpreter, override precedence (shell function > custom builtin >
baked-in builtin), error handling, and `BashTool` integration.

```bash
node examples/custom_builtins.mjs
```

### runtime_functions.mjs

Host functions that Python and TypeScript in the sandbox can call.

```bash
node examples/runtime_functions.mjs
```

### k8s_orchestrator.mjs

Twelve mock Kubernetes API tools in one `ScriptedTool`.

```bash
node examples/k8s_orchestrator.mjs
```

### openai_tool.mjs

OpenAI function calling with manual tool-call loop.

```bash
export OPENAI_API_KEY=sk-...
node examples/openai_tool.mjs
```

### vercel_ai_tool.mjs

Vercel AI SDK `tool()` + `generateText()` with automatic tool-call loop.

```bash
export OPENAI_API_KEY=sk-...
node examples/vercel_ai_tool.mjs
```

### langchain_integration.mjs

LangChain.js ReAct agent with the tools of `@everruns/bashkit/langchain`. Without a
key it calls the tools directly and skips the agent.

```bash
export OPENAI_API_KEY=sk-...
node examples/langchain_integration.mjs
```

All three default to OpenAI `gpt-6.2-sol`. To use another OpenAI-compatible
endpoint, set `OPENAI_BASE_URL` and `OPENAI_MODEL` (CI does this with
OpenRouter):

```bash
export OPENAI_API_KEY=$OPENROUTER_API_KEY
export OPENAI_BASE_URL=https://openrouter.ai/api/v1
export OPENAI_MODEL=openai/gpt-6-luna
node examples/openai_tool.mjs
```

### browser/

Bashkit running in the browser via WebAssembly. A minimal terminal UI that
lets you type bash commands and see output, all executed client-side in a
sandboxed WASM interpreter.

Requires `Cross-Origin-Opener-Policy` and `Cross-Origin-Embedder-Policy`
headers for `SharedArrayBuffer` support (Vite config handles this).

```bash
cd examples/browser
pnpm install
pnpm run dev
```
