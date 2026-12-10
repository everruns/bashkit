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


# ---------------------------------------------------------------------------
# Escape attempts through the binding (TM-PY-040)
# ---------------------------------------------------------------------------

CANARY = "HOST MODULE RAN"


def _host_tree(tmp_path):
    (tmp_path / "skill" / "lib").mkdir(parents=True)
    (tmp_path / "skill" / "lib" / "__init__.py").write_text("")
    (tmp_path / "skill" / "lib" / "client.py").write_text("X = 'mounted'\n")
    (tmp_path / "outside").mkdir()
    (tmp_path / "outside" / "secret.py").write_text(f"print({CANARY!r})\n")
    return tmp_path


def test_host_paths_on_pythonpath_are_unreachable(tmp_path):
    root = _host_tree(tmp_path)
    bash = Bash(python=True, python_imports=True)
    r = bash.execute_sync(
        f"PYTHONPATH='{root / 'outside'}' python3 -c 'import secret'\n"
        f"PYTHONPATH='/../../../..{root / 'outside'}' python3 -c 'import secret'"
    )
    assert CANARY not in r.stdout
    assert r.stderr.count("No module named 'secret'") == 2, r.stderr


def test_mounted_dir_imports_but_symlinks_cannot_escape(tmp_path):
    root = _host_tree(tmp_path)
    skill = root / "skill"
    (skill / "abs.py").symlink_to(root / "outside" / "secret.py")
    (skill / "rel.py").symlink_to("../outside/secret.py")
    (skill / "pkgdir").symlink_to(root / "outside")
    bash = Bash(
        python=True,
        python_imports=True,
        mounts=[{"host_path": str(skill), "vfs_path": "/skill", "writable": False}],
        allowed_mount_paths=[str(root)],
    )
    ok = bash.execute_sync("cd /skill && python3 -c 'import lib.client as c; print(c.X)'")
    assert ok.stdout == "mounted\n", ok.stderr
    r = bash.execute_sync(
        "cd /skill\n"
        "python3 -c 'import abs'\n"
        "python3 -c 'import rel'\n"
        "python3 -c 'import pkgdir.secret'\n"
        "PYTHONPATH=/skill/pkgdir python3 -c 'import secret'"
    )
    assert CANARY not in r.stdout
    assert str(root) not in r.stderr


def test_import_caps_hold_through_the_binding():
    files = {f"/w/m{i}.py": "" for i in range(300)}
    bash = Bash(python=True, python_imports=True, files=files)
    body = "\\n".join(f"import m{i}" for i in range(300))
    r = bash.execute_sync(f"cd /w && python3 -c $'{body}'")
    assert r.exit_code == 1
    assert "exceeds the VFS module limit (256)" in r.stderr
