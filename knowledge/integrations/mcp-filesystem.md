---
type: Subsystem Design
title: MCP Filesystem
description: Proposed native mounting of MCP servers as a read-only tree of resources, skills and executable tools, mcpfs-compatible.
tags:
  - bashkit
  - filesystem
  - mcp
  - network
---

# MCP Filesystem (mcpfs-compatible mounts)

## Status
Proposed (design only, nothing implemented). Feature `mcpfs`, off by default (user, 2026-12-09).

## Context

[openai/mcpfs](https://github.com/openai/mcpfs) (Apache-2.0, `publish = false`,
"developer demo, not production ready") exposes MCP servers as a read-only
filesystem through Linux FUSE or vhost-user virtio-fs:

```text
/mnt/mcp/search                         # catalog search script
/mnt/mcp/tools/search_docs              # executable Bash script per MCP tool
/mnt/mcp/resources/foo/a/b/c            # resource foo://a/b/c
/mnt/mcp/skills/demo/SKILL.md           # MCP Skills extension
/mnt/mcp/docs/tools/...                 # per-server tree on multi-server mounts
```

An agent then uses ordinary Unix tools: `ls tools/`, `tools/x --help`,
`tools/x --query 'streaming' --limit=1 | jq`, `cat resources/...`,
`grep -l pricing skills/*/SKILL.md`. Tool scripts call a helper binary that
sends JSON arguments to the daemon over a private ioctl ABI, keyed by inode.

That is exactly the interface Bashkit agents already speak. Bashkit cannot
reuse mcpfs as is: it needs a kernel mount (FUSE / VM), runs a real Bash and a
host helper binary, discovers every server eagerly at mount time (the README
warns a slow server delays startup), and owns its own HTTP/TLS stack
(`rmcp` + `reqwest` with native-tls). None of that fits an in-process,
multi-tenant, fast-start sandbox.

## Decision

Implement the mcpfs **interface** natively in Bashkit: same path layout, same
name encoding, same tool argument grammar and output selection, so scripts and
prompts written for mcpfs run unchanged. Implement the **mechanics** with
Bashkit's own pieces: a lazy read-only `FileSystem`, the interpreter's
existing command-stub dispatch, the per-`Bash` `HttpClient`, and host-supplied
MCP clients. Do not depend on mcpfs crates.

```rust
let mcp = McpMount::builder()
    // Streamable HTTP through this Bash's HttpClient (allowlist, credential
    // injection, signing, before_http hooks).
    .server("docs", McpServer::http("https://developers.openai.com/mcp"))
    // Anything else (stdio, in-process, custom auth) is a host client.
    .server("crm", McpServer::client(Arc::new(MyCrmClient::new(tenant))))
    .build();

let bash = Bash::builder()
    .network(NetworkAllowlist::new().allow("https://developers.openai.com"))
    .mcp_mount("/mcp", mcp)
    .build();
```

```bash
ls /mcp                                  # docs crm search tools resources skills
/mcp/docs/tools/search_openai_docs --query 'Responses API' --limit=1 | jq .
cat /mcp/crm/resources/crm/accounts/42
/mcp/search --tools invoice
```

### Layout and names

Follow mcpfs exactly (its README "Files and names" section is the spec):

- Multi-server layout is the default because Bashkit always names servers:
  `/<mount>/<server>/{tools,resources,skills}`, merged
  `/<mount>/{tools,resources,skills}` views, and `/<mount>/search`. Merged-view
  collisions use mcpfs rules (`tools/docs:search`, skill directory prefixes, the
  `~server-` prefix for servers named `search`, `tools`, `resources`, `skills`).
  `McpMount::single(server)` gives the mcpfs single-server layout.
- Resource URIs keep scheme, authority and `/` segments; unsafe bytes, `%`, `~`
  and dot segments use uppercase percent encoding; `~empty`, `~opaque`,
  `~suffix`, `~value` and SHA-256 names for overlong components. This encoding
  is also the path-safety boundary (see Security): a server can never produce
  `..`, `/` inside a component, NUL, or a name that fails `validate_path`.
- Skills: MCP Skills extension manifests plus `skill://` resources under
  `skills/`, digests and sizes verified on read, other schemes under
  `skills/~scheme/<scheme>/`.
- Prompts, sampling, elicitation and interactive OAuth have no mapping (same as
  mcpfs). Server-initiated requests are answered with a JSON-RPC error.
- The tree is read-only: every mutation returns `PermissionDenied`
  (`ReadOnlyFs` semantics). Users who want scratch copies `cp` out to `/tmp`.

