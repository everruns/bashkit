"""Release source identity and compiler credential isolation regressions."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]


def jobs(name):
    return yaml.safe_load((ROOT / '.github/workflows' / name).read_text())['jobs']


# Everything that builds, tests, signs or uploads what a release ships.
RELEASE_WORKFLOWS = (
    'add-ons.yml', 'c-api-binaries.yml', 'cli-binaries.yml', 'publish-add-ons.yml',
    'publish-js.yml', 'publish-python.yml', 'publish-wasm.yml', 'publish.yml',
    'release.yml', 'sign-windows-wheel.yml', 'wasi-binaries.yml', 'windows-signing.yml', 'windows-signing-smoke.yml',
)


def uses_actions_cache(step):
    """Whether a step reads or writes the Actions cache in a release run."""
    action = step.get('uses', '').split('@')[0].lower()
    options = step.get('with', {})
    if step.get('if') == '${{ !inputs.release }}':
        return False
    # Both cache by default, setup-node when package.json names npm.
    switch = {'astral-sh/setup-uv': 'enable-cache', 'actions/setup-node': 'package-manager-cache'}.get(action)
    if switch and options.get(switch) is not False:
        return True
    # rust-cache, actions/cache and the like, then `cache:` of the setup actions
    # and `sccache:` of maturin-action.
    return 'cache' in action or any(
        'cache' in key and value not in (False, 'false', '') for key, value in options.items())


class ReleaseSecurityTests(unittest.TestCase):
    def test_release_workflows_do_not_use_the_actions_cache(self):
        """THREAT[TM-INF-038]: a release tag reads the caches of main, so code that
        ran once in any job on main could put its files into what we publish."""
        for name in RELEASE_WORKFLOWS:
            for job_name, job in jobs(name).items():
                for step in job.get('steps', []):
                    with self.subTest(workflow=name, job=job_name, step=step.get('name') or step.get('uses')):
                        self.assertFalse(uses_actions_cache(step))

    def test_every_workflow_that_can_publish_is_on_the_no_cache_list(self):
        for path in (ROOT / '.github/workflows').glob('*.yml'):
            publishes = [
                name for name, job in jobs(path.name).items()
                if {'id-token', 'contents'} & {
                    k for k, v in (job.get('permissions') or {}).items() if v == 'write'}
            ]
            if publishes:
                with self.subTest(workflow=path.name, jobs=publishes):
                    self.assertIn(path.name, RELEASE_WORKFLOWS)

    def test_cache_detection(self):
        for step, expected in (
            ({'uses': 'actions/cache@x'}, True),
            ({'uses': 'actions/cache/restore@x'}, True),
            ({'uses': 'Swatinem/rust-cache@x'}, True),
            ({'uses': 'actions/setup-node@x', 'with': {'cache': 'pnpm', 'package-manager-cache': False}}, True),
            ({'uses': 'actions/setup-node@x', 'with': {'node-version': '24'}}, True),
            ({'uses': 'actions/setup-node@x', 'with': {'package-manager-cache': False}}, False),
            ({'uses': 'astral-sh/setup-uv@x'}, True),
            ({'uses': 'astral-sh/setup-uv@x', 'with': {'enable-cache': False}}, False),
            ({'uses': 'PyO3/maturin-action@x', 'with': {'sccache': 'true'}}, True),
            ({'uses': 'Swatinem/rust-cache@x', 'if': '${{ !inputs.release }}'}, False),
            ({'run': 'echo cache'}, False),
        ):
            with self.subTest(step=step):
                self.assertEqual(uses_actions_cache(step), expected)

    def test_crates_oidc_is_scoped_to_publish_jobs_after_verification(self):
        workflow = yaml.safe_load((ROOT / '.github/workflows/publish.yml').read_text())
        self.assertNotIn('id-token', workflow['permissions'])
        for name, job in workflow['jobs'].items():
            with self.subTest(job=name):
                if not name.startswith('publish-'):
                    self.assertNotIn('id-token', job.get('permissions', {}))
                    continue
                self.assertEqual(job['environment'], 'release')
                self.assertEqual(job['permissions'], {'contents': 'read', 'id-token': 'write'})
                steps = job['steps']
                auth = next(i for i, s in enumerate(steps) if s.get('id') == 'auth')
                self.assertRegex(steps[auth]['uses'], r'^rust-lang/crates-io-auth-action@[0-9a-f]{40}$')
                self.assertIn('--dry-run', steps[auth - 1]['run'])
                publish = steps[auth + 1]
                self.assertIn('cargo publish --no-verify', publish['run'])
                self.assertEqual(publish['env']['CARGO_REGISTRY_TOKEN'], '${{ steps.auth.outputs.token }}')
                for step in steps[:auth]:
                    self.assertNotIn('CARGO_REGISTRY_TOKEN', step.get('env', {}))
        self.assertNotIn('secrets.CARGO_REGISTRY_TOKEN', (ROOT / '.github/workflows/publish.yml').read_text())

    def test_homebrew_tap_token_is_an_environment_secret_of_one_step(self):
        """The tap PAT is a `homebrew-tap` environment secret, not a Doppler fetch.

        Anyone holding it can push a formula that `brew install` users run, so
        it must be readable only by a tag-gated deployment of this one job.
        """
        workflow = (ROOT / '.github/workflows/cli-binaries.yml').read_text()
        self.assertNotIn('doppler', workflow.lower())
        for name, job in jobs('cli-binaries.yml').items():
            with self.subTest(job=name):
                holders = [s for s in job['steps'] if 'secrets.HOMEBREW_TAP_GITHUB_TOKEN' in json.dumps(s)]
                if name != 'update-homebrew':
                    self.assertEqual(holders, [])
                    self.assertNotIn('environment', job)
                    continue
                self.assertEqual(job['environment'], 'homebrew-tap')
                self.assertEqual(job['permissions'], {'contents': 'read'})
                self.assertEqual([s['name'] for s in holders], ['Push formula to homebrew-tap'])
                self.assertEqual(holders[0]['env']['GH_PAT'], '${{ secrets.HOMEBREW_TAP_GITHUB_TOKEN }}')

    def test_homebrew_push_passes_token_only_through_askpass(self):
        step = next(s for s in jobs('cli-binaries.yml')['update-homebrew']['steps']
                    if s.get('name') == 'Push formula to homebrew-tap')
        stub_source = f"#!{os.sys.executable}\n" + r'''
import json, os, pathlib, subprocess, sys
with open(os.environ['CALL_LOG'], 'a') as log:
    log.write(json.dumps(sys.argv[1:]) + '\n')
assert not any('tap-secret' in arg for arg in sys.argv)
askpass = os.environ['GIT_ASKPASS']
assert subprocess.check_output([askpass, 'Password:'], text=True).strip() == 'tap-secret'
assert subprocess.check_output([askpass, 'Username:'], text=True).strip() == 'x-access-token'
if sys.argv[1] == 'clone':
    pathlib.Path('tap/Formula').mkdir(parents=True)
if sys.argv[1] == 'diff':
    sys.exit(1)
'''
        script = step['run']
        self.assertNotIn('${{', script)
        for token, expected in (('tap-secret', 0), ('', 1)):
            with self.subTest(token=bool(token)), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'bin').mkdir()
                (root / 'bin' / 'git').write_text(stub_source)
                (root / 'bin' / 'git').chmod(0o755)
                (root / 'bashkit.rb').write_text('fixture formula\n')
                log = root / 'calls.jsonl'
                env = {**os.environ, 'PATH': f"{root / 'bin'}{os.pathsep}{os.environ['PATH']}",
                       'CALL_LOG': str(log), 'GH_PAT': token, 'RELEASE_TAG': 'v1.2.3'}
                result = subprocess.run(['/bin/bash', '-e', '-o', 'pipefail', '-c', script],
                                        env=env, cwd=root, capture_output=True, text=True)
                self.assertEqual(result.returncode, expected, result.stderr + result.stdout)
                if expected:
                    self.assertIn('HOMEBREW_TAP_GITHUB_TOKEN is not set', result.stdout)
                    self.assertFalse(log.exists())
                    continue
                calls = [json.loads(line) for line in log.read_text().splitlines()]
                self.assertIn(['push', 'origin', 'main'], calls)
                self.assertEqual((root / 'tap/Formula/bashkit.rb').read_text(), 'fixture formula\n')

    def test_binary_builds_use_validated_immutable_commit(self):
        for name in ('c-api-binaries.yml', 'cli-binaries.yml', 'publish.yml'):
            with self.subTest(workflow=name):
                workflow = jobs(name)
                validator = workflow['validate-tag']
                source = next(s for s in validator['steps'] if s.get('name') == 'Verify tag source')
                self.assertEqual(validator['outputs']['sha'], '${{ steps.source.outputs.sha }}')
                self.assertEqual(source['id'], 'source')
                builds = [job for key, job in workflow.items() if key not in ('validate-tag', 'verify-publish')] if name == 'publish.yml' else [workflow['build']]
                for build in builds:
                    checkout = next(s for s in build['steps'] if s.get('uses', '').startswith('actions/checkout@'))
                    self.assertEqual(checkout['with']['ref'], '${{ needs.validate-tag.outputs.sha }}')
                    self.assertIn('validate-tag', build['needs'])
                # Re-fetch can move a tag. Version validation must read that same
                # resolved tree, never the earlier checkout's Cargo.toml.
                script = source['run']
                self.assertLess(script.index('git fetch'), script.index('git checkout --detach "$TAG_SHA"'))
                self.assertLess(script.index('git checkout --detach "$TAG_SHA"'), script.index('CARGO_VERSION='))
                self.assertGreater(script.index('echo "sha=$TAG_SHA"'), script.index('git merge-base'))

    def test_validation_reads_refetched_tree_and_returns_stable_sha(self):
        for name in ('c-api-binaries.yml', 'cli-binaries.yml', 'publish.yml'):
            with self.subTest(workflow=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                origin = root / 'origin'
                checkout = root / 'checkout'
                def git(*args, cwd=origin):
                    return subprocess.check_output(['git', *args], cwd=cwd, stderr=subprocess.DEVNULL, text=True).strip()
                origin.mkdir()
                git('init', '-b', 'main')
                git('config', 'user.name', 'Release test fixture')
                git('config', 'user.email', 'fixture@example.invalid')
                (origin / 'Cargo.toml').write_text('version = "1.2.3"\n')
                git('add', '.')
                git('commit', '-m', 'valid release')
                valid = git('rev-parse', 'HEAD')
                git('tag', 'v1.2.3')
                git('clone', str(origin), str(checkout), cwd=root)
                script = next(s['run'] for s in jobs(name)['validate-tag']['steps'] if s.get('name') == 'Verify tag source')
                output = root / 'outputs'
                env = dict(os.environ, RELEASE_TAG='v1.2.3', GITHUB_SHA=valid, GITHUB_REF='refs/tags/v1.2.3', GITHUB_OUTPUT=str(output))
                result = subprocess.run(['bash', '-e', '-c', script], cwd=checkout, env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f'sha={valid}', output.read_text())
                # Remote tag now points at a different version; the old checkout
                # still has the valid manifest, so validating it would be a bypass.
                (origin / 'Cargo.toml').write_text('version = "9.9.9"\n')
                git('commit', '-am', 'different source')
                moved = git('rev-parse', 'HEAD')
                git('tag', '-f', 'v1.2.3')
                env['GITHUB_SHA'] = moved
                output.unlink()
                result = subprocess.run(['bash', '-e', '-c', script], cwd=checkout, env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('does not match Cargo.toml', result.stderr)
                self.assertFalse(output.exists())
                # The successful validation's exported SHA still builds old source.
                git('checkout', '--detach', valid, cwd=checkout)
                self.assertEqual((checkout / 'Cargo.toml').read_text(), 'version = "1.2.3"\n')

    def test_wasi_module_is_built_only_at_a_release_tag(self):
        """THREAT[TM-INF-038]: no input chooses the source, so no run on main builds another commit."""
        text = (ROOT / '.github/workflows/wasi-binaries.yml').read_text()
        self.assertNotIn('inputs', text.split('\njobs:')[1])
        workflow = jobs('wasi-binaries.yml')
        for job in workflow.values():
            for step in job['steps']:
                if step.get('uses', '').startswith('actions/checkout@'):
                    self.assertNotIn('ref', step.get('with', {}))
        self.assertNotIn('permissions', workflow['build'])
        self.assertEqual(workflow['build']['needs'], 'verify-tag')
        self.assertEqual(workflow['upload']['needs'], 'build')
        script = next(s['run'] for s in workflow['verify-tag']['steps'] if s.get('name') == 'Verify tag source')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args, cwd=root / 'origin'):
                return subprocess.check_output(['git', *args], cwd=cwd, stderr=subprocess.DEVNULL, text=True).strip()
            (root / 'origin').mkdir()
            git('init', '-b', 'main')
            git('config', 'user.name', 'Release test fixture')
            git('config', 'user.email', 'fixture@example.invalid')
            (root / 'origin/Cargo.toml').write_text('version = "1.2.3"\n')
            git('add', '.')
            git('commit', '-m', 'release')
            release = git('rev-parse', 'HEAD')
            git('checkout', '-b', 'other')
            git('commit', '--allow-empty', '-m', 'not on main')
            outside = git('rev-parse', 'HEAD')
            git('clone', str(root / 'origin'), str(root / 'checkout'), cwd=root)
            for ref_type, name, sha, reason in (
                    ('tag', 'v1.2.3', release, None),
                    ('branch', 'main', release, 'run this at a release tag'),
                    ('tag', 'nightly', release, 'run this at a release tag'),
                    ('tag', 'v1.2.4', release, 'does not match Cargo.toml'),
                    ('tag', 'v1.2.3', outside, 'not reachable from origin/main')):
                with self.subTest(ref_type=ref_type, name=name, reason=reason):
                    git('checkout', '--detach', sha, cwd=root / 'checkout')
                    env = dict(os.environ, GITHUB_REF_TYPE=ref_type, GITHUB_REF_NAME=name, GITHUB_SHA=sha,
                               GITHUB_REF=f'refs/{ref_type}s/{name}')
                    result = subprocess.run(['bash', '-e', '-c', script], cwd=root / 'checkout', env=env,
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 1 if reason else 0, result.stderr)
                    self.assertIn(reason or '', result.stderr)

    def test_crates_recovery_builds_original_tag_from_current_main_only(self):
        workflow = jobs('publish.yml')['validate-tag']
        script = next(s['run'] for s in workflow['steps'] if s.get('name') == 'Verify tag source')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            origin = root / 'origin'
            checkout = root / 'checkout'
            origin.mkdir()
            def git(*args, cwd=origin):
                return subprocess.check_output(['git', *args], cwd=cwd, stderr=subprocess.DEVNULL, text=True).strip()
            git('init', '-b', 'main')
            git('config', 'user.name', 'Release test fixture')
            git('config', 'user.email', 'fixture@example.invalid')
            (origin / 'Cargo.toml').write_text('version = "1.2.3"\n')
            git('add', '.')
            git('commit', '-m', 'release')
            release = git('rev-parse', 'HEAD')
            git('tag', 'v1.2.3')
            # Main can advance its manifest; recovery must still read the old tag.
            (origin / 'Cargo.toml').write_text('version = "1.2.4"\n')
            git('commit', '-am', 'workflow repair')
            current = git('rev-parse', 'HEAD')
            git('clone', str(origin), str(checkout), cwd=root)
            output = root / 'outputs'
            env = dict(os.environ, RELEASE_TAG='v1.2.3', GITHUB_SHA=current,
                       GITHUB_REF='refs/heads/main', GITHUB_OUTPUT=str(output))
            result = subprocess.run(['bash', '-e', '-c', script], cwd=checkout, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f'sha={release}', output.read_text())
            self.assertEqual(git('rev-parse', 'HEAD', cwd=checkout), release)
            for ref, sha in (('refs/heads/other', current), ('refs/heads/main', release),
                             ('refs/tags/v9.9.9', release)):
                output.unlink(missing_ok=True)
                env.update(GITHUB_REF=ref, GITHUB_SHA=sha)
                result = subprocess.run(['bash', '-e', '-c', script], cwd=checkout, env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(output.exists())

    def test_registry_verification_uses_workflow_code_and_validated_version(self):
        job = jobs('publish.yml')['verify-publish']
        checkout = next(s for s in job['steps'] if s.get('uses', '').startswith('actions/checkout@'))
        self.assertEqual(checkout['with']['ref'], '${{ github.sha }}')
        verify = next(s for s in job['steps'] if s.get('name') == 'Verify crates.io versions')
        self.assertEqual(verify['env']['RELEASE_TAG'], '${{ needs.validate-tag.outputs.tag }}')
        self.assertIn('EXPECTED="${RELEASE_TAG#v}"', verify['run'])
        self.assertNotIn('Cargo.toml', verify['run'])

    def test_crates_release_tag_input_resolution(self):
        script = next(s['run'] for s in jobs('publish.yml')['validate-tag']['steps']
                      if s.get('name') == 'Validate workflow input')
        for event, release, input_tag, ref, expected in (
            ('workflow_dispatch', '', 'v1.2.3', 'refs/heads/main', 'v1.2.3'),
            ('workflow_dispatch', '', '', 'refs/tags/v1.2.3', 'v1.2.3'),
            ('release', 'v1.2.3', '', 'refs/tags/v1.2.3', 'v1.2.3'),
            ('workflow_dispatch', '', '', 'refs/heads/main', None),
            ('workflow_dispatch', '', 'v1.2.3-rc1', 'refs/heads/main', None),
        ):
            with self.subTest(event=event, input=input_tag, ref=ref), tempfile.TemporaryDirectory() as directory:
                output = Path(directory) / 'outputs'
                env = dict(os.environ, EVENT_NAME=event, RELEASE_TAG=release, INPUT_TAG=input_tag,
                           GITHUB_REF=ref, GITHUB_OUTPUT=str(output))
                result = subprocess.run(['bash', '-e', '-c', script], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, expected is not None, result.stderr)
                if expected:
                    self.assertIn(f'tag={expected}', output.read_text())

    def test_cpython_size_gate_checks_a_packaged_archive(self):
        step = next(s for s in jobs('publish.yml')['publish-bashkit-cpython-wasm']['steps']
                    if s.get('name') == 'Verify bashkit-cpython-wasm package without credentials')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cargo = root / 'cargo'
            # Cargo 1.95 publish dry-runs leave their archive in tmp-crate;
            # only `cargo package` finalizes the target/package archive.
            cargo.write_text("#!/usr/bin/env python3\nimport os,sys\nfrom pathlib import Path\nassert 'CARGO_REGISTRY_TOKEN' not in os.environ\nif sys.argv[1] == 'package':\n    assert '--no-verify' not in sys.argv\n    path=Path(os.environ['CARGO_TARGET_DIR']) / 'package/bashkit-cpython-wasm-1.2.3.crate'\nelse:\n    assert sys.argv[1] == 'publish' and '--dry-run' in sys.argv\n    path=Path(os.environ['CARGO_TARGET_DIR']) / 'package/tmp-crate/bashkit-cpython-wasm-1.2.3.crate'\npath.parent.mkdir(parents=True,exist_ok=True)\nwith path.open('wb') as archive:\n    archive.truncate(int(os.environ['ARCHIVE_SIZE']))\n")
            cargo.chmod(0o755)
            (root / 'Cargo.toml').write_text('version = "1.2.3"\n')
            env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}')
            env.pop('CARGO_REGISTRY_TOKEN', None)
            env['CARGO_TARGET_DIR'] = str(root / 'target')
            for size, accepted in ((10485759, True), (10485760, False)):
                with self.subTest(size=size):
                    env['ARCHIVE_SIZE'] = str(size)
                    result = subprocess.run(['bash', '-e', '-c', step['run']], cwd=root,
                                            env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode == 0, accepted, result.stderr)
                    if not accepted:
                        self.assertIn('exceeds the crates.io 10 MiB limit', result.stdout)

    def test_verification_compiler_never_inherits_registry_token(self):
        for name in ('publish-bashkit', 'publish-bashkit-cli'):
            with self.subTest(job=name), tempfile.TemporaryDirectory() as directory:
                job = jobs('publish.yml')[name]
                steps = [s for s in job['steps'] if 'cargo publish' in s.get('run', '')]
                self.assertEqual(len(steps), 2)
                self.assertNotIn('CARGO_REGISTRY_TOKEN', job.get('env', {}))
                root = Path(directory)
                cargo = root / 'cargo'
                cargo.write_text('#!/usr/bin/env python3\nimport json,os,sys\nwith open(os.environ["TRACE"], "a") as f: f.write(json.dumps({"args":sys.argv[1:],"token":os.environ.get("CARGO_REGISTRY_TOKEN")})+"\\n")\n')
                cargo.chmod(0o755)
                trace = root / 'trace'
                for step in steps:
                    env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}', TRACE=str(trace))
                    env.pop('CARGO_REGISTRY_TOKEN', None)
                    if 'CARGO_REGISTRY_TOKEN' in step.get('env', {}):
                        env['CARGO_REGISTRY_TOKEN'] = 'sentinel-registry-secret'
                    subprocess.run(['bash', '-e', '-c', step['run']], env=env, check=True)
                calls = [json.loads(line) for line in trace.read_text().splitlines()]
                self.assertIn('--dry-run', calls[0]['args'])
                self.assertNotIn('--no-verify', calls[0]['args'])
                self.assertIsNone(calls[0]['token'])
                self.assertIn('--no-verify', calls[1]['args'])
                self.assertNotIn('--dry-run', calls[1]['args'])
                self.assertEqual(calls[1]['token'], 'sentinel-registry-secret')


if __name__ == '__main__':
    unittest.main()
