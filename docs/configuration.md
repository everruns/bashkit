# Sandbox configuration & limits

Every Bashkit binding runs scripts inside the same sandbox: an in-memory virtual
filesystem, no `fork`/`exec`, no host access, and hard resource ceilings. This
page covers the knobs that shape that sandbox, resource limits, the filesystem,
identity, and the network allowlist. The Rust builder is the reference API; the
Python and JavaScript bindings expose the same options through constructor
arguments (see the notes at the end).

## Resource limits

Use a named profile when you want one coherent baseline across execution,
session memory, the managed VFS, network, and compiled embedded runtimes:

```rust
use bashkit::{Bash, ExecutionLimits, ExecutionProfile, ExecutionProfileName};

let profile = ExecutionProfile::builder(ExecutionProfileName::Hardened)
    .execution_limits(
        ExecutionLimits::new()
            .max_commands(5_000) // explicit per-field override
            .max_stdout_bytes(512 * 1024),
    )
    .build()?;

let mut bash = Bash::builder().profile(profile).build();
# Ok::<(), bashkit::ExecutionProfileError>(())
```

The closed names are:

- `Standard`, current secure library defaults; the default profile.
- `Hardened`, tighter limits across every resource family. The isolated VFS
  stays writable under tighter quotas.
- `Interactive`, current REPL intent: relaxed execution/session counters,
  with secure memory, VFS, network, and runtime defaults unchanged.

Profiles never enable network access. Apply a network allowlist explicitly.
Call `profile(...)` before fine-grained builder methods; later calls are
intentional overrides. A custom `FileSystem` owns its own quota contract and
replaces the profile's managed-VFS limits.

Limits are enforced while the script runs, a script that exceeds one is
terminated, not allowed to exhaust the host. Set them with `ExecutionLimits`:

```rust
use bashkit::{Bash, ExecutionLimits};

let limits = ExecutionLimits::new()
    .max_commands(1000)
    .max_loop_iterations(10000)
    .max_function_depth(16);

let mut bash = Bash::builder().limits(limits).build();
```

Some commands have a limit of their own, so that one short line cannot fill
memory. Reaching it is an error, never a silently shortened result:

| Limit | Default | What it bounds |
|-------|---------|----------------|
| `max_seq_lines` | 100,000 | Lines one `seq` prints |
| `max_seq_output_bytes` | 1 MB | Bytes one `seq` prints; raise it with `max_seq_lines` |
| `max_awk_output_bytes` | 10 MB | Bytes one `awk` prints, held in memory until it ends |

`max_function_depth` can be raised to 100. Higher values act as 100, because
each level uses native memory (roughly 0.4 MB in a debug build). WebAssembly
builds stay at 16.

## Session limits

`ExecutionLimits` reset on every `exec()` call. Session limits count across all
calls on one `Bash` instance, so a tenant cannot dodge the per-call caps by
splitting work into many small calls:

| Limit | Default | Rust | Python | Node |
|-------|---------|------|--------|------|
| `exec()` calls | 1,000 | `SessionLimits::max_exec_calls` | `max_exec_calls=` | `maxExecCalls` |
| Total commands | 100,000 | `SessionLimits::max_total_commands` | `max_session_commands=` | `maxSessionCommands` |

When a cap is reached, every later call fails with `session exec() call limit
exceeded (N calls)` (or `session command limit exceeded`). Snapshots carry the
counts, so restoring a snapshot does not reset the budget; `reset()` does, and
also clears the filesystem. A long agent session that sends one call per step
should raise the cap rather than rebuild the instance:

```rust
use bashkit::{Bash, SessionLimits};

let mut bash = Bash::builder()
    .session_limits(SessionLimits::new().max_exec_calls(20_000))
    .build();
```

```python
bash = Bash(max_exec_calls=20_000)
```

```typescript
const bash = new Bash({ maxExecCalls: 20_000 });
```

The `Interactive` profile removes both caps along with relaxing per-call
limits; prefer the explicit option when only the session length matters.

## The filesystem

Scripts see a virtual filesystem, never the host disk. Pick a backend and pass
it to the builder:

```rust
use bashkit::{Bash, InMemoryFs};
use std::sync::Arc;

let mut bash = Bash::builder()
    .fs(Arc::new(InMemoryFs::new()))
    .build();
```

See the [Virtual filesystem](filesystem.md) guide for the layering stack
(`OverlayFs`, `MountableFs`) and the opt-in `realfs` host-mount backend.

## Identity & working directory

```rust
use bashkit::Bash;

let mut bash = Bash::builder()
    .env("HOME", "/home/agent")
    .cwd("/home/agent")
    .username("agent")
    .hostname("sandbox")
    .build();
```

