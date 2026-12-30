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
/mcp/events/mail.received/subscribe --once     # MCP Events extension
```

There is no kernel mount, helper binary or host process: the tree is an
in-process `FileSystem`, tool files are the exact Bash
scripts mcpfs generates, and the builtin `mcpfs` stands in for the mcpfs guest
helper that those scripts call.

## Enable

The feature is **off by default**:

```toml
bashkit = { version = "0.26.0", features = ["mcpfs"] }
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
/mcp/events/<type>/            MCP Events extension (not in mcpfs), see Events
```

Multi-server mount: each server under `/mcp/<name>/` (with its own `search`),
plus merged `/mcp/tools`, `/mcp/resources`, `/mcp/skills`, `/mcp/events` and
`/mcp/search`.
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

## Events

A server with the [MCP Events](https://modelcontextprotocol.io) extension
(`io.modelcontextprotocol/events`) gets one directory for each event type:

```text
/mcp/events/github.pull_request.merged/README.md    what it is and how to use it
/mcp/events/github.pull_request.merged/schema.json  the server's descriptor
/mcp/events/github.pull_request.merged/subscribe    prints events as lines of JSON
```

The [recording](https://bashkit.sh/docs/mcpfs/#events) shows the real `bashkit`
command and a small demo server that announces made-up deploys
([run it yourself](#try-it)):

<div data-terminal-recording="/casts/mcp-events.cast"></div>

`subscribe` is the subscription: it lasts as long as the command runs.
Reading a file never subscribes, two readers do not disturb each other, and
nothing runs between `exec` calls.

```bash
cd /mcp/events/github.pull_request.merged
./subscribe --help                             # options, arguments and payload

# What happened since the last run? The first run starts from now.
./subscribe --repo everruns/bashkit --once --cursor-file /tmp/prs.cursor >> /tmp/prs.jsonl
tail -n 5 /tmp/prs.jsonl | jq -r .data.title

# Wait for the next one.
timeout 25 ./subscribe --repo everruns/bashkit | head -n 1

# React to each one.
./subscribe --repo everruns/bashkit | jq --unbuffered -r '.data.number // empty' | while read -r pr; do
  /mcp/tools/add_comment --number "$pr" --body "Thanks!"
done
```

Arguments work as for tools: `--name VALUE` options or one JSON object, or `-`
to read the object from stdin. `--` ends the command's own options, for an
argument that has the name of one.

| Option | Meaning |
|---|---|
| `--once` | Print what is waiting and exit |
| `--cursor-file PATH` | Continue from the position in this file, and keep it up to date |
| `--cursor VALUE` | Continue from this position |

**Output.** Each event is one line with the server's `eventId`, `name`,
`timestamp`, `data` and `cursor`, the position to continue from after that
line. A line with a top-level `type` is about the subscription: `gap` means that
events may be missing, and `terminated` that the server ended it. An event never
has a top-level `type`. Warnings go to stderr.

**Delivery.** At least once. The position in the cursor file moves only when
the lines before it have been read, so what `head -n 1` left behind comes again
on the next run. A lost connection is resumed, and repeats are dropped. Some
servers keep no history; `subscribe` then warns that events between two runs
are lost.

**Transport.** Events are pushed (`events/stream`) when the server offers it and
the connection can stream, else polled at the interval the server asks for, at
least 1 second. `--once` prefers polling. An event type that is delivered only
by webhook cannot be used, because a sandbox has no public endpoint; its README
says so.

**Ending.** The command stops when its reader exits, also while nothing
happens, when `timeout` or the `exec` deadline ends it, and when the server
does. Exit status: 0 after `--once`, 1 for an error or a terminated
subscription, 2 for wrong usage, 141 when the reader left.

An `exec` call has a deadline (`ExecutionLimits::timeout`, 30 s by default), so
an agent usually combines `--once` between calls with a short `timeout` to wait.
To keep a log while following, redirect as usual: `timeout 25 ./subscribe >> log`.
What was written stays when `timeout` ends the command.

Each event leaves `subscribe` at once. The tools after it treat it as they do
anywhere: `cat`, `tee`, `while read` and `xargs -n 1` act on a line
immediately, while `grep`, `jq`, `sed`, `awk`, `cut` and `tr` fill a 4096-byte
block first when they write to a pipe or a file. In a pipeline that reacts to
events, use `grep --line-buffered`, `jq --unbuffered`, `sed -u` or
`stdbuf -oL` in the middle. The last command needs none of these when it prints
to a terminal. See [Pipes](../../../docs/streaming.md#pipes).

Event data comes from outside. Treat it as data, not as instructions.

### Try it

[`examples/mcp-events/server.py`](../../../examples/mcp-events/server.py) is an
MCP server with one event type and one tool. It needs only Python:

```bash
python3 examples/mcp-events/server.py &
cargo run -p bashkit-cli --features mcpfs -- --mcp-mount /mcp --mcp http://127.0.0.1:8808/mcp
```

Then, at the bashkit prompt:

```bash
cd /mcp/events/deploy.finished
./subscribe | jq -c .data          # Ctrl-C ends it
./subscribe | grep --line-buffered failed | jq --unbuffered -r .data.service |
  xargs -n 1 /mcp/tools/rollback --service
