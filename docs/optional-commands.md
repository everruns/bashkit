# Optional commands

Most Bashkit commands work with no setup. Some are off until the host turns them
on, because they add size, need a decision about access, or run another language.
A script cannot turn them on.

There are two kinds:

- **Built-in options** are part of Bashkit. You turn them on with a Cargo feature
  in Rust, or an argument in Python and Node.
- **Add-ons** (`git`, `markkit`, `fetchkit`, `llm`) are separate packages: a crate in
  Rust, an extra in Python, an npm package in Node. Each has a binary of its own,
  so you download only the ones you pick.

## What is available where

| Commands | Rust | Python | Node | CLI |
|---|---|---|---|---|
| [`jq`, `yq`](../crates/bashkit/docs/jq.md) | feature `jq` | on | on | on |
| [`ssh`, `scp`, `sftp`](../crates/bashkit/docs/ssh.md) | feature `ssh` | no | no | no |
| [`python`, `python3`](../crates/bashkit/docs/python.md) | feature `python` | `python=True` | `python: true` | on |
| [`ts`, `typescript`, `node`, `deno`, `bun`](../crates/bashkit/docs/typescript.md) | feature `typescript` | `typescript=True` (`BashTool`) | `typescript: true` | no |
| [`sqlite`, `sqlite3`](../crates/bashkit/docs/sqlite.md) | feature `sqlite` | `sqlite=True` (`Bash`) | `sqlite: true` | on |
| [`mcpfs`](../crates/bashkit/docs/mcpfs.md) | feature `mcpfs` | `mcp=[...]` | `mcp: [...]` | feature `mcpfs` |
| [`vi`](terminal.md) | feature `terminal` | in a `Terminal` | in a `Terminal` | no |
| [`git`](git.md) | crate `bashkit-git` | extra `git` | `@everruns/bashkit-git` | on |
| [`markkit`](markkit-fetchkit.md) | crate `bashkit-markkit` | extra `markkit` | `@everruns/bashkit-markkit` | feature `markkit` |
| [`fetchkit`](markkit-fetchkit.md) | crate `bashkit-fetchkit` | extra `fetchkit` | `@everruns/bashkit-fetchkit` | feature `fetchkit` |
| [`llm`](llm-command.md) | crate `bashkit-llm` | extra `llm` | `@everruns/bashkit-llm` | no |

`curl`, `wget` and `http` are always there, but reach nothing until you allow
hosts. See [Networking](networking.md). In Rust they also need the feature
`http_client`.

