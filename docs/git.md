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

## Supported commands

| Area | Commands |
|------|----------|
| **Local** | `init [-b]`, `config`, `add [-A\|-u]`, `commit -m [-a] [-q]`, `status [-s\|--porcelain]`, `log [-n N] [--oneline]` |
| **Inspection** | `show [COMMIT]`, `ls-files`, `rev-parse`, `merge-base`, `grep PATTERN [PATH...]` |
| **Branching** | `branch [-d]`, `checkout [-b]` between branches of the same commit |
| **Unstaging** | `reset [--soft\|--mixed]`, `reset [HEAD] FILE...`, `restore --staged FILE...` |
| **Remotes** | `remote [-v]`, `remote add/remove` |
| **Copies** | `clone PATH [DIR]` of a repository in the virtual filesystem |
| **Remote transfer** | `clone URL`, `push`, `pull`, `fetch` check the URL against the allowlist, then fail: there is no network transfer yet |

## What it cannot do

Commits record file names, messages and dates, **not file contents**. What
would need the contents is an error that changes nothing: `diff`,
`reset --hard`, `restore FILE`, `show REV:PATH`, and `checkout` or `reset` to a
different commit. An option that is not in the table is an error too, never
ignored. `merge`, `rebase` and `stash` do not exist.

`status` cannot tell that a committed file was edited or deleted. It prints a
warning on stderr when that could matter.

**Repositories made by real git are refused.** On a clone behind a
[host mount](filesystem.md), or one that you put into the virtual filesystem,
every command except `rev-parse` and reading `config` fails with exit status
128 and leaves the repository as it was:

```text
fatal: '/repo/.git' was made by another git and cannot be used here
```

Up to version 0.26.0, `git add` and `git commit` wrote to such a repository and
destroyed its index and its current branch. Do not run them on a writable mount
of a real repository with those versions.

```bash
git init
git config user.name "Ada"
echo "data" > file.txt
git add .
git commit -m "add file"
git status
git checkout -b feature
git log -n 5 --oneline
```

## Remote operations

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

## Storage model

The state is text files of a layout of its own (`.git/HEAD`, `.git/config`,
`.git/index`, `.git/commits`, `.git/tracked`, `.git/refs/heads/<branch>`). Real
git cannot read it.

## Security

- **No host config or credentials**: identity is virtual and configurable
  (TM-GIT-002, TM-GIT-004).
- **No repository escape**: every path stays inside the VFS (TM-GIT-005).
- **Remote allowlist**: HTTPS-only, explicit patterns, no implicit network
  (TM-GIT-003).
- **DoS caps**: object count, history depth, and pack size are bounded by the
  filesystem and `log` limits (TM-GIT-007/008/009).
- **Real repositories stay intact**: they are recognized and refused
  (TM-GIT-016).

See the [security model](security.md) for the sandbox boundaries that apply to
every builtin.

## See also

- [Virtual filesystem](filesystem.md), where the repository lives.
- [Security](security.md), sandbox boundaries and the `TM-GIT-*` threats.
- Spec: [`knowledge/integrations/git-support.md`](https://github.com/everruns/bashkit/blob/main/knowledge/integrations/git-support.md).
