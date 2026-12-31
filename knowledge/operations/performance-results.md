---
type: Playbook
title: Performance Results
description: Benchmark harnesses, result locations, naming, and publication contract.
tags:
  - bashkit
  - benchmarks
  - performance
---

# Performance Results and Site Aggregation

## Status
Implemented

Benchmark, Criterion, and LLM evaluation runs are historical artifacts. The
static site exposes the latest snapshot at `/benches` by aggregating those
artifacts during site build.

## Result Locations

Saved runs MUST write machine-readable data and Markdown reports to these
directories:

| Harness | Result directory | Site input |
|---------|------------------|------------|
| `bashkit-bench` | `crates/bashkit-bench/results/` | `bench-*.json` plus matching `bench-*.md` |
| Criterion benches | `crates/bashkit/benches/results/` | `criterion-*.md` |
| `bashkit-eval`, latest runs | `crates/bashkit-eval/results/mira/<run_id>/` | `cases/` (one site run per `bashkit_bash` target), `meta.json` |
| `bashkit-eval`, older runs | `crates/bashkit-eval/results/` | `eval-history.json`: scores only |
| `bashkit-replay` gap telemetry | `crates/bashkit-eval/results/gaps/` | `gaps-*.json` plus matching `gaps-*.md` |
| `git` beside real git | `contrib/git/benches/results/` | none |
| Oils spec pass rate | `scripts/oils-spec/results/` | `oils-spec-*.json` plus matching `oils-spec-*.md` |

Markdown files are the user-facing reports linked from `/benches`; JSON files
are the aggregation input for benchmark and eval summaries.
Save a new Criterion benchmark's first run as a baseline using
`criterion-<bench>-<moniker>-<timestamp>.md` in the Criterion result directory.

> `bashkit-eval` was reimplemented as a [mira](https://github.com/everruns/mira)
> study (see [Evaluation Framework](eval.md)). `mira.toml` points mira's run
> folders at `crates/bashkit-eval/results/mira/`; `build-performance-data.mjs`
> splits each run's `cases/` into one eval run per target (score = tasks
> passed / tasks scored, categories from `data/eval-tasks.jsonl`) and merges
> them with `eval-history.json`. The homepage eval table and hero stat are
> derived from the same generated timeline (latest full run per model within
> 7 days of the newest run), so they cannot drift from the results folder.

### Which eval runs stay

Only the raw data of the latest full lineup, and of runs newer than it, stays in
the tree. For the older ones the scores are kept: the tables in
`crates/bashkit-eval/README.md` and one entry per model in `eval-history.json`,
whose `ref` is a commit that still holds the raw files. When a new full lineup
replaces a run, copy its entries from `evalRuns` in `performance-timeline.json` to
`eval-history.json`, set `ref`, and delete the folder.

`report.html` and `report.json` repeat what `cases/` holds. `.gitignore` leaves
them out.

`just gaps` replays the runs that are in the tree, so its counts drop when runs
are archived. Compare only reports over the same runs.

Reports never hold the name of the computer: the moniker is `<os>-<arch>`, or
what `--moniker` says. A hostname often holds its owner's name.

## Run Commands

`just bench-git [ARGS]` measures the `git` command beside real git and saves the
report. `just bench-git --repo DIR --big` does it on a very large repository, such as
a clone of Linux.

Run a single Criterion benchmark with `cargo bench -p bashkit --bench <name>`.

`just bench-jq` builds both jq backends before measuring, pins a measurement
CPU where supported, alternates run order across three paired rounds, and saves
all Criterion estimates plus a Markdown comparison. It locates executables via
Cargo's JSON artifact API rather than private target layouts. `--quick` uses
thin LTO/eight codegen units for hill climbing; compare builds within the same
profile and record final results with the repository's ordinary bench profile.

Default benchmark recipes that represent a real run MUST save artifacts in the
directories above: `just bench`, `just bench-parallel`, `just bench-sqlite`, `just bench-python`,
`just gaps`, `just oils-spec`.

The comparison harness resolves `bash` from `PATH` and requires Bash 4 or newer
(case conversion and associative arrays are benchmarked). A missing or older
requested Bash oracle aborts the run instead of publishing misleading output
mismatches; macOS `/bin/bash` 3.2 is unsupported, so put an installed modern Bash
first on `PATH`. JSON reports include optional `runner_versions` metadata and
Markdown records the selected Bash path and version. The site transformer ignores
this additive field; historical reports remain readable. Regression tests in
`crates/bashkit-bench/src/runners.rs` cover PATH precedence and missing/old Bash.

`bashkit-eval` runs through the `mira` host (`just eval`, `just eval-scripting`);
mira writes its run folder under `crates/bashkit-eval/results/mira/<run_id>/`
(via `mira.toml`); commit full-lineup runs so `/benches` and the homepage pick
them up.

Non-saving exploratory commands may exist, but their names or comments must make
clear that they do not update the site.

After a successful saved run, the recipe MUST refresh generated site data:
`pnpm --dir site run data:performance` (updates local `/benches` without a full
site build). The equivalent dependency-free command is
`node site/scripts/build-performance-data.mjs`.

## Site Data Build

`site/scripts/build-performance-data.mjs` is the only supported transformer for
the `/benches` page. It reads the result directories above and writes
`site/src/data/performance-timeline.json`.

`site/package.json` MUST run that transformer in `prebuild`, so every
`pnpm run build` refreshes `/benches` from the latest committed result artifacts.

The transformer also emits `gapTelemetry`: `runs` (one point per
`gaps-*.json`: calls, gap calls and failed calls, recorded vs now) and
`latest` (that report's top 20 gaps and first 10 fixed gaps). `/benches`
renders both next to the Python startup panel.

The transformer also emits `pythonStartup`, one point per
`criterion-python-*.md` report: median first call and next call from the raw
start table, warm `python_call/<runtime>/print`, and CPython
`python_import/cpython/http_client` when present. `/benches` shows the latest
point (CPython vs Monty) and the CPython history. `just bench-python` produces
these reports.

The transformer also emits `oilsSpec`: `runs` (one point per
`oils-spec-*.json`: pass rate, bashkit passes among bash passes, Oils and
bashkit revisions) and `latest` (that report plus its 12 spec files with the
most misses). `/benches` renders both after the gap telemetry panels. See
[Oils Spec Pass Rate](oils-spec.md).

When changing result schemas, update the transformer and this spec in the same
PR. Do not hand-edit `performance-timeline.json` except by running the script.

## Browser package experiments

Browser transfer/startup reports use
`crates/bashkit-wasm/bench/results/wasm-*.{json,md}`. The scripts emit JSON to
stdout for explicit capture; browser measurements are exploratory and do not
refresh `/benches` or use the native/ Criterion schemas. They record exact
artifact hashes and compressed transfer bytes alongside cold Chromium timings.
CI gates deterministic size budgets and a bounded compatibility sample, not
noisy startup time. See [Browser Package](../runtimes/browser-package.md) and the
[methodology](../../crates/bashkit-wasm/bench/README.md).
