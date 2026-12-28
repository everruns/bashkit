---
type: Subsystem Design
title: MCP Filesystem
description: Native mounting of MCP servers as a read-only tree of resources, skills and executable tools, compatible with openai/mcpfs.
tags:
  - bashkit
  - filesystem
  - mcp
  - network
---

# MCP Filesystem (mcpfs-compatible mounts)

## Status
Implemented in the Rust core behind feature `mcpfs` (off by default, user
2026-12-09). Bindings, CLI flags, the prompt line and host gating hooks are
planned (see [Next steps](#next-steps)).

## Context

[openai/mcpfs](https://github.com/openai/mcpfs) (Apache-2.0, `publish = false`,
"developer demo") exposes MCP servers as a read-only filesystem through Linux
FUSE or vhost-user virtio-fs. Tool files are generated Bash scripts that call a
guest helper binary named `mcpfs` (`mcpfs invoke TOOL_PATH ...`,
`mcpfs search SEARCH_SCRIPT ...`), which talks to the daemon over an ioctl.

That is the interface Bashkit agents already speak, but mcpfs itself needs a
kernel mount, a host helper, eager discovery at mount time and its own
HTTP/TLS stack (`rmcp`, `reqwest`, native-tls). None of that fits an
in-process, multi-tenant, fast-start sandbox.

## Decision

Copy the mcpfs **interface** exactly and run it on Bashkit **mechanics**.

- **Ported code, not crates.** `crates/bashkit/src/mcpfs/` vendors the mcpfs
  name encoding and tree (`tree.rs`), script generator and help (`tool.rs`,
  `tool.sh`, `tool/help.rs`), search (`search.rs`), catalog budget and
  discovery (`discovery.rs`), with upstream tests. Attribution in `NOTICE`.
- **Scripts run in the interpreter.** Tool and search files are the
  byte-identical scripts mcpfs generates, with `driver='mcpfs'`. Bashkit runs
  them like any script; their final `exec "$driver" invoke "$0" ...` reaches
  the `mcpfs` builtin. No interpreter hook, no stub fast path. Every indirect
  form (`bash tools/x`, `PATH`, `find -exec`, `xargs`) works because the file
  is an ordinary script.
- **`mcpfs` builtin** = the guest helper: same subcommands and usage text. It
  resolves `$0` through the instance's filesystem (cwd, symlinks) and the
  per-instance MCP mount registry, requires a tool node, encodes arguments
  with the upstream grammar and prints the upstream output selection.
- **Own minimal MCP client** (`client.rs`, `http.rs`): `McpClient` trait
  (`request`, `notify`, default `initialize`), protocol `2025-11-25`.
  Streamable HTTP goes through the instance `HttpClient`.
- **JSON order parity.** mcpfs serializes rmcp structs in declaration order;
  `wire.rs` writes those shapes in the same order and drops undeclared keys.

```rust
let bash = Bash::builder()
    .network(NetworkAllowlist::new().allow("https://mcp.example.com"))
    .credential("https://mcp.example.com", Credential::bearer(token))
    .mcp_mount("/mcp", McpMount::new()
        .server(McpServer::http("docs", "https://mcp.example.com/mcp"))
        .server(McpServer::client("crm", Arc::new(MyClient::new(tenant)))))
    .build();
```

Public API: `McpMount::{new, single, server, limits}`,
`McpServer::{http, client, resource}`, `McpLimits`, `McpClient`, `McpError`,
`BashBuilder::mcp_mount`, `Bash::{mount_mcp, refresh_mcp, unmount}`.
`bashkit::mcpfs::testing::FixtureClient` (doc-hidden) is the Rust port of
mcpfs `tests/mcp_server.py`.

## Laziness

- Building a `Bash` with mounts allocates only. Nothing connects until a
  filesystem call reaches the mount (`ls /` and `ls /mnt` send nothing).
- Discovery is per mount, on first access: all servers concurrently
  (`initialize`, paginated `tools/list`, `resources/list`, skills), then merged
  views and the search snapshot. Per-namespace laziness was dropped: merged
  views and `search` need every catalog anyway, and the generated scripts embed
  the full search snapshot.
- After discovery, `stat`, `read_dir`, `ls -R`, `find` and `search` send no
  requests. A failed discovery is reported on every access
  (`ls: cannot access '/mcp': mcpfs: MCP server crm: ...`) and retried next
  time.
- Resource bytes are fetched on read and cached per server under mcpfs TTL
  rules (30 s or the server's `ttlMs`, zero when not `complete`). A tool call
  clears that server's cache, as in mcpfs.
- `refresh_mcp(path)` drops the catalog (replaces mcpfs "remount").

## Multi-tenant isolation

Mounts, the tool registry, sessions, catalogs and caches belong to one `Bash`.
Nothing MCP-related is process-wide. HTTP servers use that instance's
`HttpClient`, so allowlist, credentials and hooks are the tenant's own. All
I/O is async on the caller's task.

## Authentication

mcpfs reads a bearer token from an environment variable. Bashkit uses
[Credential Injection](../security/credential-injection.md) scoped to the
server URL: the header is added below the sandbox on every request, and the
token never appears in the VFS, env, argv, scripts or errors. `401`/`403`
becomes `authentication required: status N`. OAuth consent flows stay in the
host, which passes the token as a credential or supplies an authenticated
`McpClient`.

## Limits

Per mount `McpLimits`, lower than mcpfs because tenants share a process:
50,000 nodes (mcpfs 262,144), 16 MiB catalog bytes (64 MiB), 256 entries /
4 MiB resource cache per server (16 MiB). Unchanged from mcpfs: 8 MiB tool
arguments, 64 KiB help, 120 s discovery timeout (also cut by the `exec` timeout). Tool calls and
resource reads default to mcpfs's 5 s but are set per mount (`tool_timeout`,
`resource_timeout`; #3188), since real tools run longer. They override the
`HttpClient` default (at most 600 s) and stay capped by the `exec` deadline. On
timeout the HTTP client sends `notifications/cancelled`, as rmcp does for
mcpfs; host clients can through `McpClient::request_with_timeout`. Threats
TM-MCP-001 to TM-MCP-014 in [Threat Model](../security/threat-model.md);
behavior differences in [Limitations](../operations/limitations.md) L-MCP-001.

## Events

Approved by the user on 2026-12-27. mcpfs has no events, so this part has no
parity oracle; names, option grammar and `--help` follow the tools. Code in
`src/mcpfs/events/`.

Based on SEP-3415 (extension `io.modelcontextprotocol/events`, protocol
revision 2026-07-28).

- **A subscription is a running command**: `events/<type>/subscribe` prints
  events as lines of JSON until it is stopped, or what is waiting with
  `--once`. Rejected: a log file whose creation subscribes (`touch`/`rm`), and
  one whose reading subscribes. Both hide state, need a writable mount or a
  background task between `exec` calls, and let one reader disturb another.
  Logs and cursors are ordinary files the script names.
- **At least once.** The cursor file moves only when the lines before it have
  been taken: from a pipe when its reader consumed them, from a held
  destination (`x=$( )`, a redirect of an enclosing script) when the command
  ends. The file is replaced by rename. `Seen` (4,096 id hashes) drops repeats
  after a reconnect.
- **`cursor` on a line** is where to continue after that line. A poll reply has
  one cursor for the batch, so only its last line has the new one.
- **Push if the client can stream, else poll.** `--once` prefers poll, because
  push does not mark the end of a replay (2 s of silence stand for it).
  Webhook-only types are listed, with a README that says they cannot be used.
- **Reader gone.** The loop also waits for its output pipe to close, so that
  `| head -n 1` ends at once and not at the next event. Commands in between
  (`| jq | head -n 1`) notice at their next write, as on Linux.
- **Failures.** An error before the first confirmation ends the command. Later
  ones are retried with backoff (1 s to 30 s, jitter); eight in a row, without a
  connection that held 5 s, end it.
- **Two protocol revisions over HTTP.** Tools keep the 2025-11-25 session of
  mcpfs. Events exist only in the stateless 2026-07-28 revision, so
  `initialize` sends one `server/discover` beside it, and `events/*` requests
  use that revision with its headers (`routing.rs`). A server that speaks only
  the new revision gets it for everything.
- **Streaming HTTP** is a second entry to the same policy steps:
  `HttpClient::post_streaming` after `admit`. A custom `HttpTransport` opts in
  with `supports_streaming`; `McpClient` has the same pair.

What the pipelines needed: scripts, `timeout`, `env` and `eval` write live as a
pipeline stage, `jq` answers value by value, `cut`, `tee`, `sed`, `awk` and
`xargs` read input as it arrives, a redirect on a script (`2>/dev/null`) holds
nothing back, a tool reads stdin only when its
arguments ask for it, and `timeout` returns what a stopped command had written
(`interpreter/timed.rs`), also in the files it had open. The tools buffer stdout as the real ones do, so
the examples say `jq --unbuffered` in the middle of a pipeline.

**Recording.** `examples/mcp-events/server.py` is a stdlib server for the public
guide; `record.py` drives the real CLI on a PTY against it and writes
`site/public/casts/mcp-events.cast`. Record again when the output changes.

## Parity with mcpfs

- `crates/bashkit/tests/mcpfs_parity/corpus.sh` (83 cases: listings, search
  scopes, `--help`, every argument form, output selection, blobs, multipart and
  unreadable resources, skills, write attempts, merged views) runs under real
  mcpfs over FUSE against upstream `tests/mcp_server.py` (`record.sh`) and
  under Bashkit against `FixtureClient`. Stdout and exit codes must match;
  stderr is not compared (kernel errno text).
- `record.sh` rewrites the FUSE driver path to `mcpfs` (what mcpfs VM guests
  and Bashkit print). Goldens are `-text` in `.gitattributes` (one result
  contains CRLF).
- The ported `fuse-single` and `fuse-multi` demos
  (`examples/mcpfs_single.rs`, `examples/mcpfs_multi.rs`) run the upstream
  `show_demo` steps and print the same output as upstream.

## Testing

| Area | Where |
|---|---|
| Ported upstream unit tests (names, tree, scripts executed under Bashkit, help, budget) | `src/mcpfs/**/tests` |
| Wire order, HTTP framing (JSON, batch, SSE) | `src/mcpfs/wire.rs`, `src/mcpfs/http.rs` |
| Parity, laziness, refresh/unmount, live mount, isolation, read-only, invoke paths, limits, argument cap, stuck servers, capabilities, auth, allowlist | `tests/integration/mcpfs_tests.rs` |
| Events: discovery, cursors, pipelines, reconnects, arguments, hooks, forged lines, hostile descriptors; the built-in client against a real socket and an injected transport | `tests/integration/mcpfs_events_tests.rs` |
| Live stages, `timeout`, `jq` value by value | `tests/integration/live_pipeline_tests.rs` |

CI: "Run mcpfs tests" step and the three examples in the Examples step.

## Host surfaces

- Hooks: `before_mcp_call` also gates `subscribe`, as tool `events/<type>`
  (a tool name cannot contain `/`); `after_mcp_call` does not see events.
- Hooks: `before_mcp_call` (rewrite/cancel arguments) and `after_mcp_call`
  (redact/fail results), fired by the `mcpfs` builtin; cancel output is the
  mcpfs error JSON with exit 1.
- `BashTool::builder().mcp_mount`: prompt line from configuration only (no
  discovery); clones share one catalog via `McpMount::share_catalog`.
- CLI (`mcpfs` feature): `--mcp [NAME=]URL`, `--mcp-mount PATH`,
  `--mcp-bearer-env [NAME=]VAR`, `--mcp-tool-timeout SECONDS`,
  `--mcp-resource-timeout SECONDS`; URLs join the allowlist, tokens become
  credentials. The private-address block is off only when every named server
  is on a loopback address (and without `--http-allow-all`): the allowlist then
  holds nothing whose name could be pointed at an internal host.
- Python `mcp=[...]` and Node `mcp: [...]`, same dict shape
  (`path`, `single`, `servers[{name, url|request, bearer|headers, resources}]`),
  plus `tool_timeout_seconds`/`resource_timeout_seconds` or
  `toolTimeoutMs`/`resourceTimeoutMs`.
  Python `request` is a sync callable; Node `request` runs on the event loop
  through a threadsafe function, so `executeSync()` refuses it (same rule as
  `FileSystem.lazy()`). An optional `stream` pushes events: a sync generator on
  a thread of its own in Python (at most 32 per client; `yield None` lets it
  notice that the reader left), an async generator with an `AbortSignal` in
  Node, pulled one item at a time. `url` servers auto-join the allowlist only when
  `network` is omitted. Mounts survive `reset()` with a fresh catalog.

## Next steps

1. Agent skill section and an eval track measuring the prompt line.
2. Per-server tool policy and Script Analysis of `mcpfs invoke` targets.
3. Nightly oracle workflow re-recording goldens from a pinned mcpfs commit.
4. `Credential::provider` for short-lived tokens.
5. Push for Python and Node callbacks (they poll now).

## Decisions (user, 2026-12-09)

- Feature flag `mcpfs`, off by default; builtin also named `mcpfs`.
- No default mount path: the host always passes one, as the mcpfs CLI requires
  a mountpoint.
- Tools are exposed by default (mcpfs behavior).
- One-to-one scripts and contracts with mcpfs, proven by comparable tests.

## See also

- [Virtual Filesystem](../foundations/vfs.md), mount stack and remote round-trip rules
- [Credential Injection](../security/credential-injection.md)
- [HTTP Transport](../security/http-transport.md)
- [Markkit and Fetchkit Builtins](../runtimes/markkit-fetchkit-builtins.md), why `mcp` servers never run inside the sandbox
- [Threat Model](../security/threat-model.md)
- User guide: `crates/bashkit/docs/mcpfs.md` (rustdoc `mcpfs_guide`, site `/docs/mcpfs`)
