"""Streaming command I/O is live, byte-native and scoped to one execution."""

import asyncio

import pytest

from bashkit import Bash, BashTool, CommandStatus


@pytest.mark.parametrize("factory", [Bash, BashTool])
@pytest.mark.parametrize("capture", [None, 64])
async def test_cancelled_queued_command_does_not_write_files(factory, capture):
    shell = factory()
    started, released = asyncio.Event(), asyncio.Event()

    async def hold(ctx):
        started.set()
        await released.wait()
        await ctx.stdout.write(b"done")
        return CommandStatus()

    shell.add_command("hold", hold)
    active = shell.execute("hold", capture=capture)
    await asyncio.wait_for(started.wait(), 5)
    queued = shell.execute("echo forbidden > /tmp/cancelled-request", capture=capture)
    queued.cancel()
    with pytest.raises(asyncio.CancelledError):
        await queued
    released.set()
    result = await asyncio.wait_for(active, 5)
    assert result.stdout_bytes == b"done"
    assert not shell.exists("/tmp/cancelled-request")


@pytest.mark.parametrize("runtime", ["python", "typescript"])
async def test_host_functions_work_with_byte_sinks(runtime):
    loop = asyncio.get_running_loop()
    chunks = []

    async def lookup(name, args, *kwargs):
        assert asyncio.get_running_loop() is loop
        assert name == "lookup"
        await asyncio.sleep(0)
        return args[0] * 2

    async def sink(chunk):
        chunks.append(chunk)

    if runtime == "python":
        tool = BashTool(
            python=True,
            env={"BASHKIT_ALLOW_INPROCESS_PYTHON": "1"},
            external_functions=["lookup"],
            external_handler=lookup,
        )
        script = "python -c 'print(lookup(21))'"
    else:
        tool = BashTool(
            typescript=True,
            typescript_external_functions=["lookup"],
            typescript_external_handler=lookup,
        )
        script = "ts -c 'await lookup(21)'"

    result = await tool.execute(script, capture=64, stdout=sink)
    assert result.error is None
    assert result.exit_code == 0
    assert result.stdout_bytes == b"42\n"
    assert b"".join(chunks) == result.stdout_bytes


@pytest.mark.parametrize("factory", [Bash, BashTool])
async def test_final_filter_delivers_while_producer_is_still_running(factory):
    shell = factory()
    release = asyncio.Event()
    first = asyncio.Event()
    chunks = []

    async def producer(ctx):
        await ctx.stdout.write(b"error: first\n")
        await release.wait()
        await ctx.stdout.write(b"error: last\n")
        return CommandStatus()

    async def copy(ctx):
        async for chunk in ctx.stdin:
            await ctx.stdout.write(chunk)
        return CommandStatus()

    async def sink(chunk):
        assert isinstance(chunk, bytes)
        chunks.append(chunk)
        first.set()

    shell.add_command("produce", producer)
    shell.add_command("copy", copy)
    script = "produce | copy | grep --line-buffered error"
    execution = asyncio.ensure_future(shell.execute(script, capture=1024, stdout=sink))
    try:
        await asyncio.wait_for(first.wait(), timeout=2)
        assert not execution.done()
        assert b"".join(chunks) == b"error: first\n"
    finally:
        release.set()
    result = await asyncio.wait_for(execution, timeout=2)
    assert result.error is None
    assert result.stdout_bytes == b"error: first\nerror: last\n"
    assert b"".join(chunks) == result.stdout_bytes


async def test_arbitrary_bytes_capture_limits_and_revoked_command_io():
    shell = Bash()
    contexts = []

    async def binary(ctx):
        contexts.append(ctx)
        await ctx.stdout.write(b"\x00\xffabcdefgh")
        return CommandStatus(exit_code=7)

    shell.add_command("binary", binary)
    result = await shell.execute("binary", capture=3)
    assert result.stdout_bytes == b"\x00\xffa"
    assert result.stdout_truncated
    assert result.exit_code == 7
    with pytest.raises(RuntimeError, match="request closed"):
        await contexts[0].stdout.write(b"late")
    with pytest.raises(RuntimeError, match="request closed"):
        await contexts[0].stdin.read_chunk()
    result = await shell.execute("echo recovered", capture=64)
    assert result.stdout_bytes == b"recovered\n"


