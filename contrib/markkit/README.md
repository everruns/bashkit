# bashkit-markkit

A `markkit` command for [bashkit](https://github.com/everruns/bashkit) shells. It
turns documents (HTML, PDF, DOCX, PPTX, spreadsheets, ODT, EPUB and more) to Markdown, with the
exact command line of the standalone [markkit](https://github.com/everruns/markkit).

```bash
markkit extract report.pdf --file
cat page.html | markkit extract - --json | jq -r .markdown
```

The command is opt-in: a shell has it only if the host registers it. Python and
Node hosts install a package, [`bashkit[markkit]`](python/README.md) or
[`@everruns/bashkit-markkit`](node/README.md). In Rust:

```rust
let mut bash = bashkit::Bash::builder()
    .command("markkit", bashkit_markkit::Markkit)
    .build();
```

Files come from the virtual filesystem, never from the host. URL sources go through the shell's HTTP client and allowlist. For a build without
it, turn the default features off.

The crate has the version of the `bashkit` it works with. The crypto backend is
`ring` by default; `aws-lc-rs` is the other choice, as in bashkit.

See [the guide](https://github.com/everruns/bashkit/blob/main/docs/markkit-fetchkit.md)
for limits and for the flags that are refused in the sandbox.