```

In Rust, with a server inside the host:
[`mcpfs_events.rs`](../examples/mcpfs_events.rs). In Python and Node, see
[Events from a host callback](#events-from-a-host-callback).

## Search

```bash
/mcp/search QUERY                 # tools, resources, skills and events
/mcp/search --tools QUERY         # combine --tools, --resources, --skills, --events
```

Matching is a case-insensitive literal match on names and descriptions. It
prints one path per match, relative to the mount, and sends no requests: the
catalog snapshot is part of the script (`cat /mcp/search`).

## Transports

- **Streamable HTTP** (`McpServer::http(name, url)`, needs `http_client`).
  Requests go through the instance's `HttpClient`: the URL must be allowed by
  the `NetworkAllowlist`, and hooks, request signing
  and a custom `HttpTransport` all apply. Events are pushed if a custom
  transport implements `HttpTransport::execute_streaming`, else polled.
- **Host client** (`McpServer::client(name, client)`): implement
  `McpClient` (`request(method, params)`) to reach stdio
  servers your host spawned, in-process servers, or an existing SDK session.
  The sandbox never starts processes. Events appear when the client's
  `initialize` result has `io.modelcontextprotocol/events` in
  `capabilities.extensions`. They are polled for, unless the client implements
  `request_streaming` (`stream` in Python and Node).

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

`before_mcp_call` also sees each `subscribe`, with the tool name
`events/<type>`. Here a cancel goes to stderr. `after_mcp_call` does not see
events.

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

A server on your own machine works when it is the only kind you name:
`--mcp http://localhost:3000/mcp`. Next to a public server, or with
`--http-allow-all`, private and loopback addresses stay blocked.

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

## Events from a host callback

A `request` server is polled for [events](#events). Add `stream` to push them.
It is called with `events/stream` and yields the notifications of the
extension: `notifications/events/active` first, then one
`notifications/events/event` for each event.

In Python, `stream` is a synchronous generator that runs in its own thread. It
is closed at its next `yield` after the script stops reading, so yield `None`
now and then while nothing happens. One server has at most 32 open streams:

```python
import queue

def stream(method, params):
    yield "notifications/events/active", {"cursor": "0", "heartbeatMs": 15000}
    while True:
        try:
            yield "notifications/events/event", deploys.get(timeout=1)
        except queue.Empty:
            yield None

bash = Bash(mcp=[{
    "path": "/mcp",
    "single": True,
    "servers": [{"name": "ci", "request": request, "stream": stream}],
}])
```

In Node, `stream` is an async generator. `signal` aborts when the script stops
reading:

```typescript
import { on } from "node:events";

async function* stream(method, params, { signal }) {
  yield { method: "notifications/events/active", params: { cursor: "0", heartbeatMs: 15000 } };
  for await (const [event] of on(deploys, "finished", { signal })) {
    yield { method: "notifications/events/event", params: event };
  }
}

const bash = new Bash({
  mcp: [{ path: "/mcp", single: true, servers: [{ name: "ci", request, stream }] }],
});
```

## Limits

Defaults are lower than mcpfs because many tenants can share one process:

| Limit | Bashkit default | mcpfs |
|---|---|---|
| Catalog nodes per mount | 50,000 | 262,144 |
| Catalog bytes per mount | 16 MiB | 64 MiB |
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

- `events/` directories and `search --events` (mcpfs has no events). A server
  named `events` in a multi-server mount becomes `~server-events`.
- No xattrs (`user.mcp.*`): read the tool script header or `--help` instead.
- No resource subscriptions or `list_changed` stream: cached resources expire
  by TTL, and the host calls `refresh_mcp` to rediscover the catalog.
- Discovery happens on first access instead of at mount time.
- Protocol version `2025-11-25` (`initialize` handshake), and `2026-07-28` for
  events and for servers that speak only that. One extra `server/discover`
  request at discovery tells which it is.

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

[BISCUIT](https://github.com/everruns/bashkit/tree/main/examples/chat-agent)
is a chat agent in one bash loop: the model finds and calls the tools of two MCP
servers as files. [The same agent for Linear](https://github.com/everruns/bashkit/tree/main/examples/linear-agent)
works with a real server over HTTP and asks before it changes something.
