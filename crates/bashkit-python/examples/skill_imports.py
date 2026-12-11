#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.9"
# dependencies = [
#     "bashkit",
# ]
# ///
"""Agent skill whose scripts share code through a ``lib/`` package.

Embedded ``python3`` imports only its bundled modules by default.
``python_imports=True`` lets ``import`` load ``.py`` files from the virtual
filesystem, in CPython's search order: the script's directory, then exported
``PYTHONPATH``.

Run:
    uv run crates/bashkit-python/examples/skill_imports.py
"""

from __future__ import annotations

from bashkit import Bash

SKILL = {
    "/skill/lib/__init__.py": "",
    "/skill/lib/schema.py": "FIELDS = ['id', 'name', 'total']\n",
    "/skill/lib/client.py": (
        "from lib.schema import FIELDS\n\n"
        "def rows():\n"
        "    return [dict(zip(FIELDS, (1, 'ada', 30))), dict(zip(FIELDS, (2, 'bob', 12)))]\n"
    ),
    "/skill/scripts/fmt.py": "def money(n):\n    return f'${n:.2f}'\n",
    "/skill/scripts/report.py": (
        "import fmt                      # sibling of this script\n"
        "from lib.client import rows     # shared package via PYTHONPATH\n"
        "for row in rows():\n"
        "    print(row['name'], fmt.money(row['total']))\n"
    ),
}


def main() -> None:
    bash = Bash(python=True, python_imports=True, files=SKILL)

    print("--- Run the skill script ---")
    r = bash.execute_sync("export PYTHONPATH=/skill\npython3 /skill/scripts/report.py")
    print(r.stdout, end=r.stderr)
    assert r.stdout == "ada $30.00\nbob $12.00\n"

    print("\n--- Imports stay off unless the host opts in ---")
    off = Bash(python=True, files=SKILL)
    r = off.execute_sync("python3 /skill/scripts/report.py")
    print(r.stderr.strip().splitlines()[-1])
    assert "No module named 'fmt'" in r.stderr


if __name__ == "__main__":
    main()
