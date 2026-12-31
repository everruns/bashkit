# Git

`git` for Bashkit works on real repositories. It reads and writes the `.git`
format of git itself, so a script can clone a project, change it and push, and
the git on your computer goes on with the same folder. Nothing runs on the host:
the command is Rust code inside the sandbox, on the [virtual
filesystem](filesystem.md) and within the limits of the shell.

<div data-terminal-recording="/casts/git.cast"></div>

It follows git 2.98: the same commands, options, messages and exit codes. An
option that it does not know is an error, never ignored.

## Set it up

[Optional commands](optional-commands.md) compares all commands that are off by default.

### Rust

The command is a crate of its own, `bashkit-git`, from Bashkit 0.27:

```bash
cargo add bashkit bashkit-git
```

```rust
use bashkit::Bash;
use bashkit_git::Git;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .command("git", Git::new().author("Ada Lovelace", "ada@example.com"))
    .build();

bash.exec("git init -b main /repo").await?;
let result = bash
    .exec("cd /repo && echo hello > README.md && git add . && git commit -m 'first commit'")
    .await?;
assert_eq!(result.exit_code, 0);
# Ok(())
# }
```

`author` is who commits when neither the configuration nor the environment of the
script says so. Without it, a script sets `user.name` and `user.email` itself, as
in a new installation of git. The host's `~/.gitconfig` is never read.

### CLI

`git` is on. A script that commits sets `user.name` and `user.email` first. `--no-git` turns it off for one run. Clones over the network need
`--http-allow-all`, which allows every host, so use it for scripts that you trust.

### Java and C

`git` is part of both. In Java name it: `.commands("*", "git")`.

Python and Node do not have it yet.

## Work on a folder of the host

Mount a checkout, read-only or to be changed, and use it. Rust needs the feature
`realfs` for this:

```rust,no_run
use bashkit::Bash;
use bashkit_git::Git;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .command("git", Git::new().author("Agent", "agent@example.com"))
    .mount_real_readwrite_at("/home/ada/project", "/project")
    .build();
bash.exec("cd /project && git switch -c fix && sed -i 's/teh/the/' README.md && git commit -am 'Fix a typo'")
    .await?;
# Ok(())
# }
```

A script may change every file under a writable mount, `.git/config` and
`.git/hooks` included, and the git on the host runs what those name. Give a
script that you do not trust a clone of its own.

With a read-only mount below, changes and new commits stay in memory: an agent
can work on your real project and you look at the result before anything lands.

A folder mount refuses symbolic links that lead up (`../`). In a clone, git stores
such links as plain files, says so, and sets `core.symlinks=false`.

## Clone, fetch and push

Remotes are `https://` (and `http://`) URLs, through the shell's own network
client. So the script reaches what you allow, and nothing else:

```rust,no_run
use bashkit::{Bash, Credential, FsLimits, HttpLimits, NetworkAllowlist};
use bashkit_git::Git;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
# let basic = String::new();
let mut bash = Bash::builder()
    .command("git", Git::new().author("Agent", "agent@example.com"))
    .network(NetworkAllowlist::new().allow("https://github.com/everruns/"))
    // Added to requests outside the sandbox. The script never sees it.
    .credential(
        "https://github.com/everruns/",
        Credential::header("Authorization", format!("Basic {basic}")),
    )
    .http_limits(HttpLimits::default().max_response_bytes(200_000_000))
    .filesystem_limits(FsLimits::new().max_file_size(200_000_000).max_total_bytes(1_000_000_000))
    .build();
bash.exec("git clone --depth 1 https://github.com/everruns/bashkit").await?;
# Ok(())
# }
```

For GitHub, `basic` is `x-access-token:TOKEN` in Base64. See [credential
injection](../crates/bashkit/docs/credential-injection.md).

**Limits for large repositories.** The history of a clone arrives in one answer
and is one file, and both may have 10 MB by default. `--depth 1` helps. Beyond
that raise the limits as above. If one is reached, the message names it, and the
repository stays as it was.

