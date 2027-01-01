---
type: Subsystem Design
title: markkit and fetchkit Commands
description: Opt-in markkit and fetchkit commands in their own crates (contrib/), with the CLIs' identical interface, on the VFS and network allowlist.
tags:
  - bashkit
  - builtins
  - markkit
  - fetchkit
  - network
---

# `markkit` and `fetchkit` Commands

## Status
Implemented in `contrib/markkit` (`bashkit-markkit`) and `contrib/fetchkit`
(`bashkit-fetchkit`), native only, for Rust, Python and Node hosts (see
[Add-on Packages](add-on-packages.md)), and as the features `markkit` and `fetchkit`
of `bashkit-cli`. The CLI depends on both crates, so a release publishes them
first, and their dependencies are in the root lockfile. Up to 0.26 they were the `markkit` and
`fetchkit` features of `bashkit`.

## Decision

Bashkit offers [markkit](https://github.com/everruns/markkit) (document to
Markdown) and [fetchkit](https://github.com/everruns/fetchkit) (URL to LLM-ready
Markdown) as commands with the **exact same CLI** as their standalone binaries.

```bash
mk extract report.pdf --file
curl -s "$URL" | mk extract - --main-content
fetchkit fetch https://docs.rs/tokio --content-focus agent
fetchkit fetch https://example.com -o json | jq .status_code
```

### The command is `mk`, the package is markkit

Upstream's command is `mk` since markkit 0.4, so `bashkit-markkit` registers as
`mk` on every surface (user, 2027-01-01). Crate, packages, the functions
`markkit()` and the CLI feature keep the product's name. Upstream also installs
the program as `markkit`; bashkit has one name, and a host can register a second.
`--version` prints `markkit X.Y.Z`, as the standalone `mk` does.

### Own crates, one for each command

A host opts in by adding the crate and registering the command:
`.command("mk", bashkit_markkit::Markkit)`. Each is a workspace of
its own, like `contrib/llm`, so the document parsers stay out of bashkit's tree
and lockfile. `bashkit` cannot have a feature for them, since they depend on it.
They use public APIs only.

### Same CLI by sharing code, not copying flags

Both upstream CLIs are libraries: `markkit_cli::run(args, &impl CliHost)` and
`fetchkit_cli::run(args, &dyn CliHost)` return an exit code. The standalone
binaries are thin wrappers over the same functions. The commands pass `argv`
through untouched, so flags, `--help`, `--version`, error text and exit codes
(0 ok, 1 runtime error, 2 usage error) cannot drift. Integration tests assert
`--help`/`--version` equal the libraries' clap output. Both upstream crates
build clap without color or suggestions, matching bashkit, because clap
features unify across the dependency graph.

The `CliHost` trait is the only boundary:

| Host method | markkit | fetchkit |
|---|---|---|
| stdout / stderr | buffered into `ExecResult` | same |
| stdin | pipeline stdin | n/a |
| file reads (`--file`, `--rules`) | VFS, resolved against `cwd` | n/a |
| env | n/a | shell env (`ctx.env`), never host env |
| URL egress | `HttpClient` per hop, redirects followed here | fetchkit `HttpTransport` over `HttpClient` |
| limits | `--max-*`/`--timeout` may lower, never raise, markkit defaults; `timeout` also capped at the remaining `exec` deadline | bashkit `HttpLimits` cap every body; each request's timeout capped at the remaining `exec` deadline |
| scheduling | runs on tokio's blocking pool (`Handle::block_on`), so the `exec` timeout cancels the caller and co-tenants keep the async worker (TM-DOS-143) | same |
| `mcp` subcommand | refused | refused |

### Network

Every request goes through the per-`Bash` `HttpClient`: allowlist, SSRF
precheck, credential injection, bot-auth signing, `before_http`/`after_http`
hooks and the host `HttpTransport`. Redirects are one `HttpClient` call per hop,
so every hop is allowlist-checked (TM-NET-014). No network configured: both
commands fail closed with `network access not configured`.

- markkit is built **without** `http_client`; the builtin fetches bytes and calls
  `extract_document` with `base_url` = final URL (same as the binary).
- fetchkit is built **without** `reqwest-tls`. fetchkit's own DNS policy is off
  (`block_private_ips(false)`): bashkit already resolves-then-checks, and
  fetchkit's resolver is blocking. fetchkit's agent-discovery probes and
  specialized-fetcher API calls are ordinary hops through the same client.

Neither adds a TLS stack. The crypto backend is the one of
bashkit's client, `aws-lc-rs` by default.

### Refused flags

These parse and show in `--help` (same interface), then fail with exit 1 and
`Error: <flag> is not available in bashkit` before any input is read or request
is sent. Hosts refuse unknown future host features too (fail closed).

| Flag | Why |
|---|---|
| markkit `--ocr` (+ `--ocr-*`) | runs a host Tesseract binary, reads host model files |
| fetchkit `--allow-env-proxy` | host proxy env (TM-NET-033) |
| fetchkit `--render-rakers` | embedded QuickJS engine; decided never in the sandbox |
| fetchkit `--bot-auth-key` / `--bot-auth-agent` | bashkit signs in `HttpClient`; a key in argv double-signs and lands in history |
| fetchkit `--allow-remote-conversion` | uploads documents to a third party |
| `mcp` (both) | long-running stdio server; decided never in the sandbox |

### Isolation and startup

Both are a [`Command`](../foundations/builtins.md), not a `Builtin`, so standard
input is read only when the arguments ask for it, up to markkit's input limit.
The commands are stateless; all policy comes from the `Bash` instance's context.
The only shared values are the upstream crates' immutable clap trees. No
startup cost: registration is a map insert, nothing is loaded until a call.

## Constraints

- Native only (`not(target_family = "wasm")`): both CLI crates need tokio's
  multi-thread runtime.
- Always opt-in.
- Both crates have bashkit's version and move with it. They keep its Rust 1.96
  floor, which CI checks.
- Upstream versions: markkit >= 0.5, fetchkit >= 0.7. fetchkit must depend on the
  same markkit minor as `bashkit-markkit`, or a host with both links two markkit
  copies. That is so now: fetchkit 0.7.3 still uses markkit 0.3, its main
  branch 0.5, so the next fetchkit release ends it.
- markkit has all its formats, see [Dependencies](../operations/dependencies.md).
- Supply chain: `cargo vet` covers only the root lockfile, so it no longer sees
  the parsers. `cargo audit` and the license check cover both lockfiles.

## Tests

- `contrib/markkit/tests/markkit.rs`, `contrib/fetchkit/tests/fetchkit.rs`:
  help/version parity, usage errors, VFS + stdin, allowlist and redirect
  enforcement, refused flags, limit clamping, tenant isolation, and no internals
  in errors (TM-INF-022).
- `examples/markkit.rs` and `examples/fetchkit.rs` in each crate: self-checking
  smoke over an in-process `HttpTransport`. `LIVE_URL=<url>` adds a real fetch.
- CI job `contrib-documents`: fmt, clippy, tests, docs, example, Rust 1.96 check.
  User guide: `docs/markkit-fetchkit.md` (site page `/docs/markkit-fetchkit`).
- Upstream: `crates/*-cli/tests/host.rs` in each repo (binary vs `run()` byte
  parity, host routing, `Send` futures).

## See also

- [Threat Model](../security/threat-model.md) TM-NET-030, TM-DOS-139
- [Limitations](../operations/limitations.md) L-DOC-001
- [HTTP Transport](../security/http-transport.md)
