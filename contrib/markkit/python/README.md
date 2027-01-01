# bashkit-markkit

The `mk` command of [markkit](https://github.com/everruns/markkit) for [bashkit](https://pypi.org/project/bashkit/): documents and web pages to Markdown.

```bash
pip install "bashkit[markkit]"
```

```python
from bashkit import Bash
from bashkit_markkit import markkit

bash = Bash(commands=[markkit()])
print(bash.execute_sync('echo "<h1>Hi</h1>" | mk extract -').stdout)
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package is a binary of its own, so the others are not
downloaded with it.

Every document format of the command is described in
[Document and web commands](https://bashkit.sh/docs/markkit-fetchkit). URLs need
`Bash(network=...)` and keep to that allowlist.
