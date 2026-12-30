"""Read-only corpus mounts (issue #2387).

A FileSystem mounted with read_only=True is a read-only projection: reads
work, mutations and chmod fail, /tmp stays writable, and the protection
survives reset(). The default stays writable.
"""

import pytest

from bashkit import Bash, BashTool, FileSystem


def make_corpus():
    fs = FileSystem()
    fs.write_file("/report.txt", b"revenue 40,200,000\n")
    return fs


def test_bash_read_only_mount_reads():
    bash = Bash()
    bash.mount("/corpus", make_corpus(), read_only=True)
    r = bash.execute_sync("cat /corpus/report.txt")
    assert r.exit_code == 0
    assert "40,200,000" in r.stdout


def test_bash_read_only_mount_blocks_overwrite():
    bash = Bash()
    bash.mount("/corpus", make_corpus(), read_only=True)
    r = bash.execute_sync("echo 'revenue 999' > /corpus/report.txt; echo rc=$?")
    assert "rc=1" in r.stdout
    assert bash.execute_sync("cat /corpus/report.txt").stdout == "revenue 40,200,000\n"


def test_bash_read_only_mount_blocks_mkdir_and_chmod():
    bash = Bash()
    bash.mount("/corpus", make_corpus(), read_only=True)
    assert bash.execute_sync("mkdir /corpus/newdir").exit_code != 0
    with pytest.raises(Exception):
        bash.chmod("/corpus/report.txt", 0o600)


def test_bash_read_only_mount_keeps_tmp_writable():
    bash = Bash()
    bash.mount("/corpus", make_corpus(), read_only=True)
    r = bash.execute_sync("echo work > /tmp/work.txt && cat /tmp/work.txt")
    assert r.exit_code == 0
    assert "work" in r.stdout


def test_bash_read_only_mount_survives_reset():
    bash = Bash()
    bash.mount("/corpus", make_corpus(), read_only=True)
    bash.reset()
    assert bash.execute_sync("cat /corpus/report.txt").stdout == "revenue 40,200,000\n"
    r = bash.execute_sync("echo 'revenue 999' > /corpus/report.txt; echo rc=$?")
    assert "rc=1" in r.stdout


def test_bash_default_mount_stays_writable():
    bash = Bash()
    bash.mount("/corpus", make_corpus())
    r = bash.execute_sync("echo 'revenue 999' > /corpus/report.txt && cat /corpus/report.txt")
    assert r.exit_code == 0
    assert "revenue 999" in r.stdout


def test_bash_read_only_self_mount_is_rejected():
    bash = Bash()
    with pytest.raises(RuntimeError, match="cannot mount filesystem into itself"):
        bash.mount("/", bash.fs(), read_only=True)


def test_tool_read_only_mount():
    tool = BashTool()
    tool.mount("/corpus", make_corpus(), read_only=True)
    assert tool.execute_sync("cat /corpus/report.txt").stdout == "revenue 40,200,000\n"
    r = tool.execute_sync("echo 'revenue 999' > /corpus/report.txt; echo rc=$?")
    assert "rc=1" in r.stdout
    tool.reset()
    r = tool.execute_sync("echo 'revenue 999' > /corpus/report.txt; echo rc=$?")
    assert "rc=1" in r.stdout


def test_tool_read_only_self_mount_is_rejected():
    tool = BashTool()
    with pytest.raises(RuntimeError, match="cannot mount filesystem into itself"):
        tool.mount("/", tool.fs(), read_only=True)


@pytest.mark.parametrize("cls", [Bash, BashTool])
@pytest.mark.parametrize("writable", [False, True])
@pytest.mark.parametrize("files", [{}, {"/note.txt": "n\n"}, {"/project/seed": "s\n"}])
def test_files_leave_the_mode_of_host_mounts_alone(tmp_path, cls, writable, files):
    """`files=` must not change what `mounts=` gives (issue #3314)."""
    (tmp_path / "a").write_text("a\n")
    mount = {"host_path": str(tmp_path), "vfs_path": "/project", "writable": writable}
    bash = cls(mounts=[mount], allowed_mount_paths=[str(tmp_path)], files=files)
    for _ in range(2):
        r = bash.execute_sync("cd /project; echo x > new; echo $?; mkdir d; echo $?; rm a; echo $?; cat /project/seed")
        assert r.stdout.startswith("0\n0\n0\n" if writable else "1\n1\n1\n")
        assert r.stdout.endswith("s\n") == ("/project/seed" in files)
        assert sorted(p.name for p in tmp_path.iterdir()) == (["d", "new"] if writable else ["a"])
        if writable:
            (tmp_path / "d").rmdir()
            (tmp_path / "a").write_text("a\n")
        bash.reset()
