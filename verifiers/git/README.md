# The git verifier

How close is [`contrib/git`](../../contrib/git) to git 2.98.0? The goal: nobody can
tell them apart on repositories that both use, within the limits of the shell.

## Run it

It needs a built checkout of upstream, and for P2 a clone of a very large
repository:

```bash
git clone --branch v2.98.0 --depth 1 https://github.com/git/git ~/git && make -C ~/git -j
git clone https://github.com/torvalds/linux ~/linux          # 7 GB, for P2 only

verifiers/git/verify --big-repo ~/linux                      # everything, about 45 minutes
verifiers/git/verify --points C1,C2,S1 --seeds 0-49          # some points, a minute
verifiers/git/verify --score                                 # the score of the recorded results
verifiers/git/verify --record --big-repo ~/linux             # adds the run to results.jsonl
```

`cargo llvm-cov` is needed for T1.

## Points

| Point | Weight | What is measured | Program |
|---|---:|---|---|
| C1 | 8 | Written steps with the recorded output of real git | `record.py` |
| C2 | 14 | Random sessions of 40 commands that are the same to the end: output, errors, exit codes, index, references, files | `twins.py` |
| C3 | 18 | Upstream's own test suite, the tests that need a working git | `upstream.py` |
| C4 | 5 | Options of our commands that are known | `options.py` |
| H1 | 6 | Both take turns in one repository | `handover.py` |
| S1 | 10, gate | `git fsck --strict` finds no fault in what we wrote | `twins.py`, `handover.py` |
| S2 | 8, gate | Hostile repositories, and commands cut off by a limit | `contrib/git/tests` |
| E1 | 7 | Clone, fetch, push and pull; at level `live` from public servers, and work on a branch there together with real git | `http.rs`, `live.py`, `roundtrip.py` |
| E2 | 4 | Every kind of folder | `folders.rs` |
| P1 | 5 | Time of everyday commands beside real git | `contrib/git/benches/git.rs` |
| P2 | 5 | Commands on the Linux repository | the same with `--big` |
| U1 | 3 | Every source file of upstream is accounted for | `drift.py` |
| T1 | 7 | Lines that our own tests run, since this is no part of CI | `cargo llvm-cov` |

A gate that fails caps the score at 25. The numbers to reach are in `goal.toml`.
They are a proposal until the owner of the project says otherwise.

## Levels

| Level | Certainty | What |
|---|---:|---|
| `code` | 0.60 | The crate's tests, with recorded outputs. Needs no git |
| `twin` | 1.00 | Measured now, beside real git |
| `live` | 1.00 | Public servers over the internet |

The work on a branch needs a repository that you may push to:
`GIT_ROUNDTRIP="https://github.com/OWNER/REPOSITORY BRANCH"`. The branch must be new
and is deleted at the end. Add `--overwrite` for one that may exist and stays.

## When something differs

`twins.py --git-dir ~/git --ours PROGRAM --seeds 17` plays one session again and prints
the first step that differs; with `--show` it prints the session as a script. The fix
starts with that step as a script in `contrib/git/tests/corpus`, recorded with
`record.py`, so that CI keeps it.

## A new version of git

`drift.py --source ~/git --to v2.99.0` lists what changed upstream and which of our
modules it concerns. [The git Command](../../knowledge/integrations/git-command.md#following-upstream)
has the steps.
