## Coding-agent guidance

These rules apply to anyone using a coding agent on Bashkit (external
contributors and maintainers alike). See [CONTRIBUTING.md](CONTRIBUTING.md) for
the full human-oriented setup and workflow guide.

- Start from the latest `origin/main` (or `upstream/main` on a fork). Fetch and rebase or recreate stale worktrees before editing.
- Fix root causes. Preserve unrelated changes and ask only if they block the work. Keep changes small, runnable, and testable.
- For bugs, write a failing regression test first. Verify crate behavior before depending on it.
- Record important local decisions near the code. Private implementation details can change freely within the documented public contracts.
- Verify behavior end to end. Explain deferred work in a `TODO` or `WTF` comment. Keep messages concise.

### Knowledge and docs

Read the relevant [knowledge index](knowledge/index.md) entries before changing
behavior. Update the affected concepts in the same change. The
[knowledge contract](knowledge/knowledge-contract.md) defines the OKF rules and
`just check-okf` validates them.

A command in `contrib/` follows the
[definition of done for contrib commands](knowledge/integrations/contrib-commands.md).

Use the [documentation guide](knowledge/operations/documentation.md) for public
articles, Rustdoc, source-relative links, and agent-facing site artifacts.

### Local Dev

Use `just --list` to discover tasks, `just build` to build, and `just test` to
test. Run `just pre-pr` for the pre-PR gate.

**Never run `cargo test --all-features` in one invocation.** The combined link
can exhaust runner memory, and failpoints require a single test thread. See
[feature slices and test layout](knowledge/operations/testing.md#local-test-commands).
Use the pinned development toolchain in [rust-toolchain.toml](rust-toolchain.toml)
and preserve the independent [consumer Rust floor](knowledge/operations/testing.md#rust-toolchain-and-consumer-compatibility).

Run `cargo deny check` for dependency policy checks. Keep builtin diagnostic
output free of internal debug shapes and add regression coverage for new
library wrappers. See [builtin diagnostics and fuzzing](knowledge/security/security-testing.md#builtin-diagnostics-and-fuzzing).

### Commits and PRs

Use [Conventional Commits](https://www.conventionalcommits.org), with `chore`
for updates to `knowledge/` and `AGENTS.md`. Use the
[PR template](.github/pull_request_template.md). Honor requests for separate
PRs. Keep session links out of commits and PR descriptions.

### Commit Attribution

Attribute every commit to the real human author. Omit AI co-author trailers and
generated-by text. Verify `git config user.name` and `git config user.email`
before committing. If missing or bot-like, ask for the human identity.

### Maintainers

Before an agent with write access to `everruns/bashkit` reviews, merges, ships,
or runs maintenance, it reads
[maintainer workflows](knowledge/operations/maintainer-workflows.md). Contributors
who work from forks do not need them.
