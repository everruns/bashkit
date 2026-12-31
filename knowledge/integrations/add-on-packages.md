---
type: Subsystem Design
title: Add-on Packages
description: Optional commands for Python and Node as packages with a binary each, and the native interface that puts them into a shell.
tags:
  - bashkit
  - builtins
  - python
  - node
  - packaging
---

# Add-on Packages

## Status

`git`, `markkit`, `fetchkit` and `llm` for Python and Node, in `contrib/*/python`
and `contrib/*/node`. The first release is the one after 0.26; it needs the setup in
[Release Process](../operations/release-process.md#add-on-packages).

## Decision

Every command is a separate opt-in with a binary of its own (user, 2026-12-30):
`pip install "bashkit[markkit,llm]"` or `npm install @everruns/bashkit-markkit`
downloads only what was picked. Installing turns nothing on. The host passes the
command to a shell: `Bash(commands=[markkit()])`, `new Bash({ commands: [...] })`.

Compressed size on Linux x64: markkit 4.4 MB, fetchkit 7.2 MB, llm 5.8 MB
(2026-12-30).

Rejected:

- **Features of the main binary**: 8.2 MB more for everybody.
- **A command written as a Python or JavaScript callback** around a native
  function: it would copy all input and output through the interpreter, would not
  work under `executeSync()`, and would need every part of the context again.

## The native interface

`bashkit::interop::command` (feature `interop`), beside `interop::fs`:

- An add-on links a copy of `bashkit` and exports a `Command` as a versioned
  `repr(C)` handle. The host imports it as a `Command`. No Rust type, allocation
  or panic crosses: every entry point is `extern "C"` with `catch_unwind`, and the
  side that allocated frees.
- Files, standard input and output, environment, HTTP client, cancellation and the
  deadline go back to the host through tables of functions, so the shell's limits
  and allowlist apply (TM-NET-030). The add-on opens no socket and no file, except
  `llm`, whose drivers call the endpoints that the host named.
- **Commands that run others** (`Command::runs_commands`, `CommandContext::shell`):
  the add-on asks the host's shell to run a function, script or program and gets
  its output. So `git` starts hooks and `$EDITOR` where the script lives.
- **Usage**: an add-on counts work and memory in its own copy of the budget. It
  starts with what the host has left, and reports what it used every 50 ms and at
  its end. The host adds that to the request and stops the command at a limit
  (TM-INT-015). Up to 50 ms of overrun is the price for a loop without calls.
- **Files**: the table of `interop::fs` is released, so its layout stays. An
  exporter that has more (no-follow `stat`, modification times, reading in parts)
  says so with a mark in a reserved field, and a larger table follows. Without the
  mark the importer uses what the first version has.
- An add-on's copy of `bashkit` may be older or newer. A handle for another
  interface version is refused with an error that says so.
- Python carries it in a capsule named `bashkit.Command.v1`, Node in an `External`
  with a type tag (TM-INT-015).

`contrib/add-on` holds the Python and Node code that all packages share. It is a
path dependency and not a workspace member: Dependabot would see a member outside
the folder under two names and stop. The packages of `git` are members of the root
workspace, as `contrib/git` is, and share its lockfile.

## Packages

- Python: one abi3 wheel for each platform, no source package. Not for riscv64
  or Pyodide, where the extra fails to install.
- Node: a package and one more for each platform, made by
  `crates/bashkit-js/scripts/platform-packages.mjs`, as for the main package.
- All have the version of bashkit. The extras name no version, because the
  interface version decides.
- Extras must not reach PyPI before the names are ours. Otherwise a stranger could
  claim one, and `pip install "bashkit[llm]"` would run their code. `publish-python.yml`
  uploads bashkit only when every add-on is there in the same version (TM-INF-037).

## HTTP for callbacks

Command callbacks written in Python and JavaScript get the same client as
`ctx.http` (TM-NET-039). It has a connection pool and thread of its own
(`HttpClient::for_other_runtime`): a synchronous callback blocks the runtime of
the shell, so a pooled connection of `curl` would never make progress. Redirects
are not followed, so every hop is one checked call. The browser package has no
network, and thus no `ctx.http`.

## Tests

- `crates/bashkit/tests/command_interop.rs`: the interface, within one process.
- `test-fixtures/random-fs` of both bindings: a second native library whose
  `probe` command uses every part of the context.
- `contrib/git/tests/corpus.rs` (`same_as_an_add_on`): all recorded scripts of `git`
  through the interface.
- `contrib/tests`: the packages as installed. Workflow `add-ons.yml` runs them on
  Linux (x64 and arm64), macOS and Windows, and installs the npm packages from a
  local registry.

## See also

- [Definition of Done for contrib Commands](contrib-commands.md)
- [markkit and fetchkit Commands](markkit-fetchkit-commands.md), [llm Command](llm-command.md)
- [Python Package](../runtimes/python-package.md), [Node Package](../runtimes/node-package.md)
- [Threat Model](../security/threat-model.md)