async def test_sinks_without_capture_do_not_retain_output():
    shell = Bash()
    chunks = []

    async def sink(chunk):
        chunks.append(chunk)

    result = await shell.execute("echo hello", stdout=sink)
    assert result.stdout_bytes == b""
    assert not result.stdout_truncated
    assert b"".join(chunks) == b"hello\n"


async def test_sync_sink_and_mixed_observer_options_are_rejected():
    shell = Bash()
    with pytest.raises(TypeError, match="async callable"):
        await shell.execute("echo hello", stdout=lambda chunk: None)
    with pytest.raises(TypeError, match="instead of on_output"):
        await shell.execute("echo hello", on_output=lambda a, b: None, capture=64)


async def test_sink_failure_and_cancellation_release_the_execution():
    shell = Bash()

    async def failed_sink(chunk):
        raise ValueError("sink failed")

    result = await shell.execute("echo hello", stdout=failed_sink)
    assert result.exit_code == 1
    assert result.error is not None
    assert (await shell.execute("echo recovered", capture=64)).stdout_bytes == b"recovered\n"

    async def pending_sink(chunk):
        shell.cancel()
        await asyncio.Event().wait()

    result = await asyncio.wait_for(shell.execute("echo hello", stdout=pending_sink), timeout=2)
    assert result.error is not None
    shell.clear_cancel()
    assert (await shell.execute("echo recovered", capture=64)).stdout_bytes == b"recovered\n"


async def test_command_leaves_unread_stdin_for_the_next_reader():
    # bashkit#3141: a loop over a pipe runs once per line, not once.
    shell = Bash()

    async def noop(ctx):
        return CommandStatus()

    async def first_chunk(ctx):
        await ctx.stdout.write(await ctx.stdin.read_chunk() or b"")
        return CommandStatus()

    shell.add_command("noop", noop)
    shell.add_command("first", first_chunk)
    for source in ("seq 1 4", "printf '1\\n2\\n3\\n4\\n'"):
        result = await shell.execute(f'{source} | while read -r n; do noop; echo "got $n"; done')
        assert result.stdout == "got 1\ngot 2\ngot 3\ngot 4\n", source
        result = await shell.execute(f'{source} | {{ read -r a; noop; read -r b; echo "a=$a b=$b"; }}')
        assert result.stdout == "a=1 b=2\n", source
        result = await shell.execute(f"{source} | {{ read -r n; echo own | first; }}")
        assert result.stdout == "own\n", source


async def test_collected_command_output_is_not_cut_at_one_mib():
    # bashkit#3143: output on its way to a file is whole.
    shell = Bash()
    line = b"x" * 65535 + b"\n"

    async def gen(ctx):
        for _ in range(48):
            await ctx.stdout.write(line)
        return CommandStatus()

    shell.add_command("gen", gen)
    for script in (
        "{ gen; } > out; wc -c < out",
        "f() { gen; }; f > out; wc -c < out",
        "eval gen > out; wc -c < out",
    ):
        result = await shell.execute(script)
        assert result.stdout.strip() == str(48 * len(line)), script
        assert result.exit_code == 0
        assert not result.stdout_truncated


# Issue #3306: under execute_sync() the callbacks run on the binding's private
# loop. Commands that wait for each other must take turns there, as they do on
# the caller's loop.


