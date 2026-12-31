# bashkit-git

The `git` command for [bashkit](https://pypi.org/project/bashkit/): real
repositories in the virtual filesystem, without a `git` program on the host.

```bash
pip install "bashkit[git]"
```

```python
from bashkit import Bash
from bashkit_git import git

bash = Bash(
    commands=[git(author=("Agent", "agent@example.com"))],
    network={"allow": ["https://github.com"]},
)
print(
    bash.execute_sync("""
git clone --depth 1 https://github.com/everruns/markkit && cd markkit
git switch -c notes && echo "note" > NOTES.md && git add . && git commit -qm "Add a note"
git log --oneline -1 --stat
""").stdout
)
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package is a binary of its own, so the others are not
downloaded with it.

`clone`, `fetch` and `push` need `Bash(network=...)` and keep to that allowlist.
Commands, limits and sign-in are described in [Git](https://bashkit.sh/docs/git).
