# bashkit-cli

Command-line interface for running bash scripts in a sandboxed virtual
filesystem. One binary, three modes.

## Modes

| Invocation | Mode |
|------------|------|
| `bashkit -c '…'` | Execute command string, print stdout/stderr, exit |
| `bashkit script.sh` | Execute script file |
| `bashkit` | Interactive shell (REPL) |

Mode is detected from arguments, `-c` wins, then positional script,
otherwise REPL.

## Script arguments and stdin

Trailing arguments become positional parameters, following bash: after
`-c '…'` the first one is `$0` and the rest are `$1`…; for a script file
`$0` is the script path and every trailing argument is positional.

```bash
bashkit -c 'echo "$0 got $# args: $1"' myname alpha beta
# myname got 2 args: alpha
bashkit deploy.sh staging --dry-run
```

Piped stdin is forwarded to the script, so filters work as usual:

```bash
echo 'one line' | bashkit -c 'grep -c line'
```

One-shot mode reads stdin to EOF *before* execution (capped at 10 MiB),
rather than lazily when a command asks for it, and only when stdin is not
a terminal. The selected execution timeout bounds this read; pass
`--no-stdin` to skip forwarding an inherited pipe.

Output streams as it is produced, so a long script is observable while it
runs and a run stopped by a resource limit keeps what it already printed.

## Install

From crates.io:

```bash
cargo install bashkit-cli
```

Prebuilt binary via [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall):

```bash
cargo binstall bashkit-cli
```

### Build features

