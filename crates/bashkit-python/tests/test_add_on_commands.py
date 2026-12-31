"""Commands of add-on packages, with a fixture built as its own library."""

import asyncio
import time

import pytest
from _http_server import allow, http_server
from bashkit_random_fs import create_random_filesystem_capsule, probe

from bashkit import Bash, BashTool


@pytest.mark.parametrize("shell_type", [Bash, BashTool])
def test_reads_pipes_and_files(shell_type):
    shell = shell_type(commands=[probe()])
    result = shell.execute_sync("echo hi | probe upper | cat; cd /tmp && probe save x && cat /tmp/x")
    assert result.stdout == "HI\nsaved\n", result.stderr


def test_nothing_is_on_unless_passed():
    assert Bash().execute_sync("probe upper").exit_code == 127


def test_describes_itself():
    command = probe()
    assert (command.name, command.version) == ("probe", "1.2.3")
    assert "probe" in repr(command)


@pytest.mark.asyncio
async def test_async_and_streaming():
    shell = Bash(commands=[probe()])
    seen = []

    async def sink(chunk):
        seen.append(chunk)

    result = await shell.execute("seq 1 100000 | probe upper | tail -n 1", stdout=sink)
    assert result.exit_code == 0
    assert b"".join(seen) == b"100000\n"
    results = await asyncio.gather(*(Bash(commands=[probe()]).execute("echo a | probe upper") for _ in range(20)))
    assert {r.stdout for r in results} == {"A\n"}


def test_network_is_that_of_the_shell():
    with http_server() as url:
        command = probe()
        assert Bash(commands=[command]).execute_sync(f"probe get {url}").exit_code == 3
        shell = Bash(commands=[command], network=allow(url))
        assert '"GET"' in shell.execute_sync(f"probe get {url}").stdout
        denied = shell.execute_sync("probe get http://not-allowed.example/")
        assert denied.exit_code == 1
        assert "access denied" in denied.stderr


def test_timeout_ends_it():
    start = time.monotonic()
    result = Bash(commands=[probe()], timeout_seconds=0.3).execute_sync("probe sleep")
    assert result.exit_code == 124
    assert time.monotonic() - start < 3


def test_survives_reset_and_snapshot():
    shell = Bash(commands=[probe()])
    shell.reset()
    assert shell.execute_sync("echo a | probe upper").stdout == "A\n"
    restored = Bash.from_snapshot(shell.snapshot(), commands=[probe()])
    assert restored.execute_sync("echo b | probe upper").stdout == "B\n"


def test_add_and_remove():
    shell = Bash()
    shell.add_command("shout", probe())
    assert shell.execute_sync("echo a | shout upper").stdout == "A\n"
    shell.remove_builtin("shout")
    assert shell.execute_sync("shout upper").exit_code == 127


def test_last_one_wins_and_tools_describe_it():
    shell = Bash(commands=[probe()], custom_builtins={"probe": lambda ctx: "callback\n"})
    assert shell.execute_sync("echo a | probe upper").stdout == "A\n"
    assert "Test command of an add-on" in BashTool(commands=[probe()]).help()


@pytest.mark.parametrize(
    ("commands", "message"),
    [
        ([probe], r"call it"),
        ([lambda ctx: ""], r"custom_builtins"),
        ([object()], r"not an add-on"),
        ({"probe": probe()}, r"list"),
        (probe(), r"list"),
    ],
)
def test_refuses_other_objects(commands, message):
    with pytest.raises(TypeError, match=message):
        Bash(commands=commands)


def test_refuses_a_capsule_of_another_kind():
    class Wrong:
        def __bashkit_command__(self):
            return create_random_filesystem_capsule(1)

    class NoCapsule:
        def __bashkit_command__(self):
            return 5

    with pytest.raises(ValueError):
        Bash(commands=[Wrong()])
    with pytest.raises(TypeError, match="PyCapsule"):
        Bash(commands=[NoCapsule()])
