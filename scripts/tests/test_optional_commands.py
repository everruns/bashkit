"""Every command that is off by default has setup instructions in public docs.

The inventory in knowledge/status/builtins.json knows only what the core crate
registers behind a feature, and nothing knows the crates in contrib/, so the
site's list is checked against both.
"""

import json
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
ENTRIES = json.loads((ROOT / "site/src/data/optional-commands.json").read_text())
GROUPS = json.loads((ROOT / "site/src/data/builtin-groups.json").read_text())
GUIDE = (ROOT / "docs/optional-commands.md").read_text()


class OptionalCommands(unittest.TestCase):
    def test_features_match_the_inventory(self):
        gated = {}
        for entry in json.loads((ROOT / "knowledge/status/builtins.json").read_text())["builtins"]:
            if entry["feature"]:
                gated.setdefault(entry["feature"], []).append(entry["name"])
        listed = {e["id"]: e["commands"] for e in ENTRIES if e["kind"] == "feature"}
        # `vi` works only in a Terminal, so the inventory leaves it out.
        self.assertEqual(listed.pop("terminal"), ["vi"])
        self.assertEqual(listed, {k: sorted(v) for k, v in gated.items()})

    def test_every_command_is_described_once(self):
        # The builtins page shows its commands by group, with a description.
        described = [name for group in GROUPS for name in group["commands"]]
        inventory = json.loads((ROOT / "knowledge/status/builtins.json").read_text())
        expected = {entry["name"] for entry in inventory["builtins"]}
        expected |= {name for entry in ENTRIES for name in entry["commands"]}
        self.assertEqual(len(described), len(set(described)))
        self.assertEqual(set(described), expected)

    def test_add_ons_match_contrib(self):
        crates = {
            path.parent.name: re.search(r'^name = "([^"]+)"', path.read_text(), re.M)[1]
            for path in (ROOT / "contrib").glob("*/Cargo.toml")
            if path.parent.name != "add-on"  # shared code of the packages
        }
        listed = {e["id"]: e["crate"] for e in ENTRIES if e["kind"] == "add-on"}
        self.assertEqual(listed, crates)

    def test_add_on_packages_exist(self):
        """Each binding's setup line names the package that contrib/ builds."""
        for entry in (e for e in ENTRIES if e["kind"] == "add-on"):
            if not entry["python"] and not entry["node"]:
                continue  # Rust only
            with self.subTest(entry["id"]):
                base = ROOT / "contrib" / entry["id"]
                python = (base / "python/pyproject.toml").read_text()
                self.assertIn(f'name = "{entry["crate"]}"', python)
                self.assertEqual(entry["pythonExtra"], entry["id"])
                node = json.loads((base / "node/package.json").read_text())
                self.assertEqual(node["name"], entry["nodePackage"])

    def test_guide_names_every_command(self):
        for entry in ENTRIES:
            with self.subTest(entry["id"]):
                for command in entry["commands"]:
                    self.assertIn(f"`{command}`", GUIDE)
                setup = entry.get("crate") or entry["id"]
                self.assertIn(f"`{setup}`", GUIDE)

    def test_linked_guides_exist(self):
        meta = (ROOT / "site/src/pages/docs/_meta.ts").read_text()
        slugs = set(re.findall(r'slug: "([^"]+)"', meta))
        for entry in ENTRIES:
            self.assertIn(entry["guide"], slugs)


if __name__ == "__main__":
    unittest.main()
