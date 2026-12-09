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

Parity with real mcpfs is tested, not assumed: see
[Parity with mcpfs](#parity-with-mcpfs).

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

### Authentication

mcpfs has two auth inputs: a bearer token from an environment variable
(`MCPFS_BEARER_TOKEN`, or `--bearer-token-env VAR` per named server) for HTTP,
and whatever the stdio child process does itself. It has no OAuth flow; the
host refreshes the token and remounts. Bashkit keeps the same model and puts
the secret where the sandbox cannot read it.

| Server kind | How auth works | Who refreshes |
|---|---|---|
| HTTP, static token or API key | Existing [Credential Injection](../security/credential-injection.md): `.credential("https://mcp.example.com", Credential::bearer(token))` (or `Credential::header` for API-key headers). The `Authorization` header is added below the sandbox on every MCP request; a script-supplied header is replaced. | Host replaces the credential |
| HTTP, short-lived token (OAuth access token) | `Credential::provider(async fn) -> Credential`, a new variant called per request (cached until the returned expiry). One implementation covers MCP and `curl`. | Host's provider, e.g. its OAuth client's refresh logic |
| HTTP, OAuth with user consent | Out of scope for the sandbox, as in mcpfs (no browser, no redirect listener). The host runs the MCP authorization flow (protected-resource metadata, PKCE) with its own SDK and supplies the resulting token through the provider above. On `401 WWW-Authenticate`, the call fails with exit 1 and `authentication required for server 'docs'`; the host can listen with `after_mcp_call` and re-auth. | Host |
| Host client (`McpClient`) | The host's client is already authenticated (stdio env, SDK session, mTLS, in-process). Bashkit sees no secret at all. | Host |

Rules:

- Tokens are never in the VFS, shell env, argv, generated scripts,
  `mcpfs info`, help, errors, traces, or snapshots.
- Credentials are scoped by URL pattern like any credential rule, so a token
  for `docs` never reaches `crm`, even on the same host with another path.
- `http://` endpoints with a credential are refused at build time unless the
  host sets `allow_insecure_credentials` (mcpfs only warns).
- The CLI takes `--mcp docs=https://host/mcp --mcp-bearer-env docs=VAR`,
  reading the token from the host env at startup, mirroring mcpfs
  `--bearer-token-env`.
- Per-tenant: credentials live in that `Bash`'s `HttpClient`; two tenants
  mounting the same server with different users see different catalogs and
  never share a session.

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

### Making it obvious to the LLM

mcpfs relies on the model discovering the tree with `ls` and `--help`. That
works, but it costs turns, and a model that does not know the mount exists will
never look. Bashkit adds guidance that costs no network and no startup time:

- **Tool prompt line.** When a `Bash` has MCP mounts, `BashTool::system_prompt()`
  and `help()` gain one generated line from configuration only, e.g.
  `MCP servers at /mcp: docs, crm. Find: /mcp/search QUERY. Use: ls
  /mcp/<server>/tools, then <tool> --help, then <tool> --name value.` Server
  names and the optional per-server `description` the host sets are the only
  inputs; no catalog is fetched to build it.
- **Same help as mcpfs.** `tools/<name> --help` prints name, description,
  schema and named options exactly as mcpfs does, with a JSON example built
  from the schema. Usage errors end with `see: <tool> --help`.
- **Errors that teach.** Unknown option, missing required field, or wrong
  type names the field and the expected JSON type. A tool listed but hidden by
  policy says so instead of "No such file".
- **Agent skill.** The bashkit agent skill (`skills/`) gets an MCP section with
  the three-step pattern (search, help, invoke) and `jq` idioms for structured
  output.
- **Measured, not guessed.** A `bashkit-eval` track runs tasks that need an
  MCP tool or resource against a fixture server (find the right tool, pass
  nested JSON, page through results, read a resource) and reports success rate
  and turns with and without the prompt line, so the guidance is kept only if
  it helps.

Everything above is additive: the files, paths, help text and outputs stay
identical to mcpfs.

### Bindings and configuration

One option set, the same names in every surface (snake_case in Rust and
Python, camelCase in Node, kebab-case flags in the CLI):

| Option | Scope | Default | mcpfs equivalent |
|---|---|---|---|
| `path` | mount | required | mountpoint argument |
| `layout` | mount | `multi` (`single` when one server and asked) | single vs `--server` syntax |
| `name` | server | required | `--server NAME` |
| `url` | server | one of `url` / `client` | `URI` (Streamable HTTP) |
| `client` / `request` | server | one of `url` / `client` | `stdio://` (host spawns instead) |
| `description` | server | none | n/a (prompt line only) |
| `resources` | server | `[]` | `--resource URI` (concrete template instances) |
| `tools` | server | `all` (`none`, or a name list) | n/a |
| `timeout` | server | 5 s, capped by `exec` deadline | 5 s |
| `limits` | mount | nodes 50k, catalog 8 MiB, cache 4 MiB / 256, TTL 30 s, response 4 MiB, args 1 MiB, concurrency 8 | 262,144 / 64 MiB / 16 MiB / 256 / 30 s / 16 MiB / 8 MiB / 8 |
| `shared_catalog` | server | none | n/a |
| auth | server | none | `MCPFS_BEARER_TOKEN`, `--bearer-token-env` (see Authentication) |
| hooks | `Bash` | none | n/a (`before_mcp_call`, `after_mcp_call`) |

| Surface | Shape |
|---|---|
| Rust | `McpMount::builder().server(McpServer::http("docs", url).tools(McpToolPolicy::All))...build()`, `BashBuilder::mcp_mount(path, mount)`, live `bash.mount_mcp()` / `unmount()` |
| Python | `Bash(mcp=[McpMount("/mcp", servers=[McpServer.http("docs", url, bearer=token), McpServer.client("crm", request=async_fn)])])`, `bash.mount_mcp(...)`; `McpServer.from_session(name, mcp.ClientSession)` adapts the official Python SDK |
| Node / TS | `new Bash({ mcp: [{ path: '/mcp', servers: [{ name: 'docs', url, bearer }, { name: 'crm', request: async (method, params) => ... }] }] })`, `bash.mountMcp(...)`; `fromMcpClient(name, client)` adapts `@modelcontextprotocol/sdk` |
| Browser WASM | host-client servers only (`request` callback) |
| CLI | `bashkit --mcp-mount /mcp --mcp docs=https://host/mcp --mcp-bearer-env docs=VAR` (HTTP only) |
| `BashTool` (all bindings) | same options; the prompt line appears automatically |

Binding `bearer` / `headers` options are sugar for credential injection rules
scoped to the server URL, so they never reach the sandbox either.
Host-client callbacks are async and follow the `LazyFs` binding rules: Node
rejects synchronous entry points (`executeSync`, `bash.readFile`) that would
deadlock the event loop; Python calls coroutines on the binding's loop. Binding
READMEs, type stubs (`.pyi`, `.d.ts`) and the
[binding parity table](../foundations/vfs.md) update with the feature.

## Parity with mcpfs

Goal: one-to-one scripts and contracts. Every script in the parity corpus must
print the same bytes and exit code under real mcpfs (FUSE + real Bash) and
under Bashkit.

- **Shared fixture server.** A Rust port of mcpfs `tests/mcp_server.py`
  (Apache-2.0, attribution in `NOTICE`): same catalog, same `--fixture-name`
  variants, served over Streamable HTTP and in-process. The nightly oracle
  runs the original Python fixture under real mcpfs and the port under
  Bashkit, so a fixture drift also shows up as a diff. Its catalog covers what the contract
  needs: paginated tools/resources, names that need every encoding rule
  (`~empty`, `~opaque`, `~suffix`, `~value`, percent escapes, hashed overlong
  names), cross-server collisions, skills with supporting files and digests,
  multipart and blob resources, tools with structured, text, multi-block and
  error results, schemas with every argument type.
- **Corpus.** `tests/mcpfs_parity/*.sh`: listings (`find`, `ls -la`),
  `cat`/`wc -c`/`head` of resources and skills, `--help`, every argument form
  (named, `=`, JSON arg, stdin, `-`, `--`, `--pretty`), output selection,
  error exit codes, `search` with each scope flag.
- **Goldens in PR CI.** Expected stdout/exit per script is committed
  (`tests/mcpfs_parity/expected/`), produced by real mcpfs. PR CI runs the
  corpus through Bashkit only and diffs against goldens: no FUSE, no mcpfs
  build on the PR path.
- **Oracle job.** A nightly (and manual) workflow builds mcpfs at a pinned
  commit on `ubuntu-latest` with `fuse3`, mounts the fixture server, runs the
  same corpus under real Bash, and fails if output differs from the goldens.
  `--update-goldens` rewrites them when we bump the pinned commit. Same pattern
  as the [Debian oracle scoreboard](../operations/testing.md).
- **Known differences** are explicit: a short allowlist file
  (`tests/mcpfs_parity/differences.tsv`, script + reason), starting with
  xattrs (`getfattr` vs `mcpfs info`) and the prompt line. Anything else that
  differs fails.

## Testing and CI

| Area | Tests |
|---|---|
| Discovery | Lazy per server and namespace: `ls /mcp` = 0 requests; first `ls /mcp/docs/tools` = initialize + N pages; repeat = 0; merged view triggers only missing servers; concurrent first access shares one request; pagination caps; slow server does not block another (`CountingFs`-style call budgets in `tests/integration/mcpfs_round_trip_tests.rs`) |
| Search | Case-insensitive literal match on names and descriptions; scope flags combine; default = all; merged-view paths on multi-server mounts; skills resolve to `SKILL.md`; empty result exits 0 with no output; zero requests once catalogs are loaded; `refresh` picks up a changed catalog |
| Names | Every encoding rule round-trips; hostile names (`..`, `/`, NUL, control bytes, overlong) never escape the mount (proptest + `mcpfs_catalog_fuzz` libFuzzer target) |
| Tools | Argument grammar matrix, output selection, exit codes, deadline and cancellation, concurrency cap, `before_mcp_call` deny/rewrite, tool policy |
| Auth | Token reaches only its server's URL pattern; never visible via `env`, `cat`, `mcpfs info`, errors, traces; provider refresh; 401 message |
| Isolation | Two tenants, same server, different credentials: different catalogs, separate sessions, no cache bleed; shared catalog only with an explicit key |
| Startup | Zero client calls during `Bash::build`; build-time bench case with a mount configured |
| Limits | Each cap trips with a clear error and leaves the tenant usable |
| Bindings | Python `pytest` and Node `ava` suites: HTTP server, callback server, SDK adapters, sync-entry refusal (Node), option validation |
| Parity | Golden corpus (PR CI) + nightly mcpfs oracle (above) |

All of it runs in the existing CI jobs with `--features mcpfs` added to the
feature-slice matrix; nothing needs network (fixture over in-process
`HttpTransport` or localhost).

## Documentation

- **User guide** `crates/bashkit/docs/mcpfs.md` (rustdoc `mcpfs_guide`, site
  page `/docs/mcpfs`): what it is, link to
  [openai/mcpfs](https://github.com/openai/mcpfs) and the MCP spec, layout,
  invoking tools, search, auth, limits, differences from mcpfs.
- **Site article** `docs/mcp.md`: "Give your agent MCP servers as files", with
  Rust, Python and Node snippets; linked from `docs/llm-tools.md`,
  `docs/filesystem.md`, `docs/networking.md`, and the start pages.
- **Binding READMEs** (Python, Node) get a short MCP section and option table.
- **Rustdoc** on `McpMount`, `McpServer`, `McpClient`, `McpToolPolicy`.
- **Threat model** entries in [Threat Model](../security/threat-model.md) and the
  public `crates/bashkit/docs/threat-model.md`; limitation rows (xattrs,
  notifications stream) in Limitations.
- `CHANGELOG.md` entry; this concept flips to `Implemented`.

## Examples

### Ported mcpfs examples

Every upstream example has a Bashkit counterpart that runs the upstream demo
script unchanged, only with the mount path fixed to `/mcp`, against the ported
fixture, and must print the same output as upstream:

| Upstream | Bashkit | Demo script (verbatim) |
|---|---|---|
| `examples/fuse-single`, `examples/qemu-single` | `crates/bashkit/examples/mcpfs_single.rs` | `ls`, `search --tools 'return the arguments'`, `dd` of `resources/foo/a/b/c`, `cat skills/org/demo/SKILL.md`, `tools/do_stuff --foo 7` |
| `examples/fuse-multi`, `examples/qemu-multi` | `crates/bashkit/examples/mcpfs_multi.rs` | servers `alpha` and `beta`: per-server `ls`, merged `search`, `tools/alpha:do_stuff --foo 7`, `tools/beta:do_stuff --foo 8`, `tools/beta_only --foo 9` |

FUSE and QEMU variants collapse into one Bashkit example each: they differ
only in the kernel transport, which Bashkit does not have. The demo scripts are
copied into `crates/bashkit/examples/mcpfs/` (with the upstream path and
commit noted at the top), embedded with `include_str!`, and are also entries in
the parity corpus, so the nightly oracle checks them against real mcpfs. Python
(`examples/mcpfs_single.py`, `examples/mcpfs_multi.py`) and Node
(`examples/mcpfs_single.mjs`, `examples/mcpfs_multi.mjs`) variants run the
same scripts through the bindings. All of them run in the CI examples jobs.

### Bashkit-specific examples

- `crates/bashkit/examples/mcpfs.rs`: self-checking smoke over the in-tree
  fixture (list, search, help, invoke with JSON + `jq`, read a resource and a
  skill, credential injection, policy denial); runs in the CI Examples job.
  `LIVE_URL=https://developers.openai.com/mcp` adds a real public server, by
  hand.
- `examples/mcpfs_agent.py`: an agent using `BashTool` with the OpenAI docs
  MCP server mounted; `examples/mcpfs_sdk_client.mjs`: Node with an
  `@modelcontextprotocol/sdk` stdio server passed in as a host client.
- Both binding examples run in the existing examples CI jobs against the
  fixture server; the live variants stay opt-in.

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

1. Fixture MCP server (port of mcpfs `tests/mcp_server.py`), parity corpus
   including the upstream example scripts, goldens recorded from real mcpfs,
   nightly oracle workflow. Lands first so every later PR is checked against it.
2. Catalog model, name encoding, read-only lazy filesystem over the fixture as
   a host client; feature `mcpfs`; discovery call budgets; fuzz target.
3. `mcpfs` builtin (`invoke`, `search`, `info`, `refresh`), stub fast path,
   argument grammar, output selection, hooks, tool policy, Script Analysis.
4. Streamable HTTP over `HttpClient`, credential injection integration,
   `Credential::provider`, limits, security tests.
5. Skills extension (manifests, digests, `resources/directory/read`).
6. Prompt line, agent skill section, eval track.
7. Python and Node bindings with SDK adapters, CLI flags, ported mcpfs
   examples (Rust, Python, Node) plus Bashkit-specific ones, user
   guide, site article, threat model, CHANGELOG.

## Decisions (user, 2026-12-09)

- Feature flag `mcpfs`, off by default.
- No default mount path: the host always passes one, as the mcpfs CLI
  requires a mountpoint argument. Examples use `/mcp`.
- Tools are exposed by default (mcpfs behavior). `McpToolPolicy` and
  `before_mcp_call` remain for hosts that want to restrict them.

## See also

- [Virtual Filesystem](../foundations/vfs.md), mount stack, `LazyFs`, remote round-trip rules
- [Credential Injection](../security/credential-injection.md), how HTTP servers authenticate
- [Tool Contract](tool-contract.md), where the prompt line is added
- [HTTP Transport](../security/http-transport.md), the egress path built-in transport uses
- [Script Analysis](script-analysis.md), static view hosts use to gate tool calls
- [Markkit and Fetchkit Builtins](../runtimes/markkit-fetchkit-builtins.md), why `mcp` servers never run inside the sandbox
- [Threat Model](../security/threat-model.md)
