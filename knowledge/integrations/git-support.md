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
- Phase 3 (advanced): `branch [-d]`, `checkout [-b]` between branches of the
  same commit, `reset [--soft|--mixed]`, `reset [HEAD] FILE...`,
  `restore --staged FILE...`
- Future: a new core on git's own format, in `contrib/`

### No false success

- Commits store no file contents. What would need them (`diff`,
  `reset --hard`, `restore FILE`, `show REV:PATH`, `checkout` or `reset` to a
  different commit) is an error that changes nothing.
- An option or argument that is not implemented is an error, never ignored.
- `status` cannot see that a committed file was edited or deleted, and says so
  on stderr.
- `commit` moves the branch that is checked out, or `HEAD` when detached.
- Known gaps: commit ids have 8 digits, `commit -a` commits also without a
  change, a deletion cannot be staged, and a local clone copies uncommitted
  files too.

### Repositories of real git (TM-GIT-016)

The state is not git's format, so a write into a real repository destroys it.
`GitClient::own_git_dir` guards every operation except `rev-parse` and reading
`config`. It accepts a `.git` directory with a text `index` and nothing under
`objects/`. Real git always has entries under `objects/`, and its index begins
with `DIRC`. No marker file is needed, so repositories from earlier versions
still work, and a real one that an earlier version damaged is refused.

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
- `.git/tracked` - Files of all commits (newline-separated paths)
- `.git/commits` - Commit history (pipe-separated fields)
- `.git/refs/heads/<branch>` - Branch references

Not git's own format: real git cannot read it, and this git cannot read real
repositories.

### Testing

Tests live under `crates/bashkit/tests/integration/`:
`git_integration_tests.rs` (Phase 1), `git_security_tests.rs` (TM-GIT-*),
`git_remote_security_tests.rs` (Phase 2), `git_advanced_tests.rs` (Phase 3),
`git_inspection_tests.rs`, `git_honesty_tests.rs` (real repositories stay
unchanged; what is unsupported is an error).

## See also

- [Threat Model](../security/threat-model.md) - Security threats and mitigations
- [Builtin Commands](../foundations/builtins.md) - Builtin command reference
- `crates/bashkit/src/builtins/git/` - Implementation