SSH, `git://` and submodules are not supported. An SSH address is refused with the
`https://` one to use instead.

## What there is

| Area | Commands |
|---|---|
| Start | `init`, `clone`, `config`, `remote`, `worktree` |
| Change | `add`, `rm`, `mv`, `restore`, `reset`, `clean`, `stash`, `commit`, `notes`, `tag` |
| Look | `status`, `diff`, `log`, `show`, `blame`, `grep`, `shortlog`, `describe`, `reflog`, `bisect` |
| Branches | `branch`, `switch`, `checkout`, `merge`, `rebase` (`-i` too), `cherry-pick`, `revert` |
| Exchange | `fetch`, `pull`, `push`, `ls-remote`, `format-patch`, `apply`, `am`, `archive` |
| Below | `cat-file`, `hash-object`, `ls-files`, `ls-tree`, `rev-parse`, `rev-list`, `merge-base`, `for-each-ref`, `update-index`, `update-ref`, `commit-tree` and more |
| Upkeep | `fsck`, `gc`, `repack`, `prune`, `count-objects` |

Hooks, aliases, editors and `rebase --exec` run in the sandbox: they can start what
the shell has, and nothing else. `git commit` without `-m` opens `$EDITOR` in a
[terminal](terminal.md).

## What it cannot do

- **Submodules** are listed, not entered.
- **Signatures**: `commit -S` and the like fail, as they need a key and a program.
- **Filters**: no driver runs. Files of Git LFS are their pointers, and where the
  configuration of the repository names a driver they are refused.
- **Repositories** with SHA-256, `reftable`, a split or a sparse index are refused.
- Partial clones fetch everything.
- Missing commands: `bundle`, `sparse-checkout`, `range-diff`, `replace`,
  `rerere`, `fast-import`, `fast-export`, `maintenance`, `lfs`.

[`upstream.toml`](https://github.com/everruns/bashkit/blob/main/contrib/git/upstream.toml)
says for every source file of git where it is here, or why it is not.

## How close it is, and how fast

We measure this beside git 2.98, with a [program of its
own](https://github.com/everruns/bashkit/tree/main/verifiers/git): random sessions
of 40 commands in both, both in turns in one repository, git's own test suite, and
the time that commands take.

| What | Result on 2026-12-31 |
|---|---|
| Random sessions that are the same to the last byte of output | 243 of 250 |
| Sessions where both take turns in one repository | 247 of 250 |
| Repositories we wrote where `git fsck --strict` finds a fault | 0 of 500 |
| git's own tests that pass, of all that need a working git | 18,265 of 31,228 |
| Everyday commands in a repository of 2,000 files | 1.7 times the time of git, start of its process included |
| `git log -20` on Linux, with 98,000 files | 9 ms |
| `git status` on Linux | 2.2 s, git takes 0.2 s |

Many of git's own tests that fail are for the areas under [What it cannot
do](#what-it-cannot-do). The slowest commands on Linux are `blame` of a long history
(13 s, git 2.4 s) and a rebase (5 s, git 0.8 s).

## Moving from 0.26

Up to 0.26 `git` was a feature of the `bashkit` crate with a format of its own. It
kept no file contents and could not use a real repository.

| Up to 0.26 | Now |
|---|---|
| `cargo add bashkit --features git` | `cargo add bashkit bashkit-git` |
| `.git(GitConfig::new().author(n, e))` | `.command("git", Git::new().author(n, e))` |
| `.allow_remote("https://…")` | `.network(NetworkAllowlist::new().allow("https://…"))` |

Repositories that the old command made cannot be read. Up to 0.26, `git add` and
`git commit` also destroyed a real repository behind a writable mount, so do not
use those versions there.

## Security

Repositories are untrusted input. Names that lead out of the tree or into `.git`,
packs that unfold into gigabytes, broken files and endless patterns are errors.
Every byte and every step counts against the limits of the shell. See the
`TM-GIT-*` rows of the [threat model](../crates/bashkit/docs/threat-model.md) and
[Security](security.md).