In a browser, the package `@everruns/bashkit-wasm` has `git`, `python` and
`typescript` behind imports of their own. See [In the browser](#in-the-browser).

## Rust

A built-in option takes two steps: the Cargo feature compiles it, and a call on
the builder turns it on.

```bash
cargo add bashkit --features sqlite
```

```rust,no_run
use bashkit::Bash;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .sqlite()
    .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
    .build();
bash.exec("sqlite :memory: 'SELECT 1 + 2'").await?;
# Ok(())
# }
```

| Feature | Builder call |
|---|---|
| `jq` | none, the feature is enough |
| `ssh` | `.ssh(SshConfig::new().allow("host"))` |
| `python` | `.python()` and the variable `BASHKIT_ALLOW_INPROCESS_PYTHON=1` |
| `typescript` | `.typescript()` |
| `sqlite` | `.sqlite()` and the variable `BASHKIT_ALLOW_INPROCESS_SQLITE=1` |
| `mcpfs` | `.mcp_mount("/mcp", mount)` |
| `terminal` | none, but `vi` runs only in a `Terminal` |

`python` and `typescript` also need `bashkit::MeteredAllocator` as the program's
global allocator. Their guides show a complete program.

### Rust add-ons

An add-on also takes two steps: add its crate, then register the command. An
add-on has the version of the `bashkit` it works with:

```bash
cargo add bashkit bashkit-git bashkit-markkit
```

`bashkit-llm` is not on crates.io. [Its guide](llm-command.md) shows how to add
it from the repository.

```rust,no_run
use bashkit::Bash;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .command("git", bashkit_git::Git::new().author("Agent", "agent@example.com"))
    .command("markkit", bashkit_markkit::Markkit)
    .build();
bash.exec("git init /repo").await?;
bash.exec("markkit extract report.pdf --file").await?;
# Ok(())
# }
```

This is the form of Bashkit 0.27, the first version with `bashkit-git`. [markkit and fetchkit](markkit-fetchkit.md) also
shows the one for 0.26, and [The llm command](llm-command.md) has the setup with
network access and secrets.

## Python

The package already contains the built-in options. Pass an argument to turn one on:

```python
from bashkit import Bash, BashTool

bash = Bash(python=True, sqlite=True)
print(bash.execute_sync("sqlite :memory: 'SELECT 1 + 2'").stdout)  # 3

tool = BashTool(
    python=True,
    typescript=True,
    env={"BASHKIT_ALLOW_INPROCESS_PYTHON": "1"},  # BashTool asks for this too
)
print(tool.execute_sync("ts -c 'console.log(1 + 2)'").stdout)  # 3
```

### Python add-ons

An add-on takes two steps (from Bashkit 0.27). Install it as an extra, with as
many names as you need:

```bash
pip install "bashkit[markkit,llm]"
```

Then pass the command to each shell that may use it. Installing alone turns
nothing on:

```python
from bashkit import Bash
from bashkit_llm import llm
from bashkit_markkit import markkit

bash = Bash(
    commands=[
        markkit(),
        llm(anthropic_key=key, default_model="claude-sonnet-5.6", max_calls=50),
    ],
    timeout_seconds=300,  # models can take longer than the default of 30
)
bash.execute_sync("markkit extract report.pdf --file | llm 'Summarize'")
```

`BashTool` takes `commands` too, and names the commands in its `help()`.
`bash.add_command("md", markkit())` adds one later, here under another name.
[`git()`](git.md#python) takes the author of commits. With remotes it,
`fetchkit()`, and `markkit()` for URLs, reach only the hosts of
`Bash(network=...)`.
There are wheels for Linux (x86_64, arm64), macOS and Windows (x86_64).

## Node

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({ python: true, typescript: true, sqlite: true });
console.log(bash.executeSync("sqlite :memory: 'SELECT 1 + 2'").stdout); // 3
```

### Node add-ons

An add-on takes two steps (from Bashkit 0.27). Install its package:

```bash
npm install @everruns/bashkit @everruns/bashkit-markkit @everruns/bashkit-llm
```

Then pass the command to each shell that may use it. Installing alone turns
nothing on:

```typescript
import { Bash } from "@everruns/bashkit";
import { llm } from "@everruns/bashkit-llm";
import { markkit } from "@everruns/bashkit-markkit";

const bash = new Bash({
  commands: [
    markkit(),
    llm({ anthropicKey: key, defaultModel: "claude-sonnet-5.6", maxCalls: 50 }),
  ],
  timeoutMs: 300_000, // models can take longer than the default of 30 seconds
});
await bash.execute("markkit extract report.pdf --file | llm 'Summarize'");
```

`BashTool` takes `commands` too, and names the commands in its `help()`.
`bash.addCommand("md", markkit())` adds one later, here under another name.
[`git()`](git.md#node) takes the author of commits. With remotes it, `fetchkit()`,
and `markkit()` for URLs, reach only the hosts of the `network` option. Add-ons
work with `executeSync()`, unlike JavaScript callbacks.

## In the browser

`@everruns/bashkit-wasm` cannot load add-ons. It has other bundles instead, so a
page downloads a command only when it imports it:

| Import | Commands | Options of `Bash` |
|---|---|---|
| `@everruns/bashkit-wasm` | `jq`, `yq`, and `vi` in a `Terminal` | none |
| `@everruns/bashkit-wasm/git` | also `git` | `git: true` |
| `@everruns/bashkit-wasm/runtimes` | also `python` and `ts` | `python: true`, `typescript: true` |

See [Start in the browser](start-browser.md).

## CLI

`git`, `jq`, `python` and `sqlite` are on. Turn some off for one run with
`--no-git`, `--no-python` or `--no-sqlite`. MCP servers, `markkit` and `fetchkit`
need a build with their features. Name the ones you want:

```bash
cargo install bashkit-cli --features mcpfs,markkit,fetchkit
```

`fetchkit`, and `markkit` for URLs, reach the network only with
`--http-allow-all`. The features `markkit` and `fetchkit` come with Bashkit 0.27.

See [CLI](cli.md) for all build features.

## Check what a shell has

```bash
command -v sqlite || echo "sqlite is not turned on"
```

## Something else

Any command can be added from the host:
[Rust](../crates/bashkit/docs/custom_builtins.md),
[JavaScript](custom_builtins_js.md) and [Python](start-python.md). All commands
are listed in the [builtins index](https://bashkit.sh/builtins/).
