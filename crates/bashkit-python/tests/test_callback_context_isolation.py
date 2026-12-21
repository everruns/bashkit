"""Callbacks that start at the same time each run in their own Context (#3177).

One ``contextvars.Context`` is captured per ``execute()`` call so callbacks see
the caller's ContextVars. A Context can be entered by one caller at a time, so
two callbacks that start together (``a & b``, ``a | b``, ``$(a)`` next to
``b``) must never enter that one object at once. Every entry runs in a copy:
same variables, no shared "entered" flag, and a callback's own ``set()`` stays
in that callback.
"""

import asyncio
import contextvars
import sys
import time

import pytest

from bashkit import Bash, BashTool
from bashkit.scripted import ScriptedTool

needs_eager = pytest.mark.skipif(
    not hasattr(asyncio, "eager_task_factory"), reason="needs Python 3.12 eager_task_factory"
)

request_id: contextvars.ContextVar[str] = contextvars.ContextVar("isolation_request_id")


def _sleepy_task_factory(loop, coro, **kwargs):
    # Holds the loop thread inside the scheduling callback, so a runtime thread
    # starts the next callback meanwhile.
    time.sleep(0.05)
    return asyncio.Task(coro, loop=loop, **kwargs)


FACTORIES = []
if hasattr(asyncio, "eager_task_factory"):
    FACTORIES.append(asyncio.eager_task_factory)
FACTORIES.append(_sleepy_task_factory)


async def _first(ctx):
    time.sleep(0.05)  # synchronous work before the first await
    await ctx.stdout.write(b"first\n")
    return 0


async def _second(ctx):
    await ctx.stdout.write(b"second\n")
    return 0


def _assert_both_ran(result):
    assert "cannot enter context" not in result.stderr, result.stderr
    assert "first" in result.stdout, (result.stdout, result.stderr)
    assert "second" in result.stdout, (result.stdout, result.stderr)


@pytest.mark.asyncio
@pytest.mark.parametrize("factory", FACTORIES, ids=lambda f: f.__name__)
@pytest.mark.parametrize("script", ["first & second; wait", "first | second", "echo $(first) & second; wait"])
async def test_add_command_callbacks_start_together(factory, script):
    loop = asyncio.get_running_loop()
    loop.set_task_factory(factory)
    try:
        bash = Bash()
        bash.add_command("first", _first)
        bash.add_command("second", _second)
        result = await bash.execute(script)
    finally:
        loop.set_task_factory(None)
    if script == "first | second":
        # `second` does not read stdin, so only its own output reaches stdout.
        assert "cannot enter context" not in result.stderr, result.stderr
        assert "second" in result.stdout
        assert result.exit_code == 0
    else:
        _assert_both_ran(result)


@pytest.mark.asyncio
@needs_eager
async def test_minimal_report_reproduction():
    loop = asyncio.get_running_loop()
    loop.set_task_factory(asyncio.eager_task_factory)
    try:
        bash = Bash()
        bash.add_command("first", _first)
        bash.add_command("second", _second)
        result = await bash.execute('first & second; echo "second ended with status $?"; wait')
    finally:
        loop.set_task_factory(None)
    _assert_both_ran(result)
    assert "second ended with status 0" in result.stdout


async def _builtin_first(ctx):
    time.sleep(0.05)
    await asyncio.sleep(0)
    return "first\n"


async def _builtin_second(ctx):
    await asyncio.sleep(0)
    return "second\n"


@pytest.mark.asyncio
@pytest.mark.parametrize("factory", FACTORIES, ids=lambda f: f.__name__)
@pytest.mark.parametrize("shell_factory", [Bash, BashTool], ids=["Bash", "BashTool"])
async def test_async_add_builtin_callbacks_start_together(factory, shell_factory):
    loop = asyncio.get_running_loop()
    loop.set_task_factory(factory)
    try:
        shell = shell_factory()
        shell.add_builtin("first", _builtin_first)
        shell.add_builtin("second", _builtin_second)
        result = await shell.execute("first & second; wait")
    finally:
        loop.set_task_factory(None)
    _assert_both_ran(result)


@pytest.mark.asyncio
@pytest.mark.parametrize("factory", FACTORIES, ids=lambda f: f.__name__)
async def test_async_custom_builtins_start_together(factory):
    loop = asyncio.get_running_loop()
    loop.set_task_factory(factory)
    try:
        bash = Bash(custom_builtins={"first": _builtin_first, "second": _builtin_second})
        result = await bash.execute("first & second; wait")
    finally:
        loop.set_task_factory(None)
    _assert_both_ran(result)


