"""Tests for scripts/compat-matrix/search.py: drawing, script building,
reducing and reporting. No bashkit binary needed: a stand-in answers for it.
"""

import importlib.util
import pathlib
import random
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
import unittest.mock

REPO = pathlib.Path(__file__).resolve().parents[2]
HERE = REPO / "scripts" / "compat-matrix"
sys.path.insert(0, str(HERE))
SPEC = importlib.util.spec_from_file_location("compat_search", HERE / "search.py")
search = importlib.util.module_from_spec(SPEC)
sys.modules["compat_search"] = search  # dataclasses look their module up
SPEC.loader.exec_module(search)

Case = search.Case


def space():
    return search.Space(tomllib.loads((HERE / "search.toml").read_text()))


class HostBashTests(unittest.TestCase):
    def run_case(self, script):
        """Result of host bash, and whether a job of the script outlives it."""
        with tempfile.TemporaryDirectory() as outside:
            beat = pathlib.Path(outside) / "beat"
            loop = f"for ((i = 0; i < 600; i++)); do : > left.$i; echo >> {beat}; sleep 0.01; done"
            out = search.matrix.run_bash(script.replace("LOOP", loop), "C.UTF-8")
            time.sleep(0.2)
            size = beat.stat().st_size
            time.sleep(0.2)
            return out, beat.stat().st_size > size

    def test_jobs_that_outlive_the_case_are_ended(self):
        out, alive = self.run_case("{ LOOP; } >/dev/null 2>&1 & sleep 0.1; echo done; exit 3")
        self.assertEqual((out.returncode, out.stdout, alive), (3, b"done\n", False))

    def test_jobs_of_a_case_that_hangs_are_ended(self):
        with unittest.mock.patch.object(search.matrix, "TIMEOUT", 0.5):
            out, alive = self.run_case("{ LOOP; } >/dev/null 2>&1 & sleep 20")
        self.assertEqual((out.returncode, alive), (-1, False))


class ScriptTests(unittest.TestCase):
    def test_contexts_nest_outside_in(self):
        case = Case("behaviours", "echo", ("subshell", "first_stage"))
        self.assertEqual(space().script(case), "(\n{\necho hello\n} | cat\n)")

    def test_depth_keeps_names_apart(self):
        script = space().script(Case("behaviours", "echo", ("function", "function")))
        self.assertIn("f1() {", script)
        self.assertIn("f2() {", script)

    def test_quoted_body_survives_nesting(self):
        script = space().script(Case("behaviours", "inner_trap", ("eval", "bash_c", "eval")))
        out = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertEqual((out.stdout, out.stderr), ("in\ninner\nout\n", ""))

    def test_volume_is_counted_not_printed(self):
        self.assertTrue(space().script(Case("volume", "volume", ("group",), 1)).endswith("} | wc -c"))

    def test_every_behaviour_is_valid_bash_in_every_context(self):
        s = space()
        for name in s.behaviours:
            for context in s.contexts:
                case = Case("behaviours", name, (context,), 1)
                check = subprocess.run(["bash", "-n", "-c", s.script(case)], capture_output=True)
                self.assertEqual(check.stderr, b"", f"{name} in {context}")

    def test_a_seed_draws_the_same_case(self):
        s = space()
        draw = lambda seed: [s.draw(random.Random(f"{seed}:{i}")) for i in range(200)]
        self.assertEqual(draw("a"), draw("a"))
        self.assertNotEqual(draw("a"), draw("b"))

    def test_draws_respect_sizes_and_avoid(self):
        s = space()
        for i in range(5000):
            case = s.draw(random.Random(f"x:{i}"))
            self.assertIn(case.size, s.sizes_of(case))
            avoid = {
                "behaviours": lambda: s.behaviours[case.behaviour].get("avoid", []),
                "volume": lambda: s.volume["avoid"],
                "growth": lambda: [],
            }[case.family]()
            self.assertFalse(set(avoid) & set(case.contexts), case)

    def test_avoided_contexts_exist(self):
        s = space()
        for value in [*s.behaviours.values(), s.volume]:
            self.assertLessEqual(set(value.get("avoid", [])), set(s.contexts))
        for entry in tomllib.loads((HERE / "known.toml").read_text())["known"]:
            names = set(re.findall(r"[a-z_]{4,}", entry["contexts"]))
            for name in names:
                self.assertTrue(any(name in c for c in s.contexts), name)
            self.assertTrue(entry["note"])


