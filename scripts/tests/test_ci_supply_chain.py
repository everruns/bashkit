"""Keep CI credentials read-only and release examples on reviewed dependencies."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]


class CISupplyChainTests(unittest.TestCase):
    def test_ci_has_no_write_permission_or_persisted_checkout_token(self):
        workflow = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())
        self.assertEqual(workflow['permissions'], {'contents': 'read'})
        for job in workflow['jobs'].values():
            self.assertNotIn('write', job.get('permissions', {}).values())
            for step in job.get('steps', []):
                if step.get('uses', '').startswith('actions/checkout@'):
                    self.assertIs(step.get('with', {}).get('persist-credentials'), False)

    def test_release_examples_install_lockfile_and_use_built_binding(self):
        workflow = yaml.safe_load((ROOT / '.github/workflows/publish-js.yml').read_text())
        for job_name in ('test-js-macos-windows', 'test-js-linux'):
            job = workflow['jobs'][job_name]
            self.assertNotIn('pnpm add', '\n'.join(step.get('run', '') for step in job['steps']))
            step = next(s for s in job['steps'] if s.get('name') == 'Install example dependencies and link local build')
            self.assertEqual(step['working-directory'], 'examples')
            for platform in ('Linux', 'Windows'):
                with self.subTest(job=job_name, platform=platform), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    (root / 'examples').mkdir()
                    (root / 'crates/bashkit-js').mkdir(parents=True)
                    (root / 'crates/bashkit-js/index.js').write_text('local release artifact')
                    (root / 'bin').mkdir()
                    pnpm = root / 'bin/pnpm'
                    pnpm.write_text('#!/bin/sh\n[ "$*" = "install --frozen-lockfile --ignore-scripts" ] || exit 42\nmkdir -p node_modules/@everruns/bashkit\nprintf stale > node_modules/@everruns/bashkit/index.js\n')
                    pnpm.chmod(0o755)
                    script = step['run'].replace('${{ github.workspace }}', str(root))
                    env = {**os.environ, 'RUNNER_OS': platform, 'PATH': str(root / 'bin') + os.pathsep + os.environ['PATH']}
                    result = subprocess.run(['/bin/bash', '-e', '-o', 'pipefail', '-c', script], cwd=root / 'examples', env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual((root / 'examples/node_modules/@everruns/bashkit/index.js').read_text(), 'local release artifact')


class CheckoutCredentialTests(unittest.TestCase):
    """TM-INF-026: a checkout token left in `.git/config` is a live credential.

    `actions/checkout` writes the job's `GITHUB_TOKEN` into
    `http.<host>.extraheader` unless told not to. Anything the job then runs
    (a dependency `build.rs`, an npm lifecycle script, a test) can read it.
    The rule is derived, not allowlisted: a job may keep the credential only
    when it actually authenticates a `git`/`gh` call, and never when the
    workflow can be triggered by a pull request.
    """

    GIT_CALL = re.compile(r'(?:^|[\s;&|(`])(?:git|gh)\s+[a-z-]', re.M)

    @staticmethod
    def workflows():
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            yield path, yaml.safe_load(path.read_text())

    @staticmethod
    def triggers(workflow):
        # PyYAML resolves the bare `on:` key to the boolean True.
        return workflow.get('on', workflow.get(True)) or {}

    @staticmethod
    def checkouts(job):
        return [step for step in job.get('steps', []) or []
                if str(step.get('uses', '')).startswith('actions/checkout@')]

    @classmethod
    def persisting(cls, job):
        return [step for step in cls.checkouts(job)
                if step.get('with', {}).get('persist-credentials') is not False]

    def test_checkout_keeps_credentials_only_where_git_authenticates(self):
        for path, workflow in self.workflows():
            for name, job in (workflow.get('jobs') or {}).items():
                if not self.persisting(job):
                    continue
                script = '\n'.join(step.get('run', '') for step in job.get('steps', []) or [])
                with self.subTest(workflow=path.name, job=name):
                    self.assertRegex(
                        script, self.GIT_CALL,
                        f'{path.name}:{name} persists the checkout token but runs no git/gh '
                        'command; add `persist-credentials: false`')

    def test_pull_request_jobs_never_persist_the_checkout_token(self):
        for path, workflow in self.workflows():
            if 'pull_request' not in self.triggers(workflow):
                continue
            for name, job in (workflow.get('jobs') or {}).items():
                with self.subTest(workflow=path.name, job=name):
                    self.assertEqual(
                        [], self.persisting(job),
                        f'{path.name}:{name} runs pull-request-authored code with the '
                        'checkout token in .git/config')

    def test_every_workflow_defaults_to_read_only_permissions(self):
        for path, workflow in self.workflows():
            with self.subTest(workflow=path.name):
                permissions = workflow.get('permissions')
                self.assertIsNotNone(
                    permissions, f'{path.name} inherits repository default permissions')
                self.assertNotIn('write', permissions.values())


class SecretHandlingTests(unittest.TestCase):
    """Runtime-fetched secrets are not registered with the log masker.

    A value pulled from Doppler during a job is invisible to GitHub's
    scrubber until `::add-mask::` announces it, and `$GITHUB_ENV` republishes
    it in the environment block of every later step. So: mask first, hand it
    on through `$GITHUB_OUTPUT`, and never through `$GITHUB_ENV`.
    """

    FETCH = re.compile(r'^\s*(\w+)=\$\(doppler secrets get\b', re.M)

    @staticmethod
    def steps():
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            workflow = yaml.safe_load(path.read_text())
            for name, job in (workflow.get('jobs') or {}).items():
                for step in job.get('steps', []) or []:
                    if step.get('run'):
                        yield path.name, name, step

    def test_github_env_only_carries_secret_presence_booleans(self):
        for workflow, job, step in self.steps():
            for line in step['run'].split('\n'):
                if 'GITHUB_ENV' not in line or 'secrets.' not in line:
                    continue
                with self.subTest(workflow=workflow, job=job, line=line.strip()):
                    self.assertRegex(
                        line, r"secrets\.\w+\s*(?:!=|==)\s*''",
                        'only a presence comparison may reach $GITHUB_ENV, never a secret value')

    def test_fetched_secrets_never_reach_github_env(self):
        for workflow, job, step in self.steps():
            if 'doppler secrets get' not in step['run']:
                continue
            with self.subTest(workflow=workflow, job=job, step=step.get('name')):
                self.assertNotIn(
                    'GITHUB_ENV', step['run'],
                    'a Doppler-fetched value in $GITHUB_ENV is unmasked in every later step')

    def test_fetched_secrets_are_masked_before_they_travel(self):
        for workflow, job, step in self.steps():
            lines = step['run'].split('\n')
            for match in self.FETCH.finditer(step['run']):
                variable = match.group(1)
                fetched = step['run'][:match.start()].count('\n')
                masked = next((i for i, line in enumerate(lines)
                               if i > fetched and '::add-mask::' in line and variable in line), None)
                with self.subTest(workflow=workflow, job=job, variable=variable):
                    self.assertIsNotNone(masked, f'${variable} is never passed to ::add-mask::')
                    travels = next((i for i, line in enumerate(lines)
                                    if i > fetched and variable in line
                                    and ('GITHUB_OUTPUT' in line or re.search(rf'\bexport\s+{variable}\b', line))),
                                   None)
                    if travels is not None:
                        self.assertLess(masked, travels,
                                        f'${variable} escapes the fetch step before it is masked')


class ThirdPartyApiStepTests(unittest.TestCase):
    """A third-party LLM API must not be able to turn a branch red.

    An expired Doppler token, a quota lapse, or an OpenAI/Anthropic outage is
    not a bashkit regression, and no commit can fix one. The rule in
    knowledge/operations/testing.md#third-party-api-steps-in-ci is that every
    step touching those APIs sets `continue-on-error: true` -- they stay in CI
    as smoke signals, read on their logs rather than on the job conclusion.

    The rule was prose only, and the JS matrix was copied from `ci.yml`
    without the flag: when the Doppler token stopped resolving, all fourteen
    `node`/`bun`/`deno` jobs failed on main (run 46473537311) at a step that
    only fetches an example credential. This converts the rule into a loud
    failure, and also requires the consuming step to gate on the fetch
    `outcome`, so a key that could not be resolved skips the examples instead
    of running them against an empty one.
    """

    # The credentials that reach a third-party LLM API. A Doppler fetch of
    # anything else (the Homebrew tap token, say) is release plumbing that
    # must still fail hard.
    LLM_KEYS = ('OPENAI_API_KEY', 'ANTHROPIC_API_KEY', 'OPENROUTER_API_KEY')

    @staticmethod
    def workflow_steps():
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            workflow = yaml.safe_load(path.read_text())
            for job_name, job in (workflow.get('jobs') or {}).items():
                for step in job.get('steps', []) or []:
                    yield path.name, job_name, step

    def consumer_steps(self):
        """Steps that run with an LLM API key in `env`."""
        for workflow, job, step in self.workflow_steps():
            env = step.get('env') or {}
            if any(key in env for key in self.LLM_KEYS):
                yield workflow, job, step, env

    def test_no_workflow_reads_doppler(self):
        """CI secrets are repository or environment secrets, never Doppler.

        `DOPPLER_TOKEN` can read a whole Doppler config, so any workflow a PR
        branch can edit that holds it exposes every key there. LLM examples
        use a capped OpenRouter repository secret; the Homebrew tap token is a
        `homebrew-tap` environment secret limited to `v*` tags.
        """
        for path in sorted((ROOT / '.github').rglob('*.y*ml')):
            text = path.read_text()
            with self.subTest(path=str(path.relative_to(ROOT))):
                self.assertNotIn('DOPPLER_TOKEN', text)
                self.assertNotIn('doppler secrets', text)
                self.assertNotIn('dopplerhq/', text)

    def test_llm_api_steps_are_non_fatal(self):
        found = 0
        for workflow, job, step, _env in self.consumer_steps():
            found += 1
            with self.subTest(workflow=workflow, job=job, step=step.get('name')):
                self.assertIs(
                    step.get('continue-on-error'), True,
                    'a third-party API outage or quota lapse would fail this job')
        self.assertGreater(found, 0, 'no third-party LLM API step found; has the pattern moved?')

    def test_llm_api_steps_gate_on_the_fetch_outcome(self):
        """A skipped or failed fetch yields an empty key; do not use it."""
        for workflow, job, step, env in self.consumer_steps():
            for key in self.LLM_KEYS:
                value = env.get(key, '')
                reference = re.search(r'steps\.([\w-]+)\.outputs\.' + key, value)
                if reference is None:
                    continue
                with self.subTest(workflow=workflow, job=job, step=step.get('name'), key=key):
                    self.assertIn(
                        f"steps.{reference.group(1)}.outcome == 'success'",
                        step.get('if', ''),
                        f'{step.get("name")} runs even when the {key} fetch did not succeed')


class VetFirstPartyPolicyTests(unittest.TestCase):
    """Every crate this repo publishes needs a `policy.*` entry in cargo-vet.

    cargo-vet decides first-party by provenance: a workspace member is
    first-party because it was not fetched from crates.io. Once that same
    name and version is also *on* crates.io, the two descriptions collide
    and `cargo vet` refuses to run at all -- 'Some non-crates.io-fetched
    packages match published crates.io versions' -- until a
    `policy.<name>.audit-as-crates-io` entry says which one to believe.

    The failure is quiet in the one place that matters. CI runs
    `cargo vet --locked`, which never reaches the collision check, so the
    Audit job stays green while the command is broken for every developer
    and, worse, for `cargo vet` itself: refreshing `.cargo/supply-chain/imports.lock`
    (publisher facts for `[[trusted.*]]` crates, imported audits) needs the
    non-locked run. A dependency bump that relies on publisher trust then
    cannot be made to pass. bashkit-scripted-tool reached crates.io in
    0.20.0 with no entry, and nothing failed until #2790 needed tokio's.

    The published set is derived from the `release-check` recipe rather than
    listed here: that recipe is what actually stages the packages.
    """

    def published_crates(self):
        recipe = (ROOT / 'justfile').read_text().split('\nrelease-check:\n', 1)[1]
        recipe = recipe.split('\n# Create and push', 1)[0]
        # Fold shell line continuations so the whole command is one line.
        recipe = re.sub(r'\\\n\s*', ' ', recipe)
        publish = re.search(r'cargo publish --dry-run[^\n]*', recipe)
        self.assertIsNotNone(publish, 'release-check no longer dry-run publishes')
        # The CLI and the contrib crates are packaged only, not staged.
        crates = re.findall(r'-p\s+([A-Za-z0-9_-]+)', recipe)
        contrib = re.search(r'for crate in ([^;]+);', recipe)
        self.assertIsNotNone(contrib, 'release-check no longer packages contrib crates')
        crates += [f'bashkit-{name}' for name in contrib.group(1).split()]
        for name in ('bashkit', 'bashkit-cli', 'bashkit-markkit'):
            self.assertIn(name, crates)
        return crates

    def test_every_published_crate_has_a_first_party_vet_policy(self):
        config = (ROOT / '.cargo/supply-chain/config.toml').read_text()
        for crate in self.published_crates():
            with self.subTest(crate=crate):
                entry = re.search(
                    rf'^\[policy\.{re.escape(crate)}\]$(.*?)(?=^\[|\Z)',
                    config, re.M | re.S)
                self.assertIsNotNone(
                    entry,
                    f'{crate} is published to crates.io but has no [policy.{crate}] '
                    'entry, so `cargo vet` cannot run once that version is live')
                self.assertIn(
                    'audit-as-crates-io = false', entry.group(1),
                    f'[policy.{crate}] must mark the workspace copy first-party')


class WorkflowPinningAndLockfileTests(unittest.TestCase):
    """Third-party Actions must be SHA-pinned and CI pnpm installs must stay frozen.

    A mutable tag (`@v4`, `@main`) lets an upstream compromise execute arbitrary
    code inside CI runners on the next push; an unfrozen `pnpm install` or
    `pnpm add` resolves unreviewed packages outside the committed lockfile.
    """

    SHA_REF = re.compile(r'@[0-9a-f]{40}$')
    _PNPM_PREFIX = r'\bpnpm\b(?:\s+(?:--[A-Za-z0-9-]+(?:=\S+|\s+\S+)?|-[A-Za-z]\s+\S+))*'
    PNPM_INSTALL = re.compile(rf'{_PNPM_PREFIX}\s+(?:install|i)\b')
    PNPM_UNPINNED = re.compile(rf'{_PNPM_PREFIX}\s+(?:add|dlx)\b')

    @staticmethod
    def workflows():
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            yield path.name, yaml.safe_load(path.read_text())

    @classmethod
    def third_party_action_refs(cls, workflow):
        """Yield (job_name, label, uses_ref) for both job-level reusable workflows and steps."""
        for job_name, job in (workflow.get('jobs') or {}).items():
            if job.get('uses'):
                ref = str(job['uses'])
                if not ref.startswith('./'):
                    yield job_name, 'job', ref
            for step in job.get('steps') or []:
                if step.get('uses'):
                    ref = str(step['uses'])
                    if not ref.startswith('./'):
                        yield job_name, step.get('name') or 'step', ref

    @classmethod
    def logical_commands(cls, run_script):
        """Fold backslash continuations, drop comment lines, and split shell lists."""
        folded = re.sub(r'[ \t]*\\\n[ \t]*', ' ', run_script)
        for line in folded.splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith('#'):
                continue
            for segment in re.split(r'\s*(?:&&|\|\||;)\s*', stripped):
                seg = segment.strip()
                if seg and not seg.startswith('#'):
                    yield seg

    def test_every_third_party_action_is_pinned_to_a_commit_sha(self):
        checked = 0
        for workflow_name, workflow in self.workflows():
            for job_name, label, ref in self.third_party_action_refs(workflow):
                checked += 1
                with self.subTest(workflow=workflow_name, job=job_name, step=label, uses=ref):
                    self.assertRegex(
                        ref,
                        self.SHA_REF,
                        f'{workflow_name}:{job_name} uses unpinned action {ref!r}; '
                        'pin to a 40-character commit SHA',
                    )
        self.assertGreater(checked, 20, 'too few third-party action uses discovered')

    def test_job_level_reusable_workflow_uses_are_scanned(self):
        sample = {'jobs': {'call': {'uses': 'owner/repo/.github/workflows/ci.yml@v1'}}}
        refs = list(self.third_party_action_refs(sample))
        self.assertEqual(refs, [('call', 'job', 'owner/repo/.github/workflows/ci.yml@v1')])
        self.assertNotRegex(refs[0][2], self.SHA_REF)

    def test_ci_pnpm_installs_always_use_frozen_lockfile(self):
        installs = 0
        for workflow_name, workflow in self.workflows():
            for job_name, job in (workflow.get('jobs') or {}).items():
                for step in job.get('steps') or []:
                    run = step.get('run')
                    if not run:
                        continue
                    for cmd in self.logical_commands(run):
                        with self.subTest(workflow=workflow_name, job=job_name, cmd=cmd):
                            self.assertNotRegex(
                                cmd,
                                self.PNPM_UNPINNED,
                                f'{workflow_name}:{job_name} runs unpinned pnpm add/dlx',
                            )
                            if self.PNPM_INSTALL.search(cmd):
                                installs += 1
                                self.assertIn(
                                    '--frozen-lockfile',
                                    cmd,
                                    f'{workflow_name}:{job_name} runs `pnpm install` '
                                    'without `--frozen-lockfile`',
                                )
        self.assertGreater(installs, 5, 'expected multiple CI pnpm install commands')

    def test_pnpm_command_matcher_handles_aliases_flags_and_continuations(self):
        for bad in (
            'pnpm i',
            'pnpm --dir site install',
            'pnpm --filter web i',
            'pnpm -C examples install',
        ):
            self.assertRegex(bad, self.PNPM_INSTALL)
            self.assertNotIn('--frozen-lockfile', bad)
        continued = list(self.logical_commands('pnpm --dir site install \\\n  --frozen-lockfile'))
        self.assertEqual(continued, ['pnpm --dir site install --frozen-lockfile'])
        self.assertRegex(continued[0], self.PNPM_INSTALL)
        self.assertIn('--frozen-lockfile', continued[0])
        self.assertRegex('pnpm --dir site add lodash', self.PNPM_UNPINNED)