@pytest.mark.asyncio
@pytest.mark.parametrize("factory", FACTORIES, ids=lambda f: f.__name__)
async def test_scripted_tool_async_callbacks_start_together(factory):
    async def first(params, stdin=None):
        time.sleep(0.05)
        await asyncio.sleep(0)
        return "first\n"

    async def second(params, stdin=None):
        await asyncio.sleep(0)
        return "second\n"

    loop = asyncio.get_running_loop()
    loop.set_task_factory(factory)
    try:
        tool = ScriptedTool("api")
        tool.add_tool("first", "First", callback=first)
        tool.add_tool("second", "Second", callback=second)
        result = await tool.execute("first & second; wait")
    finally:
        loop.set_task_factory(None)
    _assert_both_ran(result)


@pytest.mark.parametrize("script", ["first & second; wait", "first | second"])
def test_sync_execute_with_async_callbacks_start_together(script):
    # execute_sync drives async callbacks on a private loop; the same rule holds.
    bash = Bash()
    bash.add_command("first", _first)
    bash.add_command("second", _second)
    result = bash.execute_sync(script)
    assert "cannot enter context" not in result.stderr, result.stderr
    assert "second" in result.stdout


@pytest.mark.asyncio
async def test_sync_callbacks_on_runtime_threads_start_together():
    # Two sync callbacks running at once on runtime threads enter the captured
    # Context from two threads.
    def slow(ctx):
        time.sleep(0.05)
        return "slow\n"

    def fast(ctx):
        return "fast\n"

    bash = Bash()
    bash.add_builtin("slow", slow)
    bash.add_builtin("fast", fast)
    result = await bash.execute("slow & fast; slow & fast; wait")
    assert "cannot enter context" not in result.stderr, result.stderr
    assert result.stdout.count("slow") == 2 and result.stdout.count("fast") == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("factory", FACTORIES, ids=lambda f: f.__name__)
async def test_callbacks_still_see_caller_contextvars(factory):
    seen = []

    async def first(ctx):
        time.sleep(0.02)
        seen.append(("first", request_id.get("MISSING")))
        await ctx.stdout.write(b"first\n")
        return 0

    async def second(ctx):
        seen.append(("second", request_id.get("MISSING")))
        await ctx.stdout.write(b"second\n")
        return 0

    loop = asyncio.get_running_loop()
    loop.set_task_factory(factory)
    token = request_id.set("req-3177")
    try:
        bash = Bash()
        bash.add_command("first", first)
        bash.add_command("second", second)
        result = await bash.execute("first & second; wait")
    finally:
        request_id.reset(token)
        loop.set_task_factory(None)
    _assert_both_ran(result)
    assert sorted(seen) == [("first", "req-3177"), ("second", "req-3177")]


@pytest.mark.asyncio
async def test_callback_set_does_not_leak_to_caller_or_sibling():
    seen = []

    async def setter(ctx):
        request_id.set("changed-in-callback")
        await ctx.stdout.write(b"set\n")
        return 0

    async def reader(ctx):
        seen.append(request_id.get("MISSING"))
        await ctx.stdout.write(b"read\n")
        return 0

    token = request_id.set("caller")
    try:
        bash = Bash()
        bash.add_command("setter", setter)
        bash.add_command("reader", reader)
        result = await bash.execute("setter; reader")
        assert request_id.get() == "caller"
    finally:
        request_id.reset(token)
    assert result.exit_code == 0, result.stderr
    assert seen == ["caller"]


@pytest.mark.asyncio
@pytest.mark.skipif(sys.version_info < (3, 12), reason="needs eager_task_factory")
async def test_on_output_with_async_callbacks_under_eager_factory():
    chunks = []
    loop = asyncio.get_running_loop()
    loop.set_task_factory(asyncio.eager_task_factory)
    try:
        bash = Bash()
        bash.add_command("first", _first)
        bash.add_command("second", _second)
        result = await bash.execute(
            "first & second; wait; echo done",
            on_output=lambda out, err: chunks.append(out + err),
        )
    finally:
        loop.set_task_factory(None)
    assert "cannot enter context" not in "".join(chunks), chunks
    assert "done" in "".join(chunks)
    assert result.exit_code == 0
