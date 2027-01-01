# @everruns/bashkit-markkit

The `mk` command of [markkit](https://github.com/everruns/markkit) for
[@everruns/bashkit](https://www.npmjs.com/package/@everruns/bashkit): documents and web pages to Markdown.

```bash
npm install @everruns/bashkit @everruns/bashkit-markkit
```

```typescript
import { Bash } from "@everruns/bashkit";
import { markkit } from "@everruns/bashkit-markkit";

const bash = new Bash({ commands: [markkit()] });
console.log(bash.executeSync('echo "<h1>Hi</h1>" | mk extract -').stdout);
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package has a binary of its own, so the others are not
downloaded with it.

Every document format of the command is described in
[Document and web commands](https://bashkit.sh/docs/markkit-fetchkit). URLs need
the `network` option and keep to that allowlist.
