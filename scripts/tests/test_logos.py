"""The logos live in the repository root, and the site serves the same files.

Places outside this repository link to the root files, so a search for uses
here finds none. See knowledge/operations/documentation.md#logos.
"""

import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class LogoTests(unittest.TestCase):
    def test_logos_are_in_the_root_and_on_the_site(self) -> None:
        for name in ("logo.svg", "logo-dark.svg", "logo-mono.svg"):
            with self.subTest(name):
                self.assertEqual(
                    (ROOT / name).read_bytes(), (ROOT / "site/public" / name).read_bytes()
                )


if __name__ == "__main__":
    unittest.main()