class FakeBashkit(unittest.TestCase):
    """A `bashkit` that is bash, except where a test breaks it."""

    def runner(self, break_when: str):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = pathlib.Path(folder.name) / "bashkit"
        path.write_text(
            f"#!/usr/bin/env bash\ncd {folder.name}\nscript=${{!#}}\n" + break_when + '\nexec bash -c "$script"\n'
        )
        path.chmod(0o755)
        return search.Runner(str(path), space())

    def test_agreement_is_no_finding(self):
        runner = self.runner("")
        self.assertIsNone(runner.judge(Case("behaviours", "exit", ("subshell", "pipefail"))))

    def test_shrinks_to_the_context_that_matters(self):
        runner = self.runner('[[ $script == *coproc* ]] && { echo wrong; exit; }')
        case = Case("behaviours", "array_literal", ("group", "coproc", "if", "eval"), 5000, "C")
        kind, *_ = runner.judge(case)
        self.assertEqual(kind, "output")
        self.assertEqual(runner.shrink(case, kind), Case("behaviours", "array_literal", ("coproc",), 1))

    def test_limit_only_counts_when_the_context_causes_it(self):
        runner = self.runner('[[ $script == *"("*"seq 1 3"* ]] && { echo "resource limit" >&2; exit 1; }')
        self.assertIsNone(runner.judge(Case("behaviours", "array_literal", ("group",), 3)))
        runner = self.runner('[[ $script == *eval* ]] && { echo "resource limit" >&2; exit 1; }')
        self.assertEqual(runner.judge(Case("behaviours", "array_literal", ("eval",), 3))[0], "limit")


class NoOracleTests(unittest.TestCase):
    def test_bash_losing_its_coproc_is_no_finding(self):
        runner = search.Runner("/bin/false", space())
        lost = subprocess.CompletedProcess([], 0, b"", b'x: "${COPROC[0]}": Bad file descriptor\n')
        with unittest.mock.patch.object(search.matrix, "run_bash", return_value=lost):
            self.assertIsNone(runner.judge(Case("behaviours", "echo", ("coproc",))))


class ReportTests(unittest.TestCase):
    def finding(self, behaviour, contexts, kind="output", drawn="s:1"):
        case = Case("behaviours", behaviour, contexts)
        return search.Finding(kind, case, space().script(case), "a", "b", drawn)

    def test_one_entry_per_cause_with_its_smallest_script(self):
        groups = search.group([
            self.finding("echo", ("group", "eval"), drawn="s:1"),
            self.finding("echo", ("eval",), drawn="s:2"),
            self.finding("echo", ("eval",), drawn="s:3"),
            self.finding("fail", ()),
        ])
        self.assertEqual([len(g) for g in groups], [2, 1])
        text = search.report(groups, 10, "s")
        self.assertIn("2 findings", text)
        self.assertIn("--replay s:2", text)
        self.assertIn("also in 1 other contexts: group > eval", text)

    def test_known_matches_the_nesting_in_order(self):
        known = [{"behaviour": "echo", "contexts": "eval.*group"}]
        is_known = lambda c, b="echo", k="output": search.is_known(Case("behaviours", b, c), k, known)
        self.assertTrue(is_known(("eval", "if", "group")))
        self.assertFalse(is_known(("group", "eval")))
        self.assertFalse(is_known(("eval", "group"), b="fail"))
        known[0]["kind"] = "limit"
        self.assertFalse(is_known(("eval", "group")))
        self.assertTrue(is_known(("eval", "group"), k="limit"))


class IssueTests(unittest.TestCase):
    """issue.sh with a `gh` that records its calls."""

    def run_script(self, report: str, issues: str):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            (root / "report.md").write_text(report)
            (root / "issues.json").write_text(issues)
            gh = root / "gh"
            gh.write_text(
                f'#!/usr/bin/env bash\necho "$*" >> {root}/calls\n'
                f'[[ $* == *" GET "* ]] && cat {root}/issues.json\nexit 0\n'
            )
            gh.chmod(0o755)
            subprocess.run(
                [HERE / "issue.sh", root / "report.md", "o/r", "https://example.test/run"],
                check=True, capture_output=True, env={"PATH": f"{root}:/usr/bin:/bin"},
            )
            calls = root / "calls"
            return calls.read_text() if calls.exists() else ""

    def test_nothing_found_writes_nothing(self):
        self.assertEqual(self.run_script("5 random scripts, 0 findings.\n", "[]"), "")

    def test_first_finding_opens_an_issue(self):
        self.assertIn("-X POST repos/o/r/issues ", self.run_script("### echo: x\n", "[]"))

    def test_later_findings_edit_it(self):
        issues = '[{"number": 7, "title": "Nightly differential search: findings"}, {"number": 8, "title": "x"}]'
        calls = self.run_script("### echo: x\n", issues)
        self.assertIn("-X PATCH repos/o/r/issues/7 ", calls)
        self.assertNotIn("POST", calls)


if __name__ == "__main__":
    unittest.main()
