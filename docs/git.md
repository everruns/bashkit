# Git

Bashkit ships a sandboxed `git` builtin behind the `git` feature flag. Every
operation runs against the in-memory [virtual filesystem](filesystem.md), there
is no host `~/.gitconfig`, no host credentials, and no network unless you
explicitly allow a remote. Scripts get a familiar `git` workflow; the host stays
isolated.

## Quick start

```rust,no_run
use bashkit::{Bash, GitConfig};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .git(GitConfig::new().author("Ada Lovelace", "ada@example.com"))
    .build();

bash.exec("git init").await?;
bash.exec("echo 'hello' > README.md").await?;
bash.exec("git add README.md").await?;
bash.exec("git commit -m 'first commit'").await?;
bash.exec("git log -n 1").await?;
# Ok(())
# }
```

The commit identity comes from `GitConfig`, not from the host, see
[TM-GIT-002](security.md). With no author configured, Bashkit uses a neutral
virtual identity rather than reading any host config.

## Real git (`git-wasi` feature)

With the `git-wasi` cargo feature, the same `git(GitConfig)` runs upstream git
2.55 compiled to WebAssembly instead of the simulation described below. Every
command git implements in C is available, the output is git's own, and
repositories are real `.git` repositories on the virtual filesystem. git's child
processes run too, so merge, rebase, stash, cherry-pick and local clone, fetch
and push work, and HTTPS remotes go through Bashkit's HTTP client.

```toml
[dependencies]
bashkit = { version = "0.22.0", features = ["git-wasi"] }
```

```rust,no_run
use bashkit::{Bash, GitConfig, NetworkAllowlist};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .git(
        GitConfig::new()
            .author("Ada Lovelace", "ada@example.com")
            .allow_remote("https://github.com/everruns/"),
    )
    .network(NetworkAllowlist::new().allow("https://github.com"))
    .build();

bash.exec("git clone -q https://github.com/everruns/bashkit /src").await?;
bash.exec("cd /src && git log --oneline -n 5").await?;
# Ok(())
# }
```

- **Remotes** must pass both `GitConfig`'s remote allowlist (HTTPS only) and
  the network allowlist. Credentials configured with
  `BashBuilder::credential` are added to each request on the host; git never
  sees them and they never reach `.git/config`.
- **Not run**: programs other than git, so hooks, `!` aliases, editors (use
  `commit -m`), pagers, external diff tools, filters such as git-lfs, and
  signing. `ssh://` and `git://` remotes cannot connect. The executable bit is
  not recorded.
- **Limits per command**: 64 processes, the shell's deadline (at most 120 s),
  256 MB memory per process, 16 MB output; every process counts against the
  execution budget.
- **Speed**: git runs on Wasmtime's portable Pulley interpreter by default.
  `git-wasi-native` compiles it to machine code at build time instead, which
  runs most commands at host-git speed but needs executable memory.
- **License**: the embedded git is GPL-2.0-only and ships in the separate
  `bashkit-git-wasm` crate.

## Supported commands (simulated git)

| Area | Commands |
|------|----------|
| **Local** | `init`, `config`, `add`, `commit -m`, `status`, `log [-n N]` |
| **Branching** | `branch [-d]`, `checkout [-b]`, `diff` (simplified), `reset [--soft\|--mixed\|--hard]` |
| **Remotes** | `remote [-v]`, `remote add/remove` (fully functional) |
| **Remote transfer** | `clone`, `push`, `pull`, `fetch`, validate the URL against the allowlist, then return virtual-mode messages (no network in VFS-only mode) |

`merge`, `rebase`, and `stash` are not yet implemented.

```bash
git init
git config user.name "Ada"
echo "data" > file.txt
git add .
git commit -m "add file"
git status
git checkout -b feature
git log -n 5
```

## Remote operations (simulated git)

Remote transfer commands operate in **virtual mode**: the URL is validated, but
no bytes cross the network. Remotes must be allowlisted explicitly, and only
HTTPS is accepted, no SSH and no `git://`.

```rust,no_run
use bashkit::GitConfig;

let config = GitConfig::new()
    .author("Ada Lovelace", "ada@example.com")
    .allow_remote("https://github.com/everruns/*");
```

A `git push https://evil.example/repo.git` is rejected before any URL parsing
side effects, because the host is not in the remote allowlist.

## Storage model (simulated git)

The simulation uses a simplified on-VFS layout (`.git/HEAD`, `.git/config`,
`.git/index`, `.git/commits`, `.git/refs/heads/<branch>`). It gives full VFS
isolation without a WebAssembly runtime; real repositories need `git-wasi`.

## Security

- **No host config or credentials**: identity is virtual and configurable
  (TM-GIT-002, TM-GIT-004).
- **No repository escape**: every path stays inside the VFS (TM-GIT-005).
- **Remote allowlist**: HTTPS-only, explicit patterns, no implicit network
  (TM-GIT-003).
- **DoS caps**: object count, history depth, and pack size are bounded by the
  filesystem and `log` limits (TM-GIT-007/008/009).

See the [security model](security.md) for the sandbox boundaries that apply to
every builtin.

## See also

- [Virtual filesystem](filesystem.md), where the repository lives.
- [Security](security.md), sandbox boundaries and the `TM-GIT-*` threats.
- Spec: [`knowledge/integrations/git-support.md`](https://github.com/everruns/bashkit/blob/main/knowledge/integrations/git-support.md)
  (simulated git) and [`knowledge/runtimes/git-wasm.md`](https://github.com/everruns/bashkit/blob/main/knowledge/runtimes/git-wasm.md) (real git).