xattrs do not exist in Bashkit, so metadata mcpfs puts in `user.mcp.*` is
served by `mcpfs info PATH` (JSON: uri, name, description, mime type, input and
output schema, skill frontmatter and digest).

### Executing tools: a command stub, not a new interpreter hook

Reading `tools/<name>` returns a generated shell stub, the same mechanism
`RootFs` uses for `/usr/bin/*` (`STUB_MARKER` + `stub_command`):

```sh
#!/bin/sh
# bashkit mcp tool: search_openai_docs
# Search the OpenAI developer docs.
# Input schema: {"type":"object","properties":{"query":{...}}}
exec mcpfs invoke "$0" "$@"
```

- `mcpfs` is a builtin registered with the `mcpfs` feature (feature and
  builtin share the upstream name). `mcpfs invoke PATH ARGS...`
  resolves `PATH` through this `Bash`'s filesystem (mount table, symlinks,
  `cd`), finds the tool handle the MCP mount owns for that node, parses
  arguments and calls the tool. It is the in-process counterpart of the mcpfs
  guest helper binary, also named `mcpfs`, whose `invoke TOOL_PATH` and
  `search SEARCH_SCRIPT` subcommands the generated scripts call; same names,
  same subcommands, no ioctl.
- Because the file is an ordinary script, every indirect form works without
  special cases: `./search_docs`, `bash tools/x`, `env tools/x`,
  `find tools -exec {} --help \;`, `xargs`, `command -v`, PATH entries
  (`PATH=/mcp/tools:$PATH; search_docs --query x`).
- The interpreter gets a fast path next to the existing `stub_command` check
  that recognizes the MCP marker and dispatches straight to the builtin
  without parsing the stub.
- A user-written file containing the marker is harmless: it can only reach
  tools mounted in the same `Bash`, which the script could call directly.
