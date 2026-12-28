"""Exercise CI gates and the environment passed to secret-using examples."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]


class MaintenanceSecurityTests(unittest.TestCase):
    def test_check_gate_rejects_each_failed_job(self):
        jobs = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']
        gate = jobs['check']
        success_script = re.sub(r'\$\{\{ needs\.([\w-]+)\.result \}\}', 'success', gate['steps'][0]['run'])
        self.assertEqual(subprocess.run(['bash', '-c', success_script], capture_output=True).returncode, 0)
        for failed in set(jobs) - {'check'}:
            with self.subTest(job=failed):
                self.assertIn(failed, gate['needs'])
                script = gate['steps'][0]['run']
                script = re.sub(r'\$\{\{ needs\.([\w-]+)\.result \}\}',
                                lambda m: 'failure' if m[1] == failed else 'success', script)
                result = subprocess.run(['bash', '-c', script], capture_output=True)
                self.assertNotEqual(result.returncode, 0)

    def test_nightly_geiger_requires_a_valid_report_and_rust_coverage(self):
        jobs = yaml.safe_load((ROOT / '.github/workflows/nightly.yml').read_text())['jobs']
        steps = jobs['security-analysis']['steps']
        audit = next(step for step in steps if step.get('name') == 'Run cargo-geiger (unsafe code audit)')
        upload = next(step for step in steps if step.get('name') == 'Upload geiger report')
        self.assertEqual(audit.get('shell'), 'bash')
        self.assertFalse(audit.get('continue-on-error', False))
        self.assertEqual(upload['if'], 'always()')
        self.assertEqual(upload['with']['path'].splitlines(), ['geiger-*.json*', 'geiger-diagnostics.txt'])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo = root / 'cargo'
            cargo.write_text(
                '#!/bin/sh\n'
                '[ "$*" = "geiger --manifest-path $PWD/crates/bashkit/Cargo.toml --locked --all-features --output-format Json" ] || exit 64\n'
                'printf "%s\\n" "$GEIGER_OUTPUT"\n'
                'printf "%s" "$GEIGER_DIAGNOSTICS" >&2\n'
                'exit "$GEIGER_EXIT"\n'
            )
            cargo.chmod(0o755)
            env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ['PATH'])
            report = {
                'packages': [{'package': {'id': {'name': 'bashkit'}}}],
                'packages_without_metrics': [],
                'used_but_not_scanned_files': [
                    str(root / 'target/debug/build/dependency/out/generated.rs'),
                    str(root / 'README.md'),
                ],
            }
            for name, output, exit_code, expected in (
                ('complete', report, 0, 0),
                ('geiger failure', report, 7, 7),
                ('no report', {}, 0, 5),
                ('invalid report', {'packages': report['packages']}, 0, 5),
                ('no Bashkit', dict(report, packages=[]), 0, 5),
                ('missing package metrics', dict(report, packages_without_metrics=['dep']), 0, 5),
                ('unscanned Rust input', dict(report, used_but_not_scanned_files=['/src/lib.rs']), 0, 5),
            ):
                with self.subTest(name=name):
                    raw_output = '{"$message_type":"artifact"}\n' + json.dumps(output)
                    result = subprocess.run(
                        ['bash', '-e', '-o', 'pipefail', '-c', audit['run']], cwd=root,
                        env=dict(env, GEIGER_OUTPUT=raw_output, GEIGER_EXIT=str(exit_code),
                                 GEIGER_DIAGNOSTICS=''),
                        capture_output=True, text=True,
                    )
                    self.assertEqual(result.returncode, expected, result.stderr)
                    self.assertEqual((root / 'geiger-output.jsonl').read_text(), raw_output + '\n')
                    if expected == 0:
                        self.assertEqual(json.loads((root / 'geiger-report.json').read_text()), report)

            for path, expected in ((root / 'src/lib.rs', 1), (root.parent / 'dependency.rs', 0)):
                with self.subTest(parser_error=path):
                    diagnostic = f'Failed to parse file: {path}, syntax error\n'
                    result = subprocess.run(
                        ['bash', '-e', '-o', 'pipefail', '-c', audit['run']], cwd=root,
                        env=dict(env, GEIGER_OUTPUT=json.dumps(report), GEIGER_EXIT='0',
                                 GEIGER_DIAGNOSTICS=diagnostic),
                        capture_output=True, text=True,
                    )
                    self.assertEqual(result.returncode, expected, result.stderr)
                    self.assertEqual((root / 'geiger-diagnostics.txt').read_text(), diagnostic)

    def test_optional_ci_examples_skip_without_key(self):
        """LLM examples read the OpenRouter repository secret only on push and
        skip, rather than fail, when it is missing or the API is down."""
        steps = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']['examples']['steps']
        detect = next(step for step in steps if step.get('id') == 'openrouter')
        self.assertEqual(detect['if'], "matrix.part == 'build' && github.event_name == 'push'")
        for name in ('Run LLM agent example', 'Run harness OpenAI joke example'):
            run = next(step for step in steps if step.get('name') == name)
            self.assertTrue(run['continue-on-error'])
            self.assertEqual(run['if'], "steps.openrouter.outputs.available == 'true'")
            self.assertTrue(all(value == '${{ secrets.OPENROUTER_API_KEY }}'
                                for key, value in run['env'].items() if key.endswith('_API_KEY')))
