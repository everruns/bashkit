# @everruns/bashkit-fetchkit

The `fetchkit` command for
[@everruns/bashkit](https://www.npmjs.com/package/@everruns/bashkit): URLs to Markdown.

```bash
npm install @everruns/bashkit @everruns/bashkit-fetchkit
```

```typescript
import { Bash } from "@everruns/bashkit";
import { fetchkit } from "@everruns/bashkit-fetchkit";

const bash = new Bash({ commands: [fetchkit()], network: { allow: ["https://docs.rs"] } });
console.log(bash.executeSync('fetchkit fetch https://docs.rs/tokio').stdout);
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package has a binary of its own, so the others are not
downloaded with it.

The flags are those of the standalone `fetchkit` CLI, see
[Document and web commands](https://bashkit.sh/docs/markkit-fetchkit). Every
request keeps to the allowlist of the shell, set with the `network` option.
