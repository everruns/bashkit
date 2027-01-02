"""Keep parser-limit errors visible across runtime reparses."""

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PARSER = ROOT / "crates/bashkit/src/parser/mod.rs"
INTERPRETER = ROOT / "crates/bashkit/src/interpreter"


class FatalParserPathTests(unittest.TestCase):
    def test_parser_caps_use_typed_resource_limits(self):
        source = PARSER.read_text(encoding="utf-8")
        for message in ("parser fuel exhausted", "AST nesting too deep"):
            pattern = rf'Error::parse\(\s*format!\(\s*"{message}'
            self.assertNotRegex(source, pattern)

    def test_runtime_reparses_do_not_default_or_skip_errors(self):
        for path in INTERPRETER.rglob("*.rs"):
            source = path.read_text(encoding="utf-8")
            with self.subTest(path=path.relative_to(ROOT)):
                self.assertNotRegex(
                    source,
                    r"parse_shell_text\([^;]{0,300}?\.unwrap_or_default\(",
                )
                self.assertNotRegex(
                    source,
                    r"let\s+Ok\([^)]*\)\s*=\s*self\.parse_shell_text\(",
                )
                self.assertNotIn("parse_word_string_with_limits(", source)


if __name__ == "__main__":
    unittest.main()
