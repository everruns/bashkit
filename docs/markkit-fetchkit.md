# markkit and fetchkit

Two opt-in commands turn documents and web pages into Markdown, with the **same
command line as their standalone binaries**:

- `mk`, from [markkit](https://github.com/everruns/markkit), converts
  HTML, PDF, Word, PowerPoint, Excel, OpenDocument, EPUB, RTF, email, notebooks
  and more to Markdown.
- [`fetchkit`](https://github.com/everruns/fetchkit) fetches a URL and returns
  LLM-ready Markdown with YAML frontmatter (or JSON), with site-aware fetchers
  and bounded crawling.

## Set it up

[Optional commands](optional-commands.md) compares all commands that are off by default.

### Python

```bash
pip install "bashkit[markkit,fetchkit]"
```

```python
from bashkit import Bash
from bashkit_fetchkit import fetchkit
from bashkit_markkit import markkit

bash = Bash(
    commands=[markkit(), fetchkit()],
    network={"allow": ["https://docs.rs"]},
)
print(bash.execute_sync("fetchkit fetch https://docs.rs/tokio").stdout)
```

### Node

```bash
npm install @everruns/bashkit @everruns/bashkit-markkit @everruns/bashkit-fetchkit
```

```typescript
import { Bash } from "@everruns/bashkit";
import { fetchkit } from "@everruns/bashkit-fetchkit";
import { markkit } from "@everruns/bashkit-markkit";

const bash = new Bash({
  commands: [markkit(), fetchkit()],
  network: { allow: ["https://docs.rs"] },
});
const page = await bash.execute("fetchkit fetch https://docs.rs/tokio");
```

The Python and Node packages come with Bashkit 0.27. Pick only the ones you need:
each has a binary of its own.

### Rust

Each command is a crate of its own:
[`bashkit-markkit`](https://crates.io/crates/bashkit-markkit) and
[`bashkit-fetchkit`](https://crates.io/crates/bashkit-fetchkit). Add the ones you
want. They have the version of the `bashkit` they work with:

```bash
cargo add bashkit --features http_client
cargo add bashkit-markkit bashkit-fetchkit
```

Then register them. This is the form of Bashkit 0.27; version 0.26 of the crates
takes `.builtin("markkit", Box::new(bashkit_markkit::Markkit))`:

```rust,no_run
use bashkit::{Bash, NetworkAllowlist};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .command("mk", bashkit_markkit::Markkit)
    .command("fetchkit", bashkit_fetchkit::Fetchkit)
    .network(NetworkAllowlist::new().allow("https://docs.rs"))
    .build();
let out = bash.exec("fetchkit fetch https://docs.rs/tokio").await?;
assert_eq!(out.exit_code, 0);
# Ok(())
# }
```

Up to 0.26 they were the Cargo features `markkit` and `fetchkit` of `bashkit`. To
move, drop the features, add the crates and register the commands as above.

The command was called `markkit` then. It is `mk` now, as in the standalone tool.
To keep old scripts working, register it under both names:
`.command("mk", Markkit).command("markkit", Markkit)`.

## Use

```bash
mk extract report.pdf --file
mk extract https://example.com/post --main-content
cat page.html | mk extract - --json
mk extract report.pdf --file --pages 2-5
mk extract handbook.docx --file --chunks 200   # one JSON object per chunk

fetchkit fetch https://docs.rs/tokio --content-focus agent
fetchkit fetch https://example.com -o json | jq .status_code
```

`mk --help` and `fetchkit --help` print exactly what the standalone tools
print: bashkit calls the same library code, so flags never drift.

## Sandbox behavior

- **Files** come from the virtual filesystem (paths relative to the shell's
  working directory). The host filesystem is never read.
- **Network** goes through the same default-deny allowlist as `curl`
  ([Networking](networking.md)). Every redirect hop is checked again.
  Credential injection, request signing and a custom `HttpTransport` apply.
  Without a `NetworkAllowlist`, URLs fail with `network access not configured`.
- **Limits**: markkit's `--max-*` and `--timeout` flags can lower its limits but
  not raise them. Response bodies are capped by bashkit's HTTP limits.
- **Environment**: fetchkit reads variables from the shell, never from the
  host process.

Runnable, self-checking examples are in
[`contrib/markkit/examples`](https://github.com/everruns/bashkit/blob/main/contrib/markkit/examples/markkit.rs)
and [`contrib/fetchkit/examples`](https://github.com/everruns/bashkit/blob/main/contrib/fetchkit/examples/fetchkit.rs).
They serve pages from an in-process `HttpTransport`, so they need no network. Set
`LIVE_URL` to also fetch a real page:

```bash
cd contrib/fetchkit
LIVE_URL=https://example.com cargo run --example fetchkit
```

Specialized fetchers follow the same rule. For example, fetchkit's arXiv
fetcher calls `export.arxiv.org`, so allow that origin too or the fetch fails
with `URL not in allowlist`.

## Not available in the sandbox

These flags are accepted by the parser and listed in `--help`, then fail with
exit code 1 and `Error: <flag> is not available in bashkit`:

| Command | Flag | Reason |
|---|---|---|
| both | `mcp` | long-running stdio server |
| mk | `--ocr` | needs a host Tesseract binary or model files |
| fetchkit | `--allow-env-proxy` | host proxy settings |
| fetchkit | `--render-rakers` | embedded JavaScript renderer |
| fetchkit | `--bot-auth-key`, `--bot-auth-agent` | bashkit already signs requests ([Request signing](request-signing.md)) |
| fetchkit | `--allow-remote-conversion` | uploads documents to a third party |

Both commands are native only; the browser (wasm) package does not include them.

## See also

- [Networking & HTTP](networking.md)
- [Credential injection](../crates/bashkit/docs/credential-injection.md)
- [Security](security.md)