- `mcpfs` also provides `search` (backs `/<mount>/search`), `info`, and
  `refresh` (drop the cached catalog and rediscover, replacing mcpfs "remount
  to refresh names").

Rejected: a new `FileSystemExt::executable(path)` trait method. It would need
forwarding through `FollowFs`, `MountableFs`, `ReadOnlyFs` and per-execution
wrappers, and `bash tools/x` / `source` would still read the content and need
a stub anyway.

Argument grammar and output are mcpfs-identical: `--name VALUE`,
`--name=VALUE`, one JSON object argument, JSON on stdin (empty stdin sends `{}`
for parameterless object schemas), `-` forces stdin, `--` separates
`--help`/`--pretty` field names, string fields stay strings, other types parse
as JSON. Output is `structuredContent` when present, else the single
unannotated text block verbatim, else the `content` array as JSON (`--pretty`
to indent). Exit codes: 0 success, 1 tool error (`isError`) or JSON-RPC error
(diagnostic JSON on stdout as mcpfs prints it), 2 usage error. A tripped
`exec` deadline ends the call like any other command.
Help is generated from the schema and capped at 64 KiB like mcpfs.

Conformance: vendor the mcpfs Python fixture server's catalog as a recorded
JSON fixture (no Python in Bashkit CI) and assert our `find /mcp` listing,
`--help` text and tool outputs match mcpfs byte for byte.

### Laziness and startup

Fast startup is a top product feature, so the mount costs nothing until a
script touches it.

- `McpMount::build()` and `.mcp_mount()` allocate a struct. No connection,
  no `initialize`, no discovery. `Bash` build time is unchanged (a test pins zero
  client calls during build, and a `Bash::build` bench case with a mount).
- `ls /mcp` is answered from configuration: server names plus the merged view
  directories and `search`. No round trip.
- Discovery is per server and per namespace, on first access: listing
  `/mcp/docs/tools` runs `initialize` (once per session) and paginated
  `tools/list` for `docs` only. mcpfs discovers all servers and all namespaces
  before the mount appears; here a slow `crm` never delays `docs`.
- Merged views and `search` need every server's catalog, so they trigger the
  remaining discoveries concurrently on first use.
- Resource bytes are fetched on first read (`resources/read`), cached under
  mcpfs TTL rules (30 s, or the resource's shorter `ttlMs`). A tool call clears
  that server's content cache, as mcpfs does.
- Concurrent first accesses to one namespace or resource share one request
  (the `LazyFs` request-sharing pattern).

Implementation reuses `LazyFs` machinery where it fits (bounded caches,
in-flight sharing, listing validation) but is its own `FileSystem`: mcpfs
needs typed nodes (tool handles, hard-linked skill files, `~value` entries)
that `LazyProvider`'s plain listings cannot carry.

### Multi-tenant isolation

Bashkit's main target is many tenants in one process. Rules:

- **Everything mutable is per mount.** MCP sessions (`Mcp-Session-Id`),
  catalogs, content caches, in-flight tables and counters live in the
  `McpMount` owned by one `Bash`. Nothing is in a process-wide static.
- **Credentials never leave the tenant's own path.** HTTP servers authenticate
  through this `Bash`'s `HttpClient` credential injection (placeholder or
  injection mode), so tokens are not in the VFS, env, argv, help text,
  `mcpfs info`, errors or traces. Host clients carry their own credentials.
- **Catalog sharing is opt-in and explicit.** A host serving thousands of
  tenants against one public server can pass
  `McpServer::http(url).shared_catalog(&cache, "docs-v1")`, an `Arc`'d
  immutable catalog keyed by a host-chosen scope string. Bashkit never infers
  sharability: tool lists can differ per user's auth, so the default is no
  sharing. Shared entries hold names and schemas only, never content or
  session state.
- **Budgets are charged to the tenant.** Catalog and content bytes count
  against the mount's own caps and the `Bash`'s `FsLimits` retained-content
  accounting, so one tenant's huge catalog cannot starve another.
- **Scheduling.** All MCP I/O is async on the caller's task: no blocking pool,
  no extra runtime, no threads. A slow server costs the calling tenant's
  `exec` deadline, never a co-tenant's worker.

### Transports

1. **Built-in Streamable HTTP** over `HttpClient`. `POST` JSON-RPC, accept
   `application/json` or a request-scoped `text/event-stream` response.
   `HttpTransport` returns buffered bodies, which is enough because
   request-scoped SSE ends with the response. The standalone `GET` notification
   stream (resource subscriptions, `list_changed`) is out of scope for v1;
   TTLs and `mcpfs refresh` cover freshness.
2. **Host client** (`McpClient` trait), one method:
   `async fn request(&self, method: &str, params: Value) -> Result<Value, McpError>`
   plus an optional `notify`. Bashkit owns the protocol logic (handshake,
   pagination, skills manifests, result selection). Hosts use it for stdio
   servers (spawned by the host, never by the sandbox), in-process servers,
   OAuth clients, or an existing SDK session.

Own minimal client instead of `rmcp`: we need four methods plus pagination,
every byte must go through `HttpClient` policy, `rmcp` brings its own transport
stack and tokio features, and it moves fast (mcpfs pins `=3.6.0`; 3.13 is
current). Revisit if the protocol surface we need grows.

Native and WASM: the core has no tokio-multi-thread or TLS dependency, so it
builds wherever `HttpClient` / host transports do, including the browser
package (host client only).

### Remote round trips

Every MCP request is a network round trip, so the
[remote backend rules](../foundations/vfs.md) apply:

- After discovery, `stat`, `read_dir`, `walk`, globbing, `find`, `tree`,
  `ls -R` and `search` cost zero requests: the catalog is in memory. `walk` is
  implemented natively over it.
- Listing metadata is authoritative. Resource sizes come from the listing (0
  when the server gave none, as in mcpfs) and are updated after the first read.
- No `SearchCapable` provider in v1: index answers must be authoritative, and
  resource contents are not local. `grep -r` over `resources/` costs one
  `resources/read` per file, bounded by the fetch caps below. Catalog search is
  `/<mount>/search`.
- Call budgets are pinned with `CountingFs`-style tests: `ls /mcp` = 0
  requests, `ls /mcp/docs/tools` = 1 `initialize` + N pages, second listing = 0.

### Host hooks and gating

Tools can change remote state, so hosts need a gate:

- `before_mcp_call` / `after_mcp_call` interceptors (server, tool, JSON
  arguments / status), modelled on `before_http`. A host can deny, rewrite
  arguments, or require approval. `before_http` still fires for the HTTP
  request underneath.
- Per-server tool policy: `tools(McpToolPolicy::All | None | Only([...]))`,
  default `All` like mcpfs. `None` hides `tools/` entirely (read-only
  knowledge mounts).
- [Script Analysis](script-analysis.md) reports `mcpfs invoke` targets and
  commands resolved under a configured MCP mount as tool invocations so
  permission prompts can show "calls `crm/delete_account`".

### Bindings

| Surface | Shape |
|---|---|
| Rust | `McpMount::builder()`, `BashBuilder::mcp_mount(path, mount)`, live `bash.mount_mcp()` / `unmount()` |
| Python | `Bash(mcp={"/mcp": [McpServer.http("docs", url), McpServer.client("crm", request=async_fn)]})`, `bash.mount_mcp(...)`; adapter `McpServer.from_session(name, mcp.ClientSession)` for the official Python SDK |
| Node / TS | `bash.mountMcp('/mcp', { servers: [{ name: 'docs', url }, { name: 'crm', request: async (method, params) => ... }] })`; adapter `fromMcpClient(name, client)` for `@modelcontextprotocol/sdk` |
| Browser WASM | host-client servers only |
| CLI | `bashkit --mcp docs=https://host/mcp` (HTTP only; tokens from env via credential injection, never argv) |

Host-client callbacks are async and follow the `LazyFs` binding rules: Node
rejects synchronous entry points (`executeSync`, `bash.readFile`) that would
deadlock the event loop; Python calls coroutines on the binding's loop. Binding
READMEs and parity tables update with the feature.

## Security

Proposed threat IDs, registered in the threat model when implemented:

| Threat | Mitigation |
|---|---|
| Hostile catalog names escape the mount or break paths | mcpfs encoding is total; every component re-checked with `validate_path`; no `/`, `\`, NUL, `.`/`..`; overlong names hashed |
| Catalog or response exhaustion | Per mount: 50,000 nodes, 8 MiB catalog bytes, 4 MiB content cache / 256 entries, 4 MiB per response, 1 MiB tool arguments, 64 KiB help; all lower than mcpfs defaults (262,144 nodes, 64 MiB, 16 MiB) because many tenants share a process. Also capped by `HttpLimits` and `FsLimits`. Configurable down, and up only by the host |
| Slow or stuck server | Each request's timeout = min(5 s mcpfs default, remaining `exec` deadline); cancellation propagates; at most 8 concurrent requests per mount |
| Unbounded request count | Pagination capped (pages and cursor bytes); `grep -r` re-fetch bounded by cache and per-`exec` request budget |
| SSRF through resource URIs | URIs are names only; Bashkit never dereferences `http(s)://` resource URIs itself, it asks the MCP server. Server URLs pass the allowlist like any request |
| Credential leakage | Credentials injected below the sandbox; redacted from errors, traces, `mcpfs info`, help |
| Cross-tenant leakage | No process-wide mutable state; shared catalogs only via an explicit host key and only immutable names/schemas |
| Server-driven actions (sampling, elicitation, roots) | Not advertised in client capabilities; server requests get a JSON-RPC error |
| Prompt injection in descriptions or content | Out of scope (data for the model); hosts gate tool calls with `before_mcp_call` |
| Tool side effects on timeout | Documented: a timed-out tool may have run (same as mcpfs) |
| Spoofed tool stub | Stub resolves only against the same `Bash`'s mounts; grants nothing new |

Snapshots: the mount is excluded from VFS snapshots (like the `RootFs` layer);
restoring a snapshot leaves MCP mounts as configured on the new `Bash`.

## Plan (PR-sized steps)

1. Catalog model, mcpfs name encoding, read-only `McpFs` over an in-process
   fake `McpClient`; feature `mcpfs`; layout conformance fixture; round-trip
   call budgets.
2. `mcpfs` builtin (`invoke`, `search`, `info`, `refresh`), stub fast path,
   argument grammar and output selection with mcpfs parity tests,
   `before_mcp_call` / `after_mcp_call`, Script Analysis.
3. Streamable HTTP client over `HttpClient` (JSON + buffered SSE), credential
   injection, limits, security tests, fuzz target for catalog decoding and
   name encoding.
4. Skills extension (manifests, digests, `resources/directory/read`).
5. Python and Node bindings with SDK adapters, CLI `--mcp`, examples, user
   guide (`crates/bashkit/docs/`), threat model entries.

## Decisions (user, 2026-12-09)

- Feature flag `mcpfs`, off by default.
- No default mount path: the host always passes one, as the mcpfs CLI
  requires a mountpoint argument. Examples use `/mcp`.
- Tools are exposed by default (mcpfs behavior). `McpToolPolicy` and
  `before_mcp_call` remain for hosts that want to restrict them.

## See also

- [Virtual Filesystem](../foundations/vfs.md), mount stack, `LazyFs`, remote round-trip rules
- [Credential Injection](../security/credential-injection.md), how HTTP servers authenticate
- [HTTP Transport](../security/http-transport.md), the egress path built-in transport uses
- [Script Analysis](script-analysis.md), static view hosts use to gate tool calls
- [Markkit and Fetchkit Builtins](../runtimes/markkit-fetchkit-builtins.md), why `mcp` servers never run inside the sandbox
- [Threat Model](../security/threat-model.md)
