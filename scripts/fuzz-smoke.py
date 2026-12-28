#!/usr/bin/env python3
"""Discover every fuzz target from Cargo.toml and run bounded PR smoke coverage."""
from __future__ import annotations
import argparse
import json
from pathlib import Path
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
NIGHTLY = 'nightly-2026-10-30'

# The parts that CI runs side by side. Each lists the runtime features of its
# targets, and every distinct set is one more sanitizer build of bashkit
# (3 to 7 minutes), so no shard has more than two. `owned-jq` is separate.
SHARDS = {
    'core': ['', 'plan_differential'],
    'cpython': ['cpython'],
    'python': ['python', 'typescript'],
    'python-cpython': ['python,cpython'],
    'terminal': ['terminal'],
    'sqlite': ['sqlite'],
}
OWNED_JQ = 'owned-jq'


def matrix() -> list[dict]:
    manifest = tomllib.loads((ROOT / 'crates/bashkit/fuzz/Cargo.toml').read_text())
    rows = []
    for target in manifest['bin']:
        required = target.get('required-features', [])
        for enabled in (False, True):
            if 'plan_differential' in required and not enabled:
                continue
            # jq/yq value lifecycles need independent coverage of both storage
            # backends. Keep unrelated runtime fuzzers out of that extra axis.
            jq_modes = (False, True) if target['name'].startswith(('jq_', 'yq_')) else (False,)
            for owned in jq_modes:
                features = (required + (['experimental_execution_plan'] if enabled else [])
                            + (['experimental_jq'] if owned else []))
                rows.append({'target': target['name'], 'execution_plan': enabled,
                             'experimental_jq': owned, 'features': ','.join(features)})
    return rows


def shard_of(row: dict) -> str:
    if row['experimental_jq']:
        return OWNED_JQ
    runtime = ','.join(f for f in row['features'].split(',') if f != 'experimental_execution_plan')
    for shard, sets in SHARDS.items():
        if runtime in sets:
            return shard
    raise SystemExit(f"{row['target']}: add its features {runtime!r} to a shard in {__file__}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--matrix', action='store_true')
    parser.add_argument('--execution-plan', action='store_true')
    parser.add_argument('--experimental-jq', action='store_true')
    parser.add_argument('--shard', choices=[*SHARDS, OWNED_JQ], help='Run one part of the targets')
    parser.add_argument('--target', help='Run one discovered target (default: all)')
    args = parser.parse_args()
    rows = matrix()
    if args.matrix:
        print(json.dumps({'include': rows}))
        return
    selected = [r for r in rows if r['execution_plan'] == args.execution_plan
                and (shard_of(r) == args.shard if args.shard
                     else r['experimental_jq'] == args.experimental_jq)
                and (args.target is None or args.target == r['target'])]
    if not selected:
        parser.error('no targets selected')
    # Link the many targets without runtime features in parallel; `fuzz run`
    # below builds one at a time.
    if args.target is None and any(shard_of(r) == 'core' for r in selected):
        features = ['--features', 'experimental_execution_plan'] if args.execution_plan else []
        subprocess.run(['cargo', '+' + NIGHTLY, 'fuzz', 'build', '--codegen-units', '16', *features],
                       cwd=ROOT / 'crates/bashkit', check=True)
    for row in selected:
        command = ['cargo', '+' + NIGHTLY, 'fuzz', 'run', '--codegen-units', '16']
        if row['features']:
            command += ['--features', row['features']]
        command += [row['target'], '--', '-runs=256', '-max_total_time=15',
                    '-max_len=512', '-timeout=10', '-print_final_stats=1']
        print(' '.join(command), flush=True)
        subprocess.run(command, cwd=ROOT / 'crates/bashkit', check=True)


if __name__ == '__main__':
    main()