def _pipeline_shell(factory=Bash, **options):
    shell = factory(timeout_seconds=10, **options)

    async def one(ctx):
        await ctx.stdout.write(b"a\nb\n")
        return 0

    async def many(ctx):
        for _ in range(64):
            await ctx.stdout.write(b"x" * 16384)
        return 0

    async def up(ctx):
        async for chunk in ctx.stdin:
            await ctx.stdout.write(chunk.upper())
        return 0

    async def two(ctx):
        count = 0
        async for chunk in ctx.stdin:
            count += len(chunk)
        await ctx.stdout.write(f"read {count} bytes\n".encode())
        return 0

    async def first(ctx):
        chunk = await ctx.stdin.read_chunk()
        await ctx.stdout.write(f"first chunk: {len(chunk or b'')} bytes\n".encode())
        return 0

    async def deaf(ctx):
        await ctx.stdout.write(b"deaf\n")
        return 0

    async def fail(ctx):
        await ctx.stdout.write(b"abc")
        raise ValueError("boom")

    for callback in (one, many, up, two, first, deaf, fail):
        shell.add_command(callback.__name__, callback)
    return shell


SYNC_PIPELINES = [
    ("one | two", "read 4 bytes\n"),
    ("one | cat | two", "read 4 bytes\n"),
    ("one | two | cat", "read 4 bytes\n"),
    ("one | first", "first chunk: 4 bytes\n"),
    ("one | { two; }", "read 4 bytes\n"),
    ('x=$(one | two); echo "[$x]"', "[read 4 bytes]\n"),
    ("one", "a\nb\n"),
    ("one | cat", "a\nb\n"),
    ("echo x | two", "read 2 bytes\n"),
    ("one | deaf", "deaf\n"),
    ('one | while read -r line; do echo "got $line"; done', "got a\ngot b\n"),
    ("one > f; two < f", "read 4 bytes\n"),
    ("two < <(one)", "read 4 bytes\n"),
    # More stages than two, more data than a pipe holds, pipelines in a row.
    ("one | up | up | up | two", "read 4 bytes\n"),
    ("many | up | two", "read 1048576 bytes\n"),
    ("one | two; one | up; one | two", "read 4 bytes\nA\nB\nread 4 bytes\n"),
    ("one | two & one | two & wait", "read 4 bytes\nread 4 bytes\n"),
    ("one | up | (up | { x=$(one | two); echo $x; two; })", "read 4 bytes\nread 4 bytes\n"),
    # The reader sees the end of the input when the writer fails.
    ("fail 2> /dev/null | two", "read 3 bytes\n"),
]


@pytest.mark.parametrize(("script", "expected"), SYNC_PIPELINES)
def test_execute_sync_runs_commands_of_one_pipeline_together(script, expected):
    result = _pipeline_shell().execute_sync(script)
    assert (result.exit_code, result.stdout) == (0, expected), result.error


@pytest.mark.parametrize(("script", "expected"), SYNC_PIPELINES)
async def test_execute_gives_the_same_as_execute_sync(script, expected):
    result = await _pipeline_shell().execute(script)
    assert (result.exit_code, result.stdout) == (0, expected), result.error


def test_execute_sync_pipeline_repeats_and_works_in_a_tool():
    for factory in (Bash, BashTool):
        shell = _pipeline_shell(factory)
        for _ in range(20):
            assert shell.execute_sync("one | up | two").stdout == "read 4 bytes\n"


async def test_execute_sync_pipeline_on_a_thread_with_a_running_loop():
    assert _pipeline_shell().execute_sync("one | two").stdout == "read 4 bytes\n"


def test_execute_sync_timeout_cancels_every_command_of_a_pipeline():
    shell = Bash(timeout_seconds=1)
    events = []

    async def hang(ctx):
        events.append("started")
        try:
            await asyncio.sleep(60)
        finally:
            events.append("ended")
        return 0

    async def ok(ctx):
        await ctx.stdout.write(b"ok")
        return 0

    shell.add_command("hang", hang)
    shell.add_command("ok", ok)
    assert shell.execute_sync("hang | hang | hang").exit_code == 124
    # The loop is usable again, and nothing of the first call is left on it.
    assert shell.execute_sync("ok").stdout == "ok"
    assert events.count("started") == events.count("ended") == 3
