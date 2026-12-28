"""Guard against feature-on CI that merely compiles or omits security paths."""
from pathlib import Path
import importlib.util
import re
import subprocess
import tomllib
import unittest
import yaml

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('fuzz_smoke', ROOT / 'scripts/fuzz-smoke.py')
fuzz = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fuzz)


def modes(job):
    matrix = job.get('strategy', {}).get('matrix', {})
    return set(matrix.get('execution_plan', [])) | {
        row['execution_plan'] for row in matrix.get('include', []) if 'execution_plan' in row
    }


class UniqueKeys(yaml.SafeLoader):
    def construct_mapping(self, node, deep=False):
        keys = [key.value for key, _ in node.value]
        if len(keys) != len(set(keys)):
            raise ValueError('duplicate YAML key: ' + str(keys))
        return super().construct_mapping(node, deep=deep)


class ExecutionPlanCI(unittest.TestCase):
    def test_workflow_mappings_do_not_shadow_env_or_other_keys(self):
        for workflow in (ROOT / '.github/workflows').glob('*.yml'):
            with self.subTest(workflow=workflow.name):
                yaml.load(workflow.read_text(), Loader=UniqueKeys)

    def test_full_core_and_security_suites_keep_both_engines(self):
        jobs = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']
        self.assertEqual(modes(jobs['test']), {False, True})
        commands = '\n'.join(str(step.get('run', '')) for step in jobs['test']['steps'])
        for line in commands.splitlines():
            if 'cargo test ' in line:
                self.assertIn('experimental_execution_plan', line)
        for suite in ['--workspace --lib --bins $(python3 scripts/ci-test-targets.py)',
                      '--workspace --test integration --test cli_oneshot', '--doc', 'security_failpoint_tests',
                      'proptest_security', '--lib --test security_failpoint_tests']:
            self.assertIn(suite, commands)
        self.assertEqual(modes(jobs['fuzz-check']), {False, True})
        self.assertTrue(any('scripts/fuzz-smoke.py' in str(s.get('run', ''))
                            for s in jobs['fuzz-check']['steps']))
        self.assertIn('test', jobs['check']['needs'])
        self.assertIn('fuzz-check', jobs['check']['needs'])

    def test_every_test_step_runs_in_exactly_one_suite(self):
        """A step with a misspelt or missing suite would never run, or run seven times."""
        for name, axis in {'test': 'suite', 'examples': 'part'}.items():
            job = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs'][name]
            values = set(job['strategy']['matrix'][axis])
            used = set()
            for step in job['steps']:
                if 'cargo ' not in str(step.get('run', '')):
                    continue
                with self.subTest(job=name, step=step['name']):
                    match = re.match(rf"matrix\.{axis} == '([\w-]+)'", step.get('if', ''))
                    self.assertIsNotNone(match)
                    self.assertIn(match[1], values)
                    used.add(match[1])
            self.assertEqual(used, values)

    def test_workspace_suite_runs_every_other_test_target(self):
        listed = subprocess.run(['python3', 'scripts/ci-test-targets.py'], cwd=ROOT, check=True,
                                capture_output=True, text=True).stdout.split()
        files = {path.stem for path in ROOT.glob('crates/*/tests/*.rs')}
        # `tool_registry_tests` needs features and has the scripted tool step.
        self.assertEqual(files - set(listed), {'tool_registry_tests', 'cli_oneshot'})
        self.assertNotIn('integration', listed)

    def test_fuzz_shards_cover_every_target_once(self):
        job = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']['fuzz-check']
        self.assertEqual({fuzz.shard_of(row) for row in fuzz.matrix()},
                         set(job['strategy']['matrix']['shard']))

    def test_pull_requests_do_not_save_build_caches(self):
        """One round of caches is close to the 10 GB of the repository; caches of
        pull requests, which only they can read, pushed out those of main."""
        for workflow in ROOT.glob('.github/workflows/*.yml'):
            data = yaml.safe_load(workflow.read_text())
            if 'pull_request' not in (data.get(True) or {}):
                continue
            for name, job in data['jobs'].items():
                for step in job.get('steps', []):
                    if step.get('uses', '').startswith('Swatinem/rust-cache@'):
                        with self.subTest(workflow=workflow.name, job=name):
                            self.assertEqual(step.get('with', {}).get('save-if'),
                                             "${{ github.ref == 'refs/heads/main' }}")

    def test_cargo_fuzz_features_use_one_comma_separated_option(self):
        workflow = (ROOT / '.github/workflows/ci.yml').read_text()
        for line in workflow.splitlines():
            if ' fuzz build ' in line:
                self.assertEqual(line.count('--features'), 1, line)
                self.assertIn('--codegen-units 16', line)

    def test_each_fuzzer_runs_in_each_supported_mode_with_required_features(self):
        manifest = tomllib.loads((ROOT / 'crates/bashkit/fuzz/Cargo.toml').read_text())
        rows = fuzz.matrix()
        for target in manifest['bin']:
            selected = [r for r in rows if r['target'] == target['name']]
            required = set(target.get('required-features', []))
            expected = {True} if 'plan_differential' in required else {False, True}
            self.assertEqual({r['execution_plan'] for r in selected}, expected)
            for row in selected:
                features = set(filter(None, row['features'].split(',')))
                self.assertLessEqual(required, features)
                self.assertEqual('experimental_execution_plan' in features, row['execution_plan'])
        self.assertIn('bashkit/experimental_execution_plan', manifest['features']['experimental_execution_plan'])

    def test_binding_artifacts_and_sanitizers_cover_both_modes(self):
        for workflow, names in {
            'ci.yml': ['wasm-web', 'windows-containment', 'test-windows', 'cpython-platforms'],
            'python.yml': ['test', 'build-wheel', 'callback-platforms'],
            'js.yml': ['build-and-test', 'callback-platforms'],
            'coverage.yml': ['coverage'],
            'nightly.yml': ['asan', 'miri', 'python-stress-soak', 'ts-stress-soak'],
            'windows-nightly.yml': ['windows-tests'],
            'bash-oracle.yml': ['scoreboard'],
        }.items():
            jobs = yaml.safe_load((ROOT / '.github/workflows' / workflow).read_text())['jobs']
            for name in names:
                with self.subTest(workflow=workflow, job=name):
                    self.assertEqual(modes(jobs[name]), {False, True})
        python = (ROOT / '.github/workflows/python.yml').read_text()
        self.assertEqual(python.count('name: python-wheel-${{ matrix.execution_plan }}'), 2)
