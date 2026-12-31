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
# (3 to 7 minutes), so no shard has more than two.
SHARDS = {
    'core': [''],
    'cpython': ['cpython'],
    'python': ['python', 'typescript'],
    'python-cpython': ['python,cpython'],
    'terminal': ['terminal'],
    'sqlite': ['sqlite'],
}


def matrix() -> list[dict]:
    manifest = tomllib.loads((ROOT / 'crates/bashkit/fuzz/Cargo.toml').read_text())
    return [{'target': target['name'], 'features': ','.join(target.get('required-features', []))}
            for target in manifest['bin']]


def shard_of(row: dict) -> str:
    for shard, sets in SHARDS.items():
        if row['features'] in sets:
            return shard
    raise SystemExit(f"{row['target']}: add its features {row['features']!r} to a shard in {__file__}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--matrix', action='store_true')
    parser.add_argument('--shard', choices=[*SHARDS], help='Run one part of the targets')
    parser.add_argument('--target', help='Run one discovered target (default: all)')
    args = parser.parse_args()
    rows = matrix()
    if args.matrix:
        print(json.dumps({'include': rows}))
        return
    selected = [r for r in rows if (args.shard is None or shard_of(r) == args.shard)
                and (args.target is None or args.target == r['target'])]
    if not selected:
        parser.error('no targets selected')
    # Link the many targets without runtime features in parallel; `fuzz run`
    # below builds one at a time.
    if args.target is None and any(shard_of(r) == 'core' for r in selected):
        subprocess.run(['cargo', '+' + NIGHTLY, 'fuzz', 'build', '--codegen-units', '16'],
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
