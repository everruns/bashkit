---
type: Subsystem Design
title: The git Command
description: Git on real repositories in contrib/git, its design, limits, tests, verifier, and how it follows upstream.
tags:
  - bashkit
  - git
  - sandbox
  - network
---

# The `git` Command

## Status

Crate `bashkit-git` in `contrib/git`, from 0.27. Up to 0.26 `git` was a feature of
`bashkit` with a repository format of its own: it kept no contents, and destroyed
real repositories behind a writable mount (TM-GIT-016). That one is removed, with
`GitConfig`, `BashBuilder::git` and the feature.

The CLI, the C API, the Java package and the eval register it. Python and Node have
it as an [add-on package](add-on-packages.md) (`contrib/git/python`,
`contrib/git/node`), browsers as `@everruns/bashkit-wasm/git`, a bundle of its own
without the network client (4.9 MB compressed, 3.0 MB without git).

## Decisions

- **Git's own format, no `git` process.** A repository moves between a script and
  real git in both directions, on a mount or over HTTP. Upstream is GPL-2.0: no
  code or test of it is copied here. We write from its behaviour, and refer to its
  files by path and blob id.
- **Not gitoxide or another library.** They expect a real filesystem and threads,
  or do not count their memory. Everything here goes through `FileSystem`, and
  what is kept is leased from the request. We do use gitoxide's diff engine
  (`imara-diff`); it picks another, equally short diff than git for about one file
  in 200.
- **A member of the root workspace**, unlike the rest of `contrib/`, because the
  CLI depends on it. Hosts add it like any other command:
  `.command("git", Git::new())`. `bashkit` does not know it.
- **Network only through the shell's `HttpClient`**: allowlist, credential
  injection, signing and hooks hold. The smart HTTP protocol, versions 2 and 0.
- **Like upstream or refused.** Same options, output, messages and exit codes as
  the version in `UPSTREAM_VERSION`. What is not there is an error.

## Pieces

| Part | Modules |
|---|---|
| Shell boundary, limits | `host.rs` (files, budget, output), `plan.rs` (commands that start others), `roomy.rs` (room on the native stack, TM-DOS-142) |
| Storage | `odb.rs`, `pack.rs`, `object.rs`, `hash.rs`, `index.rs`, `refs.rs`, `repo.rs`, `config.rs` |
| Working tree | `work.rs`, `ignore.rs`, `pathspec.rs` |
| History, diff, merge | `revs.rs`, `diff.rs`, `lines.rs`, `patch.rs`, `combine.rs`, `merge.rs`, `ws.rs` |
| Output | `pretty.rs`, `graph.rs`, `column.rs`, `date.rs`, `trailer.rs`, `mail.rs` |
| Exchange | `transport.rs`, `receive.rs`, `remote.rs` |
| Sequences | `cmd/steps.rs` (the list of a rebase and its steps), `cmd/pick.rs`, `cmd/rebase.rs` |
| Commands | `cmd/` |

Facts that are not obvious in the code:

- A command that may start another one (an editor, a hook, an alias with `!`,
  `rebase --exec`) says so in `Command::runs_commands` and starts it with
  `CommandContext::shell`: the shell runs it, so its limits and its terminal hold.
- Names that are not UTF-8 are kept as private characters (U+10FF00 plus the byte)
  and refused on checkout, since paths of the VFS are text.
- Received packs are stored as they came. Packs we write hold whole objects, no
  deltas; `gc` packs loose objects only.
- A folder may refuse symbolic links (a `RealFs` root refuses `../`). A fresh clone
  stores those as plain files, keeps `core.symlinks=false` and warns.
- Memory: objects up to 16 MiB each and a cache of 6 MiB by default
  (`Git::max_object_bytes`, `Git::cache_bytes`), within `max_live_bytes`.

## Following upstream

`contrib/git/upstream.toml` maps every source file of git to our module, or to a
reason why it is left out. `upstream.lock` holds the version and the blob ids that
were reviewed. For a new version of git:

