"""What the git verifier and the map of upstream's files refer to exists.

The verifier itself is no part of CI. These checks need neither git nor cargo.
"""

import pathlib
import subprocess
import sys
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CRATE = ROOT / "contrib/git"
VERIFIER = ROOT / "verifiers/git"


def read(path):
    return tomllib.loads(path.read_text())


class GitVerifier(unittest.TestCase):
    def test_points_add_to_100_and_have_a_target(self):
        goal = read(VERIFIER / "goal.toml")
        points = read(VERIFIER / "points.toml")["point"]
        self.assertEqual(sum(p["weight"] for p in points), 100)
        for point in points:
            with self.subTest(point["id"]):
                target = point["target"]
                if target.startswith("goal."):
                    _, table, key = target.split(".")
                    self.assertIn(key, goal[table])
                for path in point["watches"]:
                    self.assertTrue((ROOT / path).exists(), path)

    def test_readme_names_every_point_with_its_weight(self):
        readme = (VERIFIER / "README.md").read_text()
        for point in read(VERIFIER / "points.toml")["point"]:
            gate = ", gate" if point.get("gate") else ""
            self.assertIn(f"| {point['id']} | {point['weight']}{gate} |", readme)

    def test_map_of_upstream(self):
        plan = read(CRATE / "upstream.toml")
        ours = {path for part in plan["part"] for path in part["ours"]}
        for path in ours:
            self.assertTrue((CRATE / path).exists(), path)
        present = {p.relative_to(CRATE).as_posix() for p in (CRATE / "src").rglob("*.rs")}
        self.assertEqual(present - ours, set(), "modules that upstream.toml does not name")

    def test_every_corpus_script_has_its_output(self):
        corpus = CRATE / "tests/corpus"
        scripts = {p.stem for p in corpus.glob("*.sh")} - {"prologue", "epilogue"}
        self.assertEqual(scripts, {p.stem for p in corpus.glob("*.out")})
        self.assertTrue(scripts)

    def test_engine(self):
        run = subprocess.run(
            [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-t", "."],
            cwd=ROOT / "verifiers/lib", capture_output=True, text=True,
        )
        self.assertEqual(run.returncode, 0, run.stderr)


if __name__ == "__main__":
    unittest.main()
