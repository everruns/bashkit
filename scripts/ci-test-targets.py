#!/usr/bin/env python3
"""Print `--test NAME` for every integration test target except `integration`.

CI runs that binary as a job of its own, because it takes most of the time, with
`cli_oneshot`, which makes cargo build the `bashkit` binary that it spawns. Cargo has no way to say "all but one", and `--test '*'` fails on a target whose
required features are off, where `--tests` skips it. Such targets are skipped
here too; ci.yml runs them in the step that turns their features on.
"""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
OWN_JOB = {'integration', 'cli_oneshot'}


def targets() -> list[str]:
    metadata = json.loads(subprocess.run(
        ['cargo', 'metadata', '--no-deps', '--format-version', '1'],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout)
    names = {target['name'] for package in metadata['packages'] for target in package['targets']
             if 'test' in target['kind'] and target['test'] and not target.get('required-features')}
    return sorted(names - OWN_JOB)


if __name__ == '__main__':
    print(' '.join(f'--test {name}' for name in targets()))
