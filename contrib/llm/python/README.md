# bashkit-llm

The `llm` command for [bashkit](https://pypi.org/project/bashkit/): language models in shell
scripts, with the command line of Simon Willison's [llm](https://llm.datasette.io/).

```bash
pip install "bashkit[llm]"
```

```python
from bashkit import Bash
from bashkit_llm import llm

command = llm(anthropic_key=key, default_model="claude-sonnet-5.6", max_calls=50)
# Models can take longer than the shell's default of 30 seconds.
bash = Bash(commands=[command], timeout_seconds=300)
print(bash.execute_sync('echo "2+2" | llm -s "Only the number"').stdout)
print(command.calls_used, command.tokens_used, command.cost_usd)
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package has a binary of its own, so the others are not
downloaded with it.

Keys stay in the host: a script can neither read nor replace them. The providers
are Anthropic, OpenAI, Gemini and OpenRouter, on for each key you give. Model
calls go to them directly, not through the `network` allowlist. Make one command
for each tenant: its limits count over its lifetime, over all shells that have it.

See [the guide](https://bashkit.sh/docs/llm-command) for the command itself.