A username must be one path segment, since it names the home directory: not empty,
`.` or `..`, and without `/`, `\` and NUL. Python, Node, the browser package, Java
and C report another one as an error when the shell is made. A shell built in Rust
refuses every script; `bashkit::validate_username` checks a name before.

## Network allowlist

HTTP for `curl`/`wget` requires the `http_client` feature and an explicit
allowlist, outbound requests are denied by default. `http_client` also needs a
rustls crypto backend, `aws-lc-rs` (default) or `ring`. `aws-lc-rs` offers
post-quantum key exchange, `ring` does not:

```rust
use bashkit::{Bash, NetworkAllowlist};

let mut bash = Bash::builder()
    .network(NetworkAllowlist::new().allow("https://api.github.com"))
    .build();
```

See [Networking](networking.md) for per-domain control, and
[Security](security.md) for the full list of sandbox boundaries.

## The timer

The execution timeout, `sleep` and `timeout` wait on a timer. In a browser it
is `setTimeout`. Natively and on WASI, Bashkit uses tokio's when a tokio
runtime is running on the thread that polls it. That runtime must have time
enabled (`enable_time`, or `enable_all`): tokio cannot be asked whether it
is, so a runtime without it panics on the first sleep or timeout.

An embedder that drives Bashkit with an executor of its own gives that
executor's timer to the builder:

```rust,ignore
use std::{future::Future, pin::Pin, time::Duration};

struct HostTimer;

impl bashkit::time::Timer for HostTimer {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(my_executor::sleep(duration))
    }
}

let bash = Bash::builder().timer(HostTimer).build();
```

The timer belongs to that instance. Every sleep and timeout of the instance
waits on it, including a tool request's timeout. Other instances in the
process keep their own timers, and a test may give an instance a fake one.

With no timer (native or WASI outside a tokio runtime, or wasm with neither
WASI nor JS), `sleep` blocks the thread, and the executor's other tasks with
it. It stops at the nearest timeout, so a script cannot outlast one by
sleeping, and within 10 ms of a cancel (`cancel_with`, or the instance's
cancellation token) set from another thread. A timeout is checked only when
Bashkit is polled, so a custom builtin that waits on something that never
wakes its task never times out, and a result that comes back after the
deadline counts as a timeout.

## Other bindings

The Python and JavaScript bindings take the same options as constructor
arguments rather than a builder. These limits have the same meaning in all
three:

| Limit | Rust | Python | Node |
|-------|------|--------|------|
| Iterations over all loops of a call | `ExecutionLimits::max_total_loop_iterations` | `max_total_loop_iterations=` | `maxTotalLoopIterations` |
| Script size in bytes | `ExecutionLimits::max_input_bytes` | `max_input_bytes=` | `maxInputBytes` |
| Working memory of the commands of a call | `ExecutionLimits::max_live_intermediate_bytes` | `max_live_intermediate_bytes=` | `maxLiveIntermediateBytes` |
| Largest HTTP answer | `HttpLimits::max_response_bytes` | `network={"max_response_bytes": n}` | `network: { maxResponseBytes: n }` |
| Filesystem quotas | `BashBuilder::filesystem_limits` | `fs_limits=` | `fsLimits` |
| Read-only filesystem | `BashBuilder::readonly_filesystem` | `readonly_filesystem=` | `readonlyFilesystem` |

For example, in JavaScript:

```typescript
import { Bash, ExecutionProfile } from "@everruns/bashkit";

const bash = new Bash({
  profile: ExecutionProfile.Hardened,
  cwd: "/home/agent",
  env: { HOME: "/home/agent" },
  maxCommands: 1000,
  maxLoopIterations: 10000,
  maxMemory: 64 * 1024 * 1024,
});
```

Python exposes the same selector as an enum:

```python
from bashkit import Bash, ExecutionProfile

bash = Bash(profile=ExecutionProfile.Hardened, max_commands=5_000)
```

The native Node binding and browser-WASM package expose a closed
`ExecutionProfileName` union. C ABI v1 accepts `"profile": "hardened" |
"standard" | "interactive"` in its versioned JSON object and rejects unknown
values. Browser WASM has no network or embedded-runtime surface; C ABI v1 has
no network/runtime callbacks; profiles only cover capabilities each documented
binding supports. Scripted tools always remain logic-only even when a profile
is selected.

The [Python](start-python.md) and [Node](start-node.md) quickstarts show the
per-language constructor options.

## See also

- [Get started](start.md), pick your target and run a first script.
- [Virtual filesystem](filesystem.md), the VFS backends and layering.
- [Networking](networking.md), the HTTP allowlist in depth.
- [Security](security.md), sandbox boundaries and threat model.
