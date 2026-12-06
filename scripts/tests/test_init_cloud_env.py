"""Tests for scripts/init-cloud-env.sh and contributor tooling invariants."""

from __future__ import annotations

import os
import pathlib
import re
import stat
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "init-cloud-env.sh"
JUSTFILE = ROOT / "justfile"


class InitCloudEnvTests(unittest.TestCase):
    def test_bash_syntax_is_valid(self) -> None:
        result = subprocess.run(
            ["bash", "-n", str(SCRIPT)], capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_help_flag_documents_optional_doppler(self) -> None:
        result = subprocess.run(
            ["bash", str(SCRIPT), "--help"], capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--with-doppler", result.stdout)
        self.assertIn("macOS", result.stdout)

    def test_all_downloads_verify_sha256_and_require_tls(self) -> None:
        source = SCRIPT.read_text(encoding="utf-8")
        for fn in ("install_just", "install_gh", "install_doppler"):
            match = re.search(rf"{fn}\(\) \{{(.*?)^\}}", source, re.M | re.S)
            self.assertIsNotNone(match, f"missing function {fn}")
            body = match.group(1)
            self.assertIn("verify_sha256", body, f"{fn} must verify SHA-256")
            self.assertIn("--proto '=https' --tlsv1.2", body, f"{fn} must enforce HTTPS TLS 1.2+")

    def test_default_run_skips_doppler_when_tools_present(self) -> None:
        """With just and gh already on PATH and no DOPPLER_TOKEN, Doppler is skipped."""
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = pathlib.Path(tmp) / "bin"
            bin_dir.mkdir()
            for name, body in (
                ("just", "#!/usr/bin/env bash\necho 'just 1.50.0'\n"),
                ("gh", "#!/usr/bin/env bash\nif [[ \"$1\" == \"--version\" ]]; then echo 'gh version 2.63.2'; fi\nexit 0\n"),
                ("git", "#!/usr/bin/env bash\nexit 1\n"),
            ):
                p = bin_dir / name
                p.write_text(body, encoding="utf-8")
                p.chmod(p.stat().st_mode | stat.S_IEXEC)

            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "HOME": tmp,
            }
            result = subprocess.run(
                ["bash", str(SCRIPT)],
                capture_output=True,
                text=True,
                env=env,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertNotIn("Installing Doppler", result.stdout)
            self.assertNotIn("DOPPLER_TOKEN", result.stdout)

    def test_non_linux_missing_tool_prints_manual_hint_without_downloading(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = pathlib.Path(tmp) / "bin"
            bin_dir.mkdir()
            uname = bin_dir / "uname"
            uname.write_text("#!/usr/bin/env bash\necho Darwin\n", encoding="utf-8")
            uname.chmod(uname.stat().st_mode | stat.S_IEXEC)
            # Provide stub gh so only just is missing, proving no curl runs.
            gh = bin_dir / "gh"
            gh.write_text("#!/usr/bin/env bash\necho 'gh version 2.63.2'\n", encoding="utf-8")
            gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
            curl = bin_dir / "curl"
            curl.write_text("#!/usr/bin/env bash\necho 'UNEXPECTED CURL' >&2; exit 99\n", encoding="utf-8")
            curl.chmod(curl.stat().st_mode | stat.S_IEXEC)

            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "HOME": tmp,
            }
            # Ensure real `just` isn't picked up from /usr/bin if installed there.
            if pathlib.Path("/usr/bin/just").exists() or pathlib.Path("/bin/just").exists():
                self.skipTest("system just present in /usr/bin or /bin")

            result = subprocess.run(
                ["bash", str(SCRIPT)],
                capture_output=True,
                text=True,
                env=env,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("only supports Linux", result.stdout)
            self.assertIn("brew install just", result.stdout)
            self.assertNotIn("UNEXPECTED CURL", result.stderr)

    def test_dotted_repo_name_is_preserved_in_gh_repo_set_default(self) -> None:
        """Repo names containing dots (e.g. owner/my.tool.git) must not be truncated."""
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = pathlib.Path(tmp) / "bin"
            bin_dir.mkdir()
            gh_log = pathlib.Path(tmp) / "gh.log"
            for name, body in (
                ("just", "#!/usr/bin/env bash\necho 'just 1.50.0'\n"),
                (
                    "gh",
                    f"#!/usr/bin/env bash\n"
                    f"if [[ \"$1\" == \"--version\" ]]; then echo 'gh version 2.63.2'; exit 0; fi\n"
                    f"printf '%s\\n' \"$*\" >> '{gh_log}'\n"
                    f"exit 0\n",
                ),
                (
                    "git",
                    "#!/usr/bin/env bash\n"
                    "if [[ \"$1 $2 $3\" == \"remote get-url origin\" ]]; then\n"
                    "  echo 'https://github.com/owner/my.tool.git'\n"
                    "  exit 0\n"
                    "fi\n"
                    "exit 0\n",
                ),
            ):
                p = bin_dir / name
                p.write_text(body, encoding="utf-8")
                p.chmod(p.stat().st_mode | stat.S_IEXEC)

            env = {
                "PATH": f"{bin_dir}:/usr/bin:/bin",
                "HOME": tmp,
            }
            result = subprocess.run(
                ["bash", str(SCRIPT)],
                capture_output=True,
                text=True,
                env=env,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("repo set-default owner/my.tool", gh_log.read_text(encoding="utf-8"))

    def test_justfile_vet_does_not_silently_compile_cargo_vet(self) -> None:
        text = JUSTFILE.read_text(encoding="utf-8")
        ensure_block = text.split("_ensure-vet:\n", 1)[1].split("\n\n", 1)[0]
        self.assertNotIn("cargo install", ensure_block)
        self.assertIn("just install-vet", ensure_block)
        self.assertIn("\ninstall-vet:\n", text)


if __name__ == "__main__":
    unittest.main()
