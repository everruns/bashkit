# bashkit-fetchkit

A `fetchkit` command for [bashkit](https://github.com/everruns/bashkit) shells. It
turns a URL to Markdown with YAML frontmatter, or JSON, with the
exact command line of the standalone [fetchkit](https://github.com/everruns/fetchkit).

```bash
fetchkit fetch https://docs.rs/tokio --content-focus agent
fetchkit fetch https://example.com -o json | jq .status_code
```

The command is opt-in: a shell has it only if the host registers it. Python and
Node hosts install a package, [`bashkit[fetchkit]`](python/README.md) or
[`@everruns/bashkit-fetchkit`](node/README.md). In Rust:

```rust
let mut bash = bashkit::Bash::builder()
    .command("fetchkit", bashkit_fetchkit::Fetchkit)
    .network(bashkit::NetworkAllowlist::new().allow("https://docs.rs"))
    .build();
```

Every request, redirects too, goes through the shell's HTTP client and allowlist.

The crate has the version of the `bashkit` it works with. The crypto backend is
`ring` by default; `aws-lc-rs` is the other choice, as in bashkit.

See [the guide](https://github.com/everruns/bashkit/blob/main/docs/markkit-fetchkit.md)
for limits and for the flags that are refused in the sandbox.
