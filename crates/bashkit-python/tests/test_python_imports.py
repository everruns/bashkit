"""`python_imports=` (issue #3108): embedded python3 may import local `.py`
modules from the VFS when the host opts in. Off by default; replayed on
`reset()` and `from_snapshot()`."""

import pytest

from bashkit import Bash, BashTool

FILES = {
    "/skill/lib/__init__.py": "",
    "/skill/lib/client.py": "def fetch(x):\n    return f'fetched:{x}'\n",
    "/skill/scripts/fetch.py": "from lib.client import fetch\nprint(fetch(1))\n",
}

RUN = "cd /skill && PYTHONPATH=/skill python3 scripts/fetch.py"


def test_off_by_default():
    bash = Bash(python=True, files=FILES)
    r = bash.execute_sync(RUN)
    assert r.exit_code == 1
    assert "No module named 'lib'" in r.stderr


def _seed(bash):
    for path, content in FILES.items():
        bash.execute_sync(f"mkdir -p {path.rsplit('/', 1)[0]}")
        bash.write_file(path, content)


def test_bash_opt_in_and_reset():
    bash = Bash(python=True, python_imports=True, files=FILES)
    r = bash.execute_sync(RUN)
    assert r.stdout == "fetched:1\n", r.stderr
    bash.reset()
    _seed(bash)
    r = bash.execute_sync(RUN)
    assert r.stdout == "fetched:1\n", r.stderr


def test_bash_tool_opt_in():
    tool = BashTool(
        python=True,
        python_imports=True,
        files=FILES,
        env={"BASHKIT_ALLOW_INPROCESS_PYTHON": "1"},
    )
    r = tool.execute_sync(RUN)
    assert r.stdout == "fetched:1\n", r.stderr


def test_snapshot_keeps_opt_in():
    bash = Bash(python=True, python_imports=True)
    _seed(bash)
    restored = Bash.from_snapshot(bash.snapshot(), python=True, python_imports=True)
    r = restored.execute_sync(RUN)
    assert r.stdout == "fetched:1\n", r.stderr


@pytest.mark.parametrize("cls", [Bash, BashTool])
def test_requires_python(cls):
    with pytest.raises(ValueError, match="python_imports=True requires python=True"):
        cls(python_imports=True)


def test_bundled_modules_are_not_shadowed():
    bash = Bash(
        python=True,
        python_imports=True,
        files={"/w/json.py": "raise SystemExit('shadowed')\n"},
    )
    r = bash.execute_sync("cd /w && python3 -c 'import json; print(json.dumps([1]))'")
    assert r.stdout == "[1]\n", r.stderr
