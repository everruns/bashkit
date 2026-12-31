# @everruns/bashkit-llm

The `llm` command for [@everruns/bashkit](https://www.npmjs.com/package/@everruns/bashkit): language models in shell
scripts, with the command line of Simon Willison's [llm](https://llm.datasette.io/).

```bash
npm install @everruns/bashkit @everruns/bashkit-llm
```

```typescript
import { Bash } from "@everruns/bashkit";
import { llm } from "@everruns/bashkit-llm";

const command = llm({
  anthropicKey: key,
  defaultModel: "claude-sonnet-5.6",
  maxCalls: 50,
});
// Models can take longer than the shell's default of 30 seconds.
const bash = new Bash({ commands: [command], timeoutMs: 300_000 });
const result = await bash.execute('echo "2+2" | llm -s "Only the number"');
console.log(result.stdout, command.callsUsed, command.costUsd);
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package has a binary of its own, so the others are not
downloaded with it.

Keys stay in the host: a script can neither read nor replace them. The providers
are Anthropic, OpenAI, Gemini and OpenRouter, on for each key you give. Model
calls go to them directly, not through the `network` allowlist. Make one command
for each tenant: its limits count over its lifetime, over all shells that have it.

See [the guide](https://bashkit.sh/docs/llm-command) for the command itself.
