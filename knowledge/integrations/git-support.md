---
type: Subsystem Design
title: Git Support
description: Sandboxed Git operations over the virtual filesystem.
tags:
  - bashkit
  - git
  - sandbox
---

# Git Support

## Status
Phases 1-3 implemented (Phase 2 remote ops: virtual mode, URL validation only)

## Decision

Virtual git operations behind the `git` feature flag. All git operations work
on the virtual filesystem only. Configure via
`Bash::builder().git(GitConfig::new().author(name, email))`.

With the `git-wasi` feature, the same `git(GitConfig)` runs upstream git
compiled to WebAssembly instead of this simulation: every git command, child
processes, HTTPS remotes. See [Git WebAssembly Runtime](../runtimes/git-wasm.md).
This document describes the simulated git, used when `git-wasi` is off.

### Supported Commands

- Phase 1 (local): `init`, `config`, `add` (`-A`/`--all`/`-u` stage the whole
  tree), `commit -m` (`-a`/`-am MSG` restage every tracked file first; no `-m`
  opens `$EDITOR` inside a terminal session, see
  [In-Process Terminal](in-process-terminal.md)), `status`, `log [-n N]`
- Local clone: `git clone PATH|file://PATH [DIR]` copies a repo that already
  lives in the VFS (tree + `.git`, symlinks kept, via `cp -R`'s budgeted
  `copy_tree`) and points `origin` at the source path. Refuses a missing repo,
  a non-empty destination, or a destination inside the source (exit 128).
- Phase 2 (remote, virtual mode): `remote [-v]`, `remote add/remove` (fully
  functional); `clone`/`push`/`pull`/`fetch` validate URL against allowlist
  then return virtual-mode messages (no network in VFS-only mode)
- Phase 3 (advanced): `branch [-d]`, `checkout [-b]`, `diff` (simplified),
  `reset [--soft|--mixed|--hard]`
- Future: `merge`, `rebase`, `stash`
- Known gaps (seen by the `repo_workflow` eval): no content tracking, so
  `status` never shows modified files and `commit -a` always commits; commit
  hashes derive from the timestamp (two commits in one second share a hash);
  `commit` always advances `refs/heads/master` and prints `[master ...]`, even
  on another branch; `log --oneline`/`--format` and `status --porcelain` are
  ignored (full format); `commit -q` still prints; `show --stat` fails.

### Security

See [Threat Model](../security/threat-model.md) Section 8: Git Security (TM-GIT-*)

#### Key Mitigations

| Threat | Mitigation |
|--------|------------|
| TM-GIT-002: Host identity leak | Configurable virtual identity |
| TM-GIT-003: Host config access | No host filesystem access |
| TM-GIT-004: Credential theft | No host filesystem access |
| TM-GIT-005: Repository escape | All paths in VFS |
| TM-GIT-007: Many git objects | FS file count limit |
| TM-GIT-008: Deep history | Log limit parameter |
| TM-GIT-009: Large pack files | FS size limits |

#### Remote Operations (Phase 2)

- Remote URLs require explicit allowlist (`GitConfig::allow_remote(pattern)`)
- HTTPS only (no SSH, no git:// protocol)
- Virtual mode: URL validation only, no actual network operations

### API

`GitConfig` (`new()`, `author()`, `allow_remote()`) and
`BashBuilder::git(config)` (feature-gated): see
`crates/bashkit/src/builtins/git/config.rs` / rustdoc.

### Implementation

Phase 1 uses a simplified storage format in the VFS:

- `.git/HEAD` - Current branch reference
- `.git/config` - Repository configuration (INI format)
- `.git/index` - Staged files (newline-separated paths)
- `.git/commits` - Commit history (pipe-separated fields)
- `.git/refs/heads/<branch>` - Branch references

Gives full VFS isolation, correct user-facing behavior, foundation for future
`gitoxide` (gix) integration (real network ops, full git object format,
remote allowlist enforcement).

### Testing

Tests live under `crates/bashkit/tests/integration/`:
`git_integration_tests.rs` (Phase 1), `git_security_tests.rs` (TM-GIT-*),
`git_remote_security_tests.rs` (Phase 2), `git_advanced_tests.rs` (Phase 3),
`git_inspection_tests.rs`.

## See also

- [Threat Model](../security/threat-model.md) - Security threats and mitigations
- [Builtin Commands](../foundations/builtins.md) - Builtin command reference
- [Git WebAssembly Runtime](../runtimes/git-wasm.md) - Real git behind the same API (`git-wasi`)
- `crates/bashkit/src/builtins/git/` - Implementation
