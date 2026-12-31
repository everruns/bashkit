---
type: Subsystem Design
title: llm Command
description: Opt-in `llm` command in its own crate (contrib/llm), compatible with Simon Willison's llm CLI, on Everruns model drivers.
tags:
  - bashkit
  - llm
  - security
---

# llm Command

## Status
Implemented in `contrib/llm` (`bashkit-llm`, `publish = false`), for Rust, Python
and Node hosts (see [Add-on Packages](add-on-packages.md)). `bashkit-cli` has no
feature for it: the drivers need Rust 1.100, and the root workspace keeps a 1.96
consumer floor.

## Decisions

- **The interface is llm's, version 0.38.** Models already write
  `cat x | llm -m M "..."`, and the syntax rarely changes. Option names, input
  order (fragments, stdin, prompt), schema notation, template files, exit codes
  and paths are copied, and checked against the real tool. What is missing says
  so by name; without that, `llm keys` would be sent as a prompt.
- **Own crate, own workspace, not published.** The Everruns crates need Rust
  1.100 and link aws-lc-rs. Bashkit keeps the 1.96
  [consumer floor](../operations/testing.md#rust-toolchain-and-consumer-compatibility)
  and no C crypto. A workspace member would put both into the root lockfile and
  into `--all-features` builds. A cargo feature of `bashkit` has the same
  problem, so opting in means depending on the crate and registering the
  command. `contrib/` holds such add-ons, built on public APIs only.
- **It is a [`Command`](../foundations/builtins.md), not a `Builtin`,** so stdin
  and the reply stream. A reader that leaves (`| head -1`) drops the call.
- **The host makes the providers.** The crate takes finished Everruns
  `Provider` values and re-exports `everruns-drivers` and `everruns-contracts`,
  so versions match. There is no key option, no key file and no lookup of key
  variables.
- **The bindings pass options as data** (`LlmOptions`, unknown names refused): keys
  for four providers, names of models, and the limits. `on_call`, `ProviderAuth`
  and other drivers need Rust. The result has the running totals instead.
- **Model calls do not go through the shell's `HttpClient`.** The drivers have a
  client of their own, and the host names the endpoints, not the script.
- **Models come from Everruns' profile table,** also for prices and for checks
  before a paid call. A name that is not in the table goes to the provider whose
  vendor prefix fits, or to a gateway, because new models come out faster than
  releases of the table.
- **Logs are JSON lines in the VFS** (`logs.jsonl`), not SQLite, so `grep` and
  `jq` read them and no database engine is linked. Attachments are stored by
  hash beside the log, which `-c` needs.
- **A schema gives one JSON value.** OpenAI models may send a commentary message
  before the final answer, each of them following the schema. `MessagePhase`
  separates them, and the last one is the reply. So a reply with a schema is not
  streamed. Without a schema both messages are kept, with a blank line between.
- **Schemas without driver support are asked for and checked.** Everruns 0.55
  enforces `response_format` for OpenAI, Mistral and some OpenRouter and Bedrock
  models, but not for Anthropic and Gemini. There the schema goes into the
  system prompt, the reply is held back, and `schema::checked` tests type,
  required names, items and enum. Remove this once the drivers enforce it.

## Limits

`LlmLimits` counts calls and tokens over the life of one `Llm` and its clones,
so a host makes one for each tenant. Defaults and threats are in
[TM-LLM](../security/threat-model.md#llm-command-security-tm-llm).
`ExecutionLimits::timeout` (30 s by default) also ends a call.

## Not included

Tools, `chat`, embeddings, plugins and stored fragments. The shell itself is the
tool loop: a script runs commands and pipes their output.

## Verification

- `contrib/llm/tests/llm.rs` runs whole scripts against a recording driver, and
  once against `everruns-llmsim`. No test needs a network or a key.
- CI job `contrib-llm`: fmt, clippy, tests, docs and all provider features.
- By hand with real keys: `cargo run --example shell -- 'SCRIPT'`.
  `cargo run --example record -- ../../site/public/casts/llm-command.cast` runs
  `examples/demo.txt` and writes the recording in the docs.
- The top-level `examples/chat-agent` is an agent in one bash loop with two
  in-memory MCP servers (mcpfs). It is a member of the `contrib/llm` workspace,
  so both share one lockfile and one CI job. Without a key it plays scripted replies, which CI runs. The
  GIF in its README comes from `--record OUT.cast`.
- `examples/linear-agent` is the same agent on Linear's MCP server, in the same
  workspace. It needs keys, so CI only builds and tests it; run it by hand.

User documentation: [The llm command](../../docs/llm-command.md). Its Rust examples
are doc tests of the crate.
