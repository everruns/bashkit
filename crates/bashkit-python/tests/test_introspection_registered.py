"""`type`/`which`/`hash` find commands the host registered (#3162)."""

import pytest

import bashkit


async def _host_command(ctx):
    await ctx.stdout.write(b"ran\n")
    return 0


def _builtin(ctx):
    return bashkit.BuiltinResult(stdout="ran\n")


def _with_add_command():
    bash = bashkit.Bash()
    bash.add_command("hc", _host_command)
    return bash, "hc"


def _with_add_builtin():
    bash = bashkit.Bash()
    bash.add_builtin("ab", _builtin)
    return bash, "ab"


def _with_custom_builtins():
    return bashkit.Bash(custom_builtins={"cb": _builtin}), "cb"


@pytest.mark.parametrize("make", [_with_add_command, _with_add_builtin, _with_custom_builtins])
def test_registered_command_is_found_by_every_introspector(make) -> None:
    bash, name = make()
    script = "\n".join(
        [
            name,
            f"command -V {name}",
            f"type {name}",
            f"type -t {name}",
            f"type {name} >/dev/null 2>&1 && echo available || echo MISSING",
            f"which {name}",
            f"hash {name} && echo hashed",
        ]
    )
    result = bash.execute_sync(script)
    assert result.stdout == (
        f"ran\n{name} is a shell builtin\n{name} is a shell builtin\nbuiltin\navailable\n{name}\nhashed\n"
    ), result.stderr
