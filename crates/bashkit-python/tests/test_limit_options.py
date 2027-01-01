"""Limits that both native bindings accept (#3249), on every build path."""

import pytest

from bashkit import Bash, BashTool

KEY = b"limit-options-test-key"
LOOPS = "for a in 1 2 3 4; do for b in 1 2 3 4; do :; done; done; echo done"


def _reset(cls, **kwargs):
    shell = cls(**kwargs)
    shell.reset()
    return shell


def _restored(cls, **kwargs):
    return cls.from_snapshot(cls().snapshot(), **kwargs)


def _restored_keyed(cls, **kwargs):
    return cls.from_snapshot_keyed(cls().snapshot_keyed(KEY), KEY, **kwargs)


BUILDS = [lambda cls, **kwargs: cls(**kwargs), _reset, _restored, _restored_keyed]


def _run(shell, script):
    """Exit code and stdout; a limit may surface as an error result or raise."""
    try:
        result = shell.execute_sync(script)
    except Exception as err:  # noqa: BLE001 - either form refuses the script
        return 1, "", str(err)
    return result.exit_code, result.stdout, f"{result.stderr}{result.error or ''}"


@pytest.mark.parametrize("cls", [Bash, BashTool])
@pytest.mark.parametrize("build", BUILDS, ids=["new", "reset", "snapshot", "keyed"])
def test_max_total_loop_iterations_counts_nested_loops_together(build, cls) -> None:
    code, stdout, message = _run(build(cls, max_total_loop_iterations=10), LOOPS)
    assert code != 0
    assert "done" not in stdout
    assert "loop" in message
    # Exactly enough: 4 outer and 16 inner iterations.
    assert _run(build(cls, max_total_loop_iterations=20), LOOPS)[:2] == (0, "done\n")


@pytest.mark.parametrize("cls", [Bash, BashTool])
@pytest.mark.parametrize("build", BUILDS, ids=["new", "reset", "snapshot", "keyed"])
def test_max_input_bytes_refuses_a_longer_script(build, cls) -> None:
    shell = build(cls, max_input_bytes=10)
    assert _run(shell, "echo 12345")[:2] == (0, "12345\n")
    code, stdout, message = _run(shell, "echo 123456")
    assert code != 0
    assert stdout == ""
    assert "input" in message
    # Bytes, not characters: 5 + 2 * 3 is 11.
    assert _run(shell, "echo \u0436\u0436\u0436")[0] != 0


@pytest.mark.parametrize("cls", [Bash, BashTool])
@pytest.mark.parametrize("build", BUILDS, ids=["new", "reset", "snapshot", "keyed"])
def test_max_live_intermediate_bytes_bounds_what_a_command_holds(build, cls) -> None:
    script = "seq 1 20000 | sort | tail -n 1"
    assert _run(build(cls), script)[:2] == (0, "9999\n")
    code, stdout, message = _run(build(cls, max_live_intermediate_bytes=50_000), script)
    assert (code != 0, stdout) == (True, ""), message
    assert "live intermediate bytes" in message


@pytest.mark.parametrize("name", ["max_total_loop_iterations", "max_input_bytes", "max_live_intermediate_bytes"])
@pytest.mark.parametrize("bad", [-1, 1.5, "x"])
def test_limits_refuse_bad_values(name, bad) -> None:
    for cls in (Bash, BashTool):
        with pytest.raises((TypeError, OverflowError, ValueError)):
            cls(**{name: bad})


def test_left_out_limits_keep_the_defaults() -> None:
    assert _run(Bash(), LOOPS)[:2] == (0, "done\n")
