---
type: Runbook
title: Definition of Done for contrib Commands
description: What a command in contrib/ needs before it counts as finished, on every surface, in tests, docs and releases.
tags:
  - bashkit
  - builtins
  - packaging
  - quality
---

# Definition of Done for contrib Commands

A command in `contrib/` is a crate that depends on `bashkit`, and hosts add it to a
shell. It is done when it is available on every surface below and everything in
this list holds (user, 2026-12-31). What does not apply gets a reason in the
command's own knowledge page, not silence.

## Where it is available

Off until the host asks for it, except where a table in
[`docs/optional-commands.md`](../../docs/optional-commands.md) says "on".

| Surface | What | Example |
|---|---|---|
| Rust | Crate `bashkit-NAME` in `contrib/NAME` that exports a `Command`; `bashkit` does not know it | `contrib/markkit` |
| Python | Package `bashkit-NAME` with a binary of its own, extra `bashkit[NAME]` | `contrib/git/python` |
| Node | Package `@everruns/bashkit-NAME` with a binary of its own for each platform | `contrib/git/node` |
| CLI | A feature of `bashkit-cli` and a line in `docs/cli.md` | `markkit` |
| WebAssembly | Compiles for `wasm32-unknown-unknown` and `wasm32-wasip2`. For browsers a bundle of its own in `@everruns/bashkit-wasm`, never part of the slim one | `@everruns/bashkit-wasm/git` |
| C and Java | Registered by name, if the size allows it | `git` |

Python, Node and the browser have the same options, in the naming style of the
language, and refuse unknown ones. [Add-on Packages](add-on-packages.md) has the
pattern.

## How it behaves

- Files, input, output, environment, clock and network only through
  `CommandContext`. No process, socket, thread or file of the host.
- A command that starts others says so in `Command::runs_commands` and uses
  `CommandContext::shell`, so the shell's limits, terminal and policies hold.
- Work and memory count against the budget of the request, also inside of an
  add-on's binary. A limit that is reached gives an error that names it.
- If it imitates a program, it follows it to the message and exit code, or refuses
  with an error. Nothing is ignored.
- Licence and `cargo deny`, `cargo vet`; the Rust consumer floor, or a reason why
  not.

## Tests

- In CI: behaviour (recorded from the original, if there is one), hostile input,
  every limit, cancellation, the filesystems of the host, and the same tests once
  more through the binary interface.
- `contrib/tests`: both packages as installed, with options, denied network and
  limits.
- WebAssembly: the behaviour tests on the bundle in Node, and a check in Chromium.
- End to end with the real thing on the other side, in CI if it can run there and
  as a script otherwise. For commands that write, that includes writing.
- Benchmarks, and a verifier if "how close is it" has a number.
- Rows in the [Threat Model](../security/threat-model.md) with their tests.

## Docs

- A guide in `docs/` with setup for each surface, limits, and what it cannot do.
- `docs/optional-commands.md`, the start pages of the languages, `docs/cli.md`, and
  the READMEs of the crate, both packages and the bindings.
- The [builtins page](https://bashkit.sh/builtins/): `site/src/data/builtin-groups.json`
  and `optional-commands.json`.
- A recorded terminal demo on the guide.
- A knowledge page with decisions, limits and tests.

## Release

- Version in step with bashkit, and a job in `publish.yml` for the crate.
- The names in `add-ons.yml`, `publish-add-ons.yml`, `windows_wheel.py` and
  `claim_npm_package.sh`. The tests in `scripts/tests` fail if one is missing.
- Dependabot covers its lockfile.
- Before the first release a person reserves the names on crates.io, PyPI and npm,
  with their trusted publishers. See
  [Release Process](../operations/release-process.md#add-on-packages).
