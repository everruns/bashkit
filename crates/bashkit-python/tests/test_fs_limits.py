"""Filesystem quotas from Python (#3163) and write cost that stays flat."""

import time

import pytest

from bashkit import Bash, BashTool, ExecutionProfile, FileSystem


def test_bash_fs_limits_raise_the_file_count_past_the_default() -> None:
    bash = Bash(
        max_commands=100_000,
        max_loop_iterations=100_000,
        fs_limits={"max_file_count": 12_000},
    )
    result = bash.execute_sync("i=0; while [ $i -lt 10500 ]; do : > /tmp/f$i; i=$((i+1)); done; ls /tmp | wc -l")
    assert result.exit_code == 0, result.stderr
    assert int(result.stdout) >= 10_500


def test_bash_fs_limits_lower_a_quota() -> None:
    bash = Bash(fs_limits={"max_file_size": 10})
    ok = bash.execute_sync("printf 0123456789 > /tmp/a && echo ok")
    assert ok.stdout == "ok\n"
    big = bash.execute_sync("printf 0123456789x > /tmp/b && echo ok")
    assert big.exit_code != 0
    assert "ok" not in big.stdout


def test_fs_limits_survive_reset() -> None:
    bash = Bash(fs_limits={"max_file_size": 4})
    bash.reset()
    result = bash.execute_sync("printf 12345 > /tmp/a && echo ok")
    assert result.exit_code != 0


def test_fs_limits_keys_left_out_keep_the_profile() -> None:
    # Hardened allows 2,500 files; raising the size quota keeps that count.
    bash = Bash(
        profile=ExecutionProfile.Hardened,
        max_commands=100_000,
        fs_limits={"max_file_size": 1 << 20},
    )
    result = bash.execute_sync("i=0; while [ $i -lt 2600 ]; do : > /tmp/f$i || break; i=$((i+1)); done; echo $i")
    assert int(result.stdout) < 2_600


def test_bash_tool_takes_fs_limits() -> None:
    tool = BashTool(fs_limits={"max_file_size": 3})
    result = tool.execute_sync("printf abcd > /tmp/a && echo ok")
    assert result.exit_code != 0


def test_filesystem_takes_fs_limits() -> None:
    # The default layout already holds a few entries (/dev/null, ...).
    fs = FileSystem(fs_limits={"max_file_count": 20})
    with pytest.raises(Exception, match="file limit"):
        for n in range(20):
            fs.write_file(f"/f{n}", b"x")


@pytest.mark.parametrize("bad", [{"max_files": 1}, {"max_file_count": -1}, {"max_file_count": "x"}])
def test_fs_limits_refuse_unknown_keys_and_bad_values(bad) -> None:
    with pytest.raises(ValueError):
        Bash(fs_limits=bad)
    with pytest.raises(ValueError):
        FileSystem(fs_limits=bad)


def test_write_cost_does_not_grow_with_the_number_of_files() -> None:
    fs = FileSystem()

    def batch(first: int) -> float:
        start = time.perf_counter()
        for n in range(first, first + 1000):
            fs.write_file(f"/f{n:05d}", b"x" * 200)
        return time.perf_counter() - start

    early = batch(0)
    for first in range(1000, 8000, 1000):
        batch(first)
    late = batch(8000)
    # Was ~16x slower at 9,000 files than at 1,000 (each write walked every
    # entry); allow generous noise.
    assert late < early * 4 + 0.05, (early, late)


# Issue #3305: the limit for one file holds for reads from host directories too.
# It was 10 MB there, whatever fs_limits said. `sort` needs the whole file; `head`
# reads a large one in parts, so its size does not matter.


@pytest.fixture
def host_dir(tmp_path):
    (tmp_path / "large").write_bytes(b"x" * 10_000_001)
    (tmp_path / "small").write_bytes(b"x" * 11)
    return str(tmp_path)


def _reads(bash, path: str) -> bool:
    for script in (f"head -c 3 {path}", f"head -c 3 < {path}"):
        assert bash.execute_sync(script).stdout == "xxx"
    result = bash.execute_sync(f"sort {path} | head -c 3")
    assert result.stdout in ("xxx", "")
    return result.stdout == "xxx"


@pytest.mark.parametrize("factory", [Bash, BashTool])
@pytest.mark.parametrize(
    ("limits", "large", "small"),
    [(None, False, True), ({"max_file_size": 20_000_000}, True, True), ({"max_file_size": 10}, False, False)],
)
def test_max_file_size_holds_for_mounted_host_directories(factory, host_dir, limits, large, small) -> None:
    given = factory(
        fs_limits=limits,
        mounts=[{"host_path": host_dir, "vfs_path": "/data"}],
        allowed_mount_paths=[host_dir],
    )
    assert (_reads(given, "/data/large"), _reads(given, "/data/small")) == (large, small)
    given.reset()
    assert (_reads(given, "/data/large"), _reads(given, "/data/small")) == (large, small)


def test_standalone_real_filesystem_takes_max_file_size(host_dir) -> None:
    for limit, large in [(None, False), (20_000_000, True)]:
        bash = Bash()
        bash.mount("/data", FileSystem.real(host_dir, max_file_size=limit))
        assert _reads(bash, "/data/large") is large
    with pytest.raises(Exception, match="exceeds read limit"):
        FileSystem.real(host_dir, max_file_size=10).read_file("/small")
