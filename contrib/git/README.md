# bashkit-git

`git` for [bashkit](https://github.com/everruns/bashkit) shells, on real
repositories. It reads and writes git's own format, clones, fetches and pushes over
HTTPS, merges, rebases, and follows git 2.98 in options, output and exit codes. It
is Rust code inside the sandbox: no `git` program, no access to the host.

```rust
use bashkit::Bash;
use bashkit_git::Git;

# #[tokio::main(flavor = "current_thread")]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .command("git", Git::new().author("Agent", "agent@example.com"))
    .build();
bash.exec("git init -b main /repo && cd /repo && echo hi > a && git add a && git commit -m first")
    .await?;
# Ok(())
# }
```

[The guide](https://github.com/everruns/bashkit/blob/main/docs/git.md) shows clones
with credentials, work on a folder of the host, the limits to raise for large
repositories, and what is missing.

The crate has the version of the `bashkit` it works with. Without the default
feature `http_client` it has no network code. The crypto backend is `aws-lc-rs` by
default; `ring` is the other choice, as in bashkit.

## How it follows git

git is GPL-2.0 and this crate is MIT: nothing is copied. `upstream.toml` says for
every source file of git which module here does its work, or why it is left out, and
`upstream.lock` which version was reviewed. `verifiers/git` in the repository
compares both programs.

```bash
cargo test -p bashkit-git
cargo run -p bashkit-git --example git_workflow
just bench-git                       # beside the git in PATH
verifiers/git/verify --help          # how close is it to real git
```
