# Compatibility matrices

Matrix differential testing against real bash and GNU coreutils. A matrix takes
one behaviour (an EXIT trap, a bad operand, an endless device) and runs it in
every context it can meet: every pipeline stage kind, every operand position,
every reader, every command bashkit ships. Each case runs through the bashkit
CLI and through the host bash, and the runner compares what a script observes:
exit status, stdout, and whether anything reached stderr.

One example finds one bug. The same behaviour swept across contexts finds the
whole class, and shows which contexts are still wrong. Issues #3157-#3159 were
found this way from outside; these matrices are how we find the next ones
first.

```bash
just compat-matrix                       # every matrix, gated on gaps.txt
just compat-matrix operands --show 20    # one matrix, first 20 differences
python3 scripts/compat-matrix/run.py --wording operands   # stderr text gaps
python3 scripts/compat-matrix/run.py --locale C edges     # another locale
```

## Matrix files

Each `matrices/<name>.toml` holds:

| Key | Meaning |
|-----|---------|
| `description` | One line, written into emitted spec files |
| `setup` | Script run before every case (files the case uses) |
| `template` | The case, with `{axis}` placeholders (nested ones are expanded too) |
| `[axes]` | Axis name to list of values; the cases are the cartesian product |
| `compare` | `exact` (default): status, stdout, stderr emptiness. `shape`: status and which streams are empty, for help or version text |
| `exclude_commands` | Commands left out of `@commands` |
| `[command_args]` | Arguments a command needs before the axis value (`grep a`) |
| `emit_every` | Record every Nth matching case (large matrices); the live run still compares all of them |
| `emit_skip` | Regexes; matching cases are compared but never recorded (timings) |

An axis value of `"@commands"` expands to the commands bashkit provides that
are listed in `commands.txt` and that the host also has. The list is pinned to
the reference runner (ubuntu-24.04), so a tool that one runner image happens to
ship does not change what the gate counts. To cover a new builtin, add it to
the list and fix or record its gaps. Not yet covered (on CI runners, not in the
reference set): `xxd`, `hexdump`, `tree`, `uuidgen`, `parallel`, `envsubst`,
`busybox`, `column`, `/usr/bin/time`.

## What a matrix cannot find

Matrices use small inputs, so they do not see a limit, a cost that grows, or
memory charged twice. `limit_sweep_tests.rs` and
`array_growth_allocation_tests.rs` in `crates/bashkit/tests` sweep those.

A matrix also compares only the combinations somebody wrote down. The search
looks for the others.

## Nightly search

`search.py` draws a behaviour, up to four nested contexts and a size from
`search.toml`, runs the script in bashkit and in the host bash, and reduces
every difference to its smallest script. It reports four kinds of finding: a
different result, a limit met only because of the context, a cost that grows
faster than the input, and no answer in time.

```bash
just compat-search                       # one minute, a new seed
just compat-search --minutes 10 --seed 7
just compat-search --replay 7:1234       # one drawn script, reduced again
```

`compat-search.yml` runs it for 30 minutes every night on Ubuntu 24.04. The run
stays green with findings: a random search must not turn a PR or a release red.
`issue.sh` keeps them in one GitHub issue, "Nightly differential search:
findings", which it edits in place and leaves alone when there are none.

For each finding:

1. Fix the class, not the one script.
2. Add the class to a matrix. That is what stops it from coming back.
3. If it stays, file an issue and add an entry to `known.toml` with its number.

When somebody outside reports a difference, check whether `search.toml` could
have produced it. If not, a context or behaviour is missing: add the line with
the fix.

## Two gates

- **Spec cases.** `--emit crates/bashkit/tests/spec_cases/bash` writes every
  case bashkit matches as `matrix-<name>.test.sh`, with the output recorded
  from bash. The spec suite then keeps them green without bash on the runner.
  stderr is merged into an expectation only when the message has no
  locale-dependent quotes, the case prints nothing else, and bashkit already
  prints the same text. Regenerate the files; never edit them by hand.
- **Known gaps.** `gaps.txt` holds the most cases each matrix may have that
  differ from bash. A live run fails when a matrix has more and says when the
  number lags. Lower it (`--update-gaps`) in the change that earns it. Gaps
  rather than matches are counted so a runner without some tool (its cases
  are skipped) cannot fail the gate.

## What is not compared

- stderr text, unless `--wording` asks for it: GNU quotes operands as `'x'` in
  the C locale and `‘x’` in UTF-8, and many differences are a missing
  `Try '... --help'` line. `--wording` lists them for triage.
- Cases where the host lacks the tool (status 127) or the host tool hangs.
- Commands whose host program is a different implementation from the one
  bashkit follows (Info-ZIP, mawk, ripgrep wording, Perl shasum); see the
  comments in each matrix's `exclude_commands`.

## Adding a matrix

Pick a behaviour that should hold everywhere, list the contexts as axes, run
it, and read the `by <axis>` lines: an axis value that collects most of the
differences is the class to fix. Fix the class, emit, lower its gaps.

For anything a shell keeps (ids, traps, stdin, descriptors), nest the contexts:
a subshell inside a subshell, a pipeline inside a loop body. State that is right
one level down has been wrong two levels down (#3199, #3200).

## Races in bash

`wait` on a finished `<(...)` returns -1 in about 1 of 2,000 runs of bash 5.2.
So a case that differs asks bash up to three times more. bashkit runs once.
