# bashkit-fetchkit

The `fetchkit` command for [bashkit](https://pypi.org/project/bashkit/): URLs to Markdown.

```bash
pip install "bashkit[fetchkit]"
```

```python
from bashkit import Bash
from bashkit_fetchkit import fetchkit

bash = Bash(commands=[fetchkit()], network={"allow": ["https://docs.rs"]})
print(bash.execute_sync('fetchkit fetch https://docs.rs/tokio').stdout)
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package is a binary of its own, so the others are not
downloaded with it.

The flags are those of the standalone `fetchkit` CLI, see
[Document and web commands](https://bashkit.sh/docs/markkit-fetchkit). Every
request keeps to the allowlist of the shell, set with `Bash(network=...)`.
