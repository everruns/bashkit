# Optional commands

Most Bashkit commands work with no setup. Some are off until the host turns them
on, because they add size, need a decision about access, or run another language.
A script cannot turn them on.

There are two kinds:

- **Built-in options** are part of Bashkit. You turn them on with a Cargo feature
  in Rust, or an argument in Python and Node.
- **Add-ons** (`markkit`, `fetchkit`, `llm`) are separate crates. Bashkit without
  them contains none of their code. They are for Rust hosts today.

## What is available where

| Commands | Rust | Python | Node | CLI |
|---|---|---|---|---|
| [`jq`, `yq`](../crates/bashkit/docs/jq.md) | feature `jq` | on | on | on |
| [`git`](git.md) | feature `git` | no | no | on |
| [`ssh`, `scp`, `sftp`](../crates/bashkit/docs/ssh.md) | feature `ssh` | no | no | no |
| [`python`, `python3`](../crates/bashkit/docs/python.md) | feature `python` | `python=True` | `python: true` | on |
| [`ts`, `typescript`, `node`, `deno`, `bun`](builtin_typescript.md) | feature `typescript` | `typescript=True` (`BashTool`) | `typescript: true` | no |
| [`sqlite`, `sqlite3`](../crates/bashkit/docs/sqlite.md) | feature `sqlite` | `sqlite=True` (`Bash`) | `sqlite: true` | on |
| [`mcpfs`](../crates/bashkit/docs/mcpfs.md) | feature `mcpfs` | `mcp=[...]` | `mcp: [...]` | feature `mcpfs` |
| [`vi`](terminal.md) | feature `terminal` | in a `Terminal` | in a `Terminal` | no |
| [`markkit`](markkit-fetchkit.md) | crate `bashkit-markkit` | no | no | no |
| [`fetchkit`](markkit-fetchkit.md) | crate `bashkit-fetchkit` | no | no | no |
| [`llm`](llm-command.md) | crate `bashkit-llm` | no | no | no |

`curl`, `wget` and `http` are always there, but reach nothing until you allow
hosts. See [Networking](networking.md). In Rust they also need the feature
`http_client`.

## Rust

A built-in option takes two steps: the Cargo feature compiles it, and a call on
the builder turns it on.

```bash
cargo add bashkit --features git,sqlite
```

```rust,no_run
use bashkit::{Bash, GitConfig};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .git(GitConfig::new().author("Agent", "agent@example.com"))
    .sqlite()
    .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
    .build();
bash.exec("git init /repo").await?;
# Ok(())
# }
```

| Feature | Builder call |
|---|---|
| `jq` | none, the feature is enough |
| `git` | `.git(GitConfig::new())` |
| `ssh` | `.ssh(SshConfig::new().allow("host"))` |
| `python` | `.python()` and the variable `BASHKIT_ALLOW_INPROCESS_PYTHON=1` |
| `typescript` | `.typescript()` |
| `sqlite` | `.sqlite()` and the variable `BASHKIT_ALLOW_INPROCESS_SQLITE=1` |
| `mcpfs` | `.mcp_mount("/mcp", mount)` |
| `terminal` | none, but `vi` runs only in a `Terminal` |

`python` and `typescript` also need `bashkit::MeteredAllocator` as the program's
global allocator. Their guides show a complete program.

### Add-ons

An add-on also takes two steps: add its crate, then register the command. Take
`bashkit` from the same source, so that all use one copy:

```toml
[dependencies]
bashkit = { git = "https://github.com/everruns/bashkit" }
bashkit-markkit = { git = "https://github.com/everruns/bashkit" }
```

```rust,no_run
use bashkit::Bash;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .builtin("markkit", Box::new(bashkit_markkit::Markkit))
    .build();
bash.exec("markkit extract report.pdf --file").await?;
# Ok(())
# }
```

[markkit and fetchkit](markkit-fetchkit.md) and [The llm command](llm-command.md)
have the full setup, with network access and secrets.

## Python

The package already contains what it supports. Pass an argument to turn it on:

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

## Node

```typescript
import { Bash } from "@everruns/bashkit";

const bash = new Bash({ python: true, typescript: true, sqlite: true });
console.log(bash.executeSync("sqlite :memory: 'SELECT 1 + 2'").stdout); // 3
```

## CLI

`git`, `jq`, `python` and `sqlite` are on. Turn some off for one run with
`--no-git`, `--no-python` or `--no-sqlite`. MCP servers need a build with the
feature:

```bash
cargo install bashkit-cli --features mcpfs
```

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