```bash
python3 verifiers/git/drift.py --source ~/git --to v2.99.0   # what changed, and which module it concerns
# read the listed changes and release notes, change ours, record the corpus again
python3 verifiers/git/record.py --git ~/git/git --check      # outputs that differ now
python3 verifiers/git/drift.py --source ~/git --accept       # writes upstream.lock
```

Then raise `UPSTREAM_VERSION` and run the verifier.

## Tests

In CI, `contrib/git/tests`:

- `corpus.rs` replays the scripts in `tests/corpus` and compares with the outputs of
  real git recorded there. Every script runs on an in-memory filesystem, an
  overlay, a namespace and a host folder, and through the binary interface of the
  add-on packages. `crates/bashkit-wasm/__test__/git.test.mjs` runs them all on the
  browser bundle, and `scripts/test-git-browser.mjs` checks Chromium.
- `folders.rs`: files that are made when read, read-only folders, snapshots, two
  shells in one repository, an MCP server in the working tree.
- `http.rs`: clone, fetch and push against `git http-backend`, checked with `fsck`,
  and a branch that we and real git work on in turns: merges, rebases, conflicts,
  force pushes.
- `hostile.rs`: hand-made repositories that want to do harm. `limits.rs`: commands
  cut off at every point, full disks, time and memory.
- `terminal.rs`, `host.rs`, and unit tests in the modules.

Scripts of the corpus switch off git's automatic maintenance, since it expires
reflogs with the fixed dates of the scripts, and a recording then changes by itself.

Outside CI, `verifiers/git` scores how close the command is to real git: random
sessions in both, both in turns in one repository, upstream's own test suite,
speed, coverage. `roundtrip.py` does the work of `http.rs` on a real server, with
commits pushed to a branch of a GitHub repository. Servers differ: GitHub answers
500 to a push from a shallow clone when the `shallow` line has no end of line, which
`git http-backend` accepts. Its README has the points and the latest result. Run it before a
release that changes `contrib/git`, and after moving to a new upstream version.

`contrib/git/benches/git.rs` measures beside real git, on a made-up repository or
with `--big DIR` on a very large one. See [Performance
Results](../operations/performance-results.md).

## Known differences

Refused with an error that names them:

- `rebase --apply`, `rev-parse --parseopt`, `log -L`, `--remerge-diff`, `--anchored`,
  `diff --max-depth`, `--graph-lane-limit`, `%(is-base)`, `show-branch --reflog`,
  `grep -O`, `merge-tree --trivial-merge`, several strategies in one `merge -s`.
- `rerere` when it is switched on, the strategies `subtree` everywhere and `octopus`
  for a cherry-pick or rebase, signing with a key.
- Interactive screens: `clean -i`, `add -i`, `add -e`, `commit --interactive`.
  `add -p` works line by line, without colour, a pager or single keys.
- Records of resolved conflicts: `update-index --unresolve`. `ls-files
  --resolve-undo` prints nothing.
- `grep -P` with look-around or backreferences: the pattern engine is linear in time.
- Submodules, beyond their line in `status`, `diff` and `ls-files`.

Answers that may differ:

- Which of two equally short diffs is shown, for about one file in 200.
- `log -g HEAD@{1}` on a reflog that was pruned, and `log -g --all main`.
- `status --porcelain=v2` for a file that is added with intent and then deleted.
- `format-patch` for some binary files; the function name in a combined diff
  header may be cut elsewhere.
- `merge-tree -z` with renames that conflict.
- `revert` of a root commit; the exit code of `stash` with an intent-to-add file
  during a merge.
- On the Linux repository `status`, `blame`, `rebase` and `add` with `commit` take 5 to
  13 times as long as real git.

## See also

- [Threat Model](../security/threat-model.md), TM-GIT-*
- [Add-on Packages](add-on-packages.md)
- Guide: [`docs/git.md`](../../docs/git.md)
