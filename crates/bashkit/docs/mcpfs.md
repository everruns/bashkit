# MCP servers as files (mcpfs)

See also: [Live mounts](./live_mounts.md), [Credential injection](./credential-injection.md),
[Networking](../../../docs/networking.md), [Threat model](./threat-model.md)

Bashkit can mount [MCP](https://modelcontextprotocol.io) servers as a
read-only directory tree, with the same interface as
[openai/mcpfs](https://github.com/openai/mcpfs): the same paths and name
encoding, the same generated tool and search scripts, the same argument
grammar and the same output. An agent then uses ordinary shell tools:

```bash
ls /mcp/tools                                  # one executable per MCP tool
/mcp/search --tools invoice                    # search names and descriptions
/mcp/tools/create_invoice --help               # manual generated from the schema
/mcp/tools/create_invoice --customer 42 --amount 9.5 | jq .id
cat /mcp/resources/crm/accounts/42             # resource crm://accounts/42
cat /mcp/skills/billing/SKILL.md               # MCP Skills extension
```

There is no kernel mount, helper binary or host process: the tree is an
in-process `FileSystem`, tool files are the exact Bash
scripts mcpfs generates, and the builtin `mcpfs` stands in for the mcpfs guest
helper that those scripts call.

## Enable

The feature is **off by default**:

```toml
bashkit = { version = "0.25.0", features = ["mcpfs"] }
# Add "http_client" to reach Streamable HTTP servers.
```

## Mount servers

There is no default path; pass one, as with the mcpfs CLI. Nothing connects
until a script touches the mount, so building a `Bash` stays as fast as before.

```rust
use std::sync::Arc;
use bashkit::{Bash, McpMount, McpServer};
# use bashkit::mcpfs::testing::FixtureClient;

# #[tokio::main(flavor = "current_thread")]
# async fn main() -> bashkit::Result<()> {
# let client = Arc::new(FixtureClient::new(""));
// `client` is any `McpClient`; see "Transports" below.
let mut bash = Bash::builder()
    .mcp_mount("/mcp", McpMount::single(McpServer::client("demo", client)))
    .build();

let out = bash.exec("/mcp/tools/do_stuff --foo 7").await?;
assert_eq!(out.stdout, "{\"foo\":7}\n");
# Ok(())
# }
```

| Bashkit | mcpfs CLI |
|---|---|
| `McpMount::single(server)` | `mcpfs mount URI DIR` |
| `McpMount::new().server(a).server(b)` | `mcpfs mount DIR --server a URI --server b URI` |
| `McpServer::resource(uri)` | `--resource URI` |
| `McpMount::limits(McpLimits { .. })` | n/a (lower defaults, see Limits) |
| `bash.mount_mcp(path, mount)`, `bash.unmount(path)` | mount / unmount at runtime |
| `bash.refresh_mcp(path)` | remount to refresh names |

## Layout

Single-server mount:

```text
/mcp/search                    catalog search script
/mcp/tools/<tool>              executable script per tool
/mcp/resources/<scheme>/...    resource contents, e.g. resources/foo/a/b/c = foo://a/b/c
/mcp/skills/<skill>/SKILL.md   MCP Skills extension and skill:// resources
```

Multi-server mount: each server under `/mcp/<name>/` (with its own `search`),
plus merged `/mcp/tools`, `/mcp/resources`, `/mcp/skills` and `/mcp/search`.
Names that collide in a merged view are qualified with the server
(`tools/alpha:do_stuff`, `tools/beta:do_stuff`); unique names stay short
(`tools/beta_only`).

Names follow mcpfs encoding: unsafe bytes, `%` and `~` are percent-encoded,
`~empty`, `~opaque`, `~suffix` and `~value` mark special components, and
overlong components become `~sha256-...`. A server cannot produce a path
outside the mount.

## Tools

Each tool file is a script. Run it like any command, `bash` it, put the
directory on `PATH`, or call it from `find -exec` and `xargs`.

- `--name VALUE` or `--name=VALUE` for each field; booleans may omit the
  value. Strings stay strings; other types are parsed as JSON.
- One JSON object as the only argument, or `-` to read it from stdin. With no
  arguments the object is read from stdin; a tool without parameters sends
  `{}` when stdin is empty.
- `--help` prints the manual built from the input and output schemas.
- `--pretty` indents JSON output.

Output is the result's `structuredContent` as JSON when present, else a single
plain text block as is, else the `content` array as JSON. Exit status is 0 on
success and 1 for a tool error (`isError`), a protocol error (printed as
`{"error":{"message":...}}`) or a usage error.

## Search

```bash
/mcp/search QUERY                 # tools, resources and skills
/mcp/search --tools QUERY         # combine --tools, --resources, --skills
```

Matching is a case-insensitive literal match on names and descriptions. It
prints one path per match, relative to the mount, and sends no requests: the
catalog snapshot is part of the script (`cat /mcp/search`).

## Transports

- **Streamable HTTP** (`McpServer::http(name, url)`, needs `http_client`).
  Requests go through the instance's `HttpClient`: the URL must be allowed by
  the `NetworkAllowlist`, and hooks, request signing
  and a custom `HttpTransport` all apply.
- **Host client** (`McpServer::client(name, client)`): implement
  `McpClient` (`request(method, params)`) to reach stdio
  servers your host spawned, in-process servers, or an existing SDK session.
  The sandbox never starts processes.

## Authentication

mcpfs reads a bearer token from an environment variable. Bashkit keeps the
token out of the sandbox entirely with [credential injection](./credential-injection.md):

```rust,ignore
let bash = Bash::builder()
    .network(NetworkAllowlist::new().allow("https://mcp.example.com"))
    .credential("https://mcp.example.com", Credential::bearer(token))
    .mcp_mount("/mcp", McpMount::single(McpServer::http("crm", "https://mcp.example.com/mcp")))
    .build();
```

The `Authorization` header is added below the sandbox on every MCP request.
Scripts cannot read it through files, the environment, arguments or errors. A
`401`/`403` reply surfaces as `authentication required`. OAuth flows that need
user consent run in the host; pass the resulting token as a credential, or
use a host `McpClient` that is already authenticated.

## Host hooks

`before_mcp_call` sees every tool call (mount, server, tool, arguments) and can
rewrite the arguments or cancel the call; `after_mcp_call` sees the result and
can redact it or turn it into an error. A cancel prints
`{"error":{"message":"cancelled by before_mcp_call hook: REASON"}}` and exits
`1`, the same shape as a server error.

```rust,ignore
use bashkit::hooks::HookAction;

let bash = Bash::builder()
    .mcp_mount("/mcp", mount)
    .before_mcp_call(Box::new(|call| {
        if call.tool == "delete_account" {
            HookAction::Cancel("not allowed for this tenant".into())
        } else {
            HookAction::Continue(call)
        }
    }))
    .build();
```

HTTP hooks (`before_http`/`after_http`) also see every Streamable HTTP request.

## LLM tools

`BashTool::builder().mcp_mount(path, mount)` adds one line to the system prompt
and help that names the servers and the mount and explains `search`,
`TOOL --help` and how to call a tool. The line comes from configuration only, so
building the prompt never connects to a server. Shells that `BashTool` creates
per call share one catalog, so discovery runs once per tool, not once per call.

## CLI

Build with `--features mcpfs` (the default CLI build has `http_client`):

```bash
export CRM_TOKEN=...
bashkit --mcp-mount /mcp --mcp crm=https://crm.example/mcp --mcp-bearer-env crm=CRM_TOKEN \
  -c '/mcp/search --tools contact'
```

`--mcp [NAME=]URL` repeats; one server mounts at the root (mcpfs single
layout), several mount under their names. Each URL is added to the network
allowlist. `--mcp-bearer-env [NAME=]VAR` reads the token from the host
environment and injects it as a credential; the sandbox never sees it.

## Python

Pass `mcp=` to `Bash` or `BashTool` (wheels build with the feature on):

```python
from bashkit import Bash

bash = Bash(mcp=[{
    "path": "/mcp",
    "servers": [{"name": "crm", "url": "https://crm.example/mcp", "bearer": token}],
}])
print(bash.execute_sync("/mcp/crm/search --tools contact").stdout)
```

Each server takes exactly one of `url` (with optional `bearer` or `headers`,
injected by the host) or `request`, a synchronous callable
`request(method, params) -> result` for in-process servers or an SDK session
the host already holds. Raise an exception with an integer `code` attribute for
a JSON-RPC error. `"single": True` mounts one server at the root. `url` servers
are added to the allowlist when `network=` is omitted.

## Node

Pass `mcp` to `new Bash()` or `new BashTool()`:

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({
  mcp: [{ path: "/mcp", servers: [{ name: "crm", url: "https://crm.example/mcp", bearer: token }] }],
});
console.log((await bash.execute("/mcp/crm/search --tools contact")).stdout);
```

The shape matches Python. `request` may return a value or a promise. Servers
with `request` run on the event loop, so they need `execute()`: `executeSync()`
fails fast instead of deadlocking. `url` servers work from both.

## Limits

Defaults are lower than mcpfs because many tenants can share one process:

| Limit | Bashkit default | mcpfs |
|---|---|---|
| Catalog nodes per mount | 50,000 | 262,144 |
| Catalog bytes per mount | 8 MiB | 64 MiB |
| Resource cache per server | 256 entries, 4 MiB | 256 entries, 16 MiB |
| Cache TTL | 30 s or the server's `ttlMs` | same |
| Tool arguments | 8 MiB | same |
| Tool call timeout | 5 s (`tool_timeout`), capped by the `exec` deadline | 5 s, fixed |
| Resource read timeout | 5 s (`resource_timeout`), capped by the `exec` deadline | 5 s, fixed |

Raise the timeouts per mount for servers with slow tools, and give `exec`
enough time too (`ExecutionLimits::timeout`, 30 s by default):

```rust,no_run
# use std::{sync::Arc, time::Duration};
# use bashkit::{McpLimits, McpMount, McpServer, mcpfs::testing::FixtureClient};
# let client = Arc::new(FixtureClient::new(""));
let mount = McpMount::single(McpServer::client("reports", client)).limits(McpLimits {
    tool_timeout: Duration::from_secs(120),
    ..Default::default()
});
```

| | Tool calls | Resource reads |
|---|---|---|
| Rust `McpLimits` | `tool_timeout` | `resource_timeout` |
| Python mount key | `tool_timeout_seconds` | `resource_timeout_seconds` |
| Node mount key | `toolTimeoutMs` | `resourceTimeoutMs` |
| CLI | `--mcp-tool-timeout SECONDS` | `--mcp-resource-timeout SECONDS` |

They replace the HTTP client's own default for Streamable HTTP servers, up to
10 minutes. When a request to such a server times out, Bashkit sends
`notifications/cancelled`, so the server can stop work nobody waits for; if the
`exec` deadline ends the script first, nothing is sent. A Rust `McpClient` can
do the same by overriding `request_with_timeout`. Python and Node `request`
callbacks are not told: a Node callback keeps running after the timeout, and a
Python one blocks until it returns, so the timeout cannot interrupt it.

A tripped limit fails the access with an error that names it; the instance
stays usable. HTTP response sizes are also capped by
`HttpLimits`.

## Differences from mcpfs

- No xattrs (`user.mcp.*`): read the tool script header or `--help` instead.
- No resource subscriptions or `list_changed` stream: cached resources expire
  by TTL, and the host calls `refresh_mcp` to rediscover the catalog.
- Discovery happens on first access instead of at mount time.
- Protocol version `2025-11-25` (`initialize` handshake).

Parity is tested: `tests/mcpfs_parity/corpus.sh` runs under real mcpfs over
FUSE and under Bashkit, and stdout and exit codes must match
(`tests/mcpfs_parity/record.sh` regenerates the goldens).

## Examples

[`examples/mcpfs_single.rs`](../examples/mcpfs_single.rs) and
[`examples/mcpfs_multi.rs`](../examples/mcpfs_multi.rs) port the upstream
`fuse-single` and `fuse-multi` demos and print the same output:

```bash
cargo run -p bashkit --features mcpfs --example mcpfs_single
cargo run -p bashkit --features mcpfs --example mcpfs_multi
```

[BISCUIT](https://github.com/everruns/bashkit/tree/main/contrib/llm/examples/chat-agent)
is a chat agent in one bash loop: the model finds and calls the tools of two MCP
servers as files.
