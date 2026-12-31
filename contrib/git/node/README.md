# @everruns/bashkit-git

The `git` command for
[@everruns/bashkit](https://www.npmjs.com/package/@everruns/bashkit): real
repositories in the virtual filesystem, without a `git` program on the host.

```bash
npm install @everruns/bashkit @everruns/bashkit-git
```

```typescript
import { Bash } from "@everruns/bashkit";
import { git } from "@everruns/bashkit-git";

const bash = new Bash({
  commands: [git({ author: { name: "Agent", email: "agent@example.com" } })],
  network: { allow: ["https://github.com"] },
});
const result = await bash.execute(`
  git clone --depth 1 https://github.com/everruns/markkit && cd markkit
  git switch -c notes && echo "note" > NOTES.md && git add . && git commit -qm "Add a note"
  git log --oneline -1 --stat
`);
console.log(result.stdout);
```

Installing the package turns nothing on: a shell has the command only if you pass
it in `commands`. The package has a binary of its own, so the others are not
downloaded with it.

`clone`, `fetch` and `push` need the `network` option and keep to that allowlist.
Commands, limits and sign-in are described in [Git](https://bashkit.sh/docs/git).
In a browser, `@everruns/bashkit-wasm/git` has the command.