| Feature | Default | Effect |
|---------|---------|--------|
| `interactive` | on | Interactive REPL (rustyline, signal-hook, terminal_size) |
| `python` | on | `python`/`python3` builtin via Monty |
| `cpython` | off | `python`/`python3` as real CPython 3.14 in a WebAssembly sandbox (replaces Monty when both are on) |
| `cpython-native` | off | `cpython` compiled to native code at build time: ~4x faster calls, needs executable memory |
| `sqlite` | on | `sqlite`/`sqlite3` builtin via Turso (BETA upstream) |
| `realfs` | off | `--mount-ro` / `--mount-rw` host filesystem mounts |
| `mcpfs` | off | `--mcp` MCP servers mounted as files ([guide](../crates/bashkit/docs/mcpfs.md#cli)) |
| `markkit` | off | `markkit` command: documents to Markdown ([guide](markkit-fetchkit.md)). From 0.27 |
| `fetchkit` | off | `fetchkit` command: web pages to Markdown ([guide](markkit-fetchkit.md)). From 0.27 |

[Optional commands](optional-commands.md) compares this with the Rust, Python and
Node packages.

Build without interactive (library-only deps):

```bash
cargo build -p bashkit-cli --no-default-features
```

## Defaults

Builtins enabled out of the box:

- **Git** (`git`), real repositories on the VFS and on mounted folders, see [Git](git.md)
- **Python** (`python`, `python3`), embedded via [Monty](https://github.com/pydantic/monty) (requires `python` feature)
- **SQLite** (`sqlite`, `sqlite3`), embedded via [Turso](https://github.com/tursodatabase/turso) (requires `sqlite` feature). The CLI auto-injects `BASHKIT_ALLOW_INPROCESS_SQLITE=1` so the runtime opt-in is satisfied transparently.

Disabled by default (security):

- **HTTP** (`curl`, `wget`), network access stays blocked unless explicitly enabled

Disable per-run:

| Flag | Effect |
|------|--------|
| `--http-allow-all` | Enable curl/wget with unrestricted outbound access (trusted scripts only) |
| `--no-http` | Force-disable curl/wget builtins |
| `--no-git` | Disable git |
| `--no-python` | Disable python/python3 builtins |
| `--no-sqlite` | Disable sqlite/sqlite3 builtins |
| `--no-stdin` | Do not forward the host's stdin to the script |

## Execution limits

Command and script modes use the typed `Standard` profile and start from
sandboxed default execution limits:
10,000 commands, 10,000 iterations per loop, 1,000,000 total loop iterations,
and a 30 second execution timeout. Interactive mode uses the typed
`Interactive` profile, so counting limits and the execution timeout are
effectively unlimited while secure memory, managed-VFS, network, parser, and
embedded-runtime defaults remain on.

Override with:

| Flag | Meaning |
|------|---------|
| `--profile hardened\|standard\|interactive` | Select the baseline explicitly (per-field flags below still override it) |
| `--max-commands N` | Max commands per run |
| `--max-loop-iterations N` | Max iterations in a single loop |
| `--max-total-loop-iterations N` | Max iterations across all loops |
| `--max-live-intermediate-bytes BYTES` | Working memory that the commands may hold at a time (default 32,000,000, hardened 8,000,000) |
| `--max-file-size BYTES` | Largest file, also when read from a mounted host directory (default 10,000,000, hardened 2,000,000) |
| `--max-total-file-bytes BYTES` | Max bytes over all in-memory files |
| `--max-file-count N` | Max number of in-memory files |
| `--timeout SECONDS` | Wall-clock execution timeout; also the limit of each embedded Python and SQLite run (default 30) |
| `--http-timeout SECONDS` | Longest single HTTP request, 1 to 600 (default 30, hardened 10); `curl --max-time` overrides it |
| `--http-max-response-bytes BYTES` | Largest single HTTP answer (default 10 MiB, hardened 2 MiB). `git clone` of a large repository needs more |

## Host filesystem mounts (`realfs` feature)

By default the VFS is in-memory, scripts cannot reach the host. With
`realfs`:

| Flag | Effect |
|------|--------|
| `--mount-ro HOST[:VFS]` | Overlay host dir as read-only |
| `--mount-rw HOST[:VFS]` | Overlay host dir as read-write |

Omit `:VFS` to overlay at VFS root. Both flags repeat.

```bash
bashkit --mount-ro /path/to/project -c 'ls /'
bashkit --mount-ro /data:/mnt/data -c 'wc -l /mnt/data/*.csv'
bashkit --mount-rw /tmp/out:/mnt/out script.sh
```

**Warning.** `--mount-rw` breaks the sandbox boundary, scripts can modify
host files. Prefer `--mount-ro` unless writes are required.

## MCP servers as files (`mcpfs` feature)

```bash
cargo install bashkit-cli --features mcpfs
export CRM_TOKEN=...
bashkit --mcp-mount /mcp --mcp crm=https://crm.example/mcp --mcp-bearer-env crm=CRM_TOKEN \
  -c '/mcp/search --tools contact'
```

`--mcp [NAME=]URL` (repeatable) adds a Streamable HTTP server and its URL to
the network allowlist; one server mounts at the root, several under their
names. `--mcp-mount PATH` is required (no default). `--mcp-bearer-env
[NAME=]VAR` injects the token from the host environment; scripts never see it.
`--mcp-tool-timeout` and `--mcp-resource-timeout` (seconds, default 5) allow
slower servers; raise `--timeout` with them.
A server on your own machine (`--mcp http://localhost:3000/mcp`) works unless a
public one is named beside it.

Servers with the MCP Events extension can be followed live. Ctrl-C ends the
subscription:

```bash
bashkit --mcp-mount /mcp --mcp https://ci.example/mcp
$ cd /mcp/events/deploy.finished
$ ./subscribe | jq -c .data
```

See the [mcpfs guide](../crates/bashkit/docs/mcpfs.md), which has a
[recording](../crates/bashkit/docs/mcpfs.md#events).

## Interactive shell

Run `bashkit` with no arguments. The REPL uses `rustyline` for line editing
and reuses the same sandbox as `-c`. Lightweight deps, no SQLite, no
crossterm.

### Features

- Emacs / vi line editing, in-memory history (1 000 entries)
- Multiline input, unterminated quotes, `if`/`for`/`while`/`case`/functions
  reprompt with PS2 until closed
- Ctrl-C cancels the running command (propagates via the cancellation token);
  at an empty prompt it clears the line
- Ctrl-D exits the shell
- `exit [N]` exits via an `on_exit` hook (works from pipelines and
  conditionals: `echo bye; exit 1`)
- Streaming output, stdout/stderr flushed as produced
- TTY detection: `[ -t 0 ]`, `[ -t 1 ]`, `[ -t 2 ]` all return true
- Tab completion, builtins, aliases, `$VAR`, VFS paths (directories get
  trailing `/`)
- Fish-style history hints inline (dim gray); accept with right arrow
- `COLUMNS`, `LINES` exported from the real terminal size; `SHLVL`
  incremented from parent

### Prompt (PS1 / PS2)

Default `PS1`: `\u@bashkit:\w\$ ` (e.g. `user@bashkit:~$ `). Override with
`export PS1='…'`. `PS2` (continuation) defaults to `> `.

Supported escapes:

| Escape | Meaning |
|--------|---------|
| `\u` | Username (`$USER`) |
| `\h` | Short hostname (up to first `.`) |
| `\H` | Full hostname |
| `\w` | Working directory, `~` for `$HOME` |
| `\W` | Basename of cwd |
| `\$` | `$` for non-root, `#` if `EUID=0` |
| `\n` `\r` `\a` `\e` | Newline, CR, bell, ESC |
| `\[` `\]` | Non-printing sequence markers (ANSI codes) |
| `\\` | Literal backslash |

### Startup file

Sources `~/.bashkitrc` from the VFS on startup if present. Put it on the
host and expose it via `--mount-rw /path:/home/user` (or `--mount-ro` for a
read-only rc). Typical contents: aliases, `PS1`, environment.

### Not implemented (by design)

- Job control (`bg`/`fg`/`jobs`), no real processes
- History expansion (`!!`, `!N`), complexity vs. value
- Persistent history file, would leak across sessions, breaks isolation
- `exec`, excluded for security

## Examples

Text processing:

```bash
bashkit -c 'echo "hello world" | tr a-z A-Z'
# HELLO WORLD
```

Python (default):

```bash
bashkit -c 'python3 -c "print(2 + 2)"'
# 4
```

Monty ships to crates.io (as the `bashkit-monty` fork today), so `python` is a default CLI feature and
`cargo install bashkit-cli` ships it. Releases published before that stripped
the feature at publish time; if you are on one of those, install from main:

```bash
cargo install --git https://github.com/everruns/bashkit --package bashkit-cli --features python --force
```

Git on the VFS:

```bash
bashkit -c '
git config --global user.name "Ada"
git config --global user.email "ada@example.com"
git init /repo
cd /repo
echo "# readme" > README.md
git add README.md
git commit -m "init"
git log --oneline
'
```

SQLite (default):

```bash
bashkit -c "sqlite :memory: 'SELECT 1 + 2'"
# 3

bashkit -c "sqlite -header /tmp/notes.sqlite '
  CREATE TABLE IF NOT EXISTS notes(id INTEGER PRIMARY KEY, body TEXT);
  INSERT INTO notes(body) VALUES (\"hello\");
  SELECT * FROM notes;
'"
```

Disable a builtin:

```bash
bashkit --no-python -c 'python --version'
# python: command not found

bashkit --no-sqlite -c "sqlite :memory: 'SELECT 1'"
# sqlite: command not found
```

Run a script file:

```bash
bashkit script.sh arg1 arg2
```

Interactive shell:

```bash
bashkit
user@bashkit:~$ echo hi
hi
user@bashkit:~$ exit
```

Mount host workspace read-only and inspect:

```bash
bashkit --mount-ro "$PWD:/mnt/repo" -c 'wc -l /mnt/repo/**/*.rs'
```

Tighten limits for an untrusted script:

```bash
bashkit --max-commands 1000 --timeout 5 untrusted.sh
```

## Error handling

Stack backtraces are suppressed. Panics emit a single sanitized line
(`bashkit: internal error: …`), no paths, line numbers, or dependency
versions.

## See also

- [`docs/security.md`](security.md), threat model and mitigations
- [`README.md`](../README.md), library usage and features
