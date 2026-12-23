"""The Blood package carries copies of C declarations; they must not drift."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
PACKAGE = ROOT / "bindings/blood/bashkit"


class BloodPackageTests(unittest.TestCase):
    def test_header_is_the_public_header(self):
        # A fetched Blood package holds only its own folder, so it needs a copy.
        self.assertEqual(
            (PACKAGE / "bashkit.h").read_bytes(),
            (ROOT / "crates/bashkit-capi/include/bashkit.h").read_bytes(),
            "run: cp crates/bashkit-capi/include/bashkit.h bindings/blood/bashkit/",
        )

    def test_shim_manifest_and_bindings_name_the_same_symbols(self):
        shim = re.sub(r"/\*.*?\*/", "", (PACKAGE / "shim.c").read_text(), flags=re.S)
        defined = set(re.findall(r"^\w.*\b(bashkit_blood_\w+)\(", shim, re.M))
        quoted = r'"(bashkit_blood_\w+)"'
        self.assertTrue(defined)
        self.assertEqual(defined, set(re.findall(quoted, (PACKAGE / "package.blood").read_text())))
        self.assertEqual(defined, set(re.findall(quoted, (PACKAGE / "ffi.blood").read_text())))


if __name__ == "__main__":
    unittest.main()
