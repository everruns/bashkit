# Integrations

* [Tool Contract](tool-contract.md) - Public LLM tool trait behavior, schemas, callbacks, and error semantics.
* [Script Analysis](script-analysis.md) - Static pre-execution introspection of a script for host permission gating and audit.
* [Scripted Tool Orchestration](scripted-tool-orchestration.md) - Composition of tool definitions and callbacks into Bash-scripted orchestrators.
* [The git Command](git-command.md) - Git on real repositories in `contrib/git`, how it follows upstream, tests and verifier.
* [SSH Support](ssh-support.md) - Sandboxed SSH, SCP, and SFTP operations and security boundaries.
* [Interactive Shell](interactive-shell.md) - Interactive REPL design with rustyline-based line editing.
* [Container Shell](container-shell.md) - Bashkit as the only program of a container image, on the real files, and its forms without Linux.
* [In-Process Terminal](in-process-terminal.md) - PTY-like in-memory terminal around a Bash session, with a screen model, raw-mode device, and the vi builtin.
* [llm Command](llm-command.md) - Opt-in `llm` command in `contrib/llm`, compatible with the llm CLI, on Everruns model drivers.
* [markkit and fetchkit Commands](markkit-fetchkit-commands.md) - Opt-in `markkit` and `fetchkit` commands in `contrib/`, with the identical interface of the CLIs, on the VFS and network allowlist.
* [Definition of Done for contrib Commands](contrib-commands.md) - What a command in `contrib/` needs before it counts as finished, on every surface, in tests, docs and releases.
* [Add-on Packages](add-on-packages.md) - Optional commands for Python and Node as packages with a binary each, and the native interface that puts them into a shell.
* [MCP Filesystem](mcp-filesystem.md) - mcpfs-compatible mounting of MCP servers as read-only resources, skills and executable tools (feature `mcpfs`).
