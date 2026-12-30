"""`ctx.http`: command callbacks use the shell's HTTP client and its allowlist."""

import asyncio
import threading
import time

import pytest
from _http_server import allow, http_server

from bashkit import Bash, BashTool


@pytest.fixture(scope="module")
def server():
    with http_server() as url:
        yield url


def run(shell_type, script, callback, **options):
    return shell_type(custom_builtins={"call": callback}, **options).execute_sync(script)


@pytest.mark.parametrize("shell_type", [Bash, BashTool])
def test_request_with_headers_and_body(server, shell_type):
    def call(ctx):
        reply = ctx.http.request("post", f"{server}/a", headers={"X-Test": "1"}, body="hi")
        assert reply.ok and reply.status == 200
        assert reply.header("content-TYPE") == "application/json"
        assert reply.header("absent") is None
        assert reply.json()["body"] == "hi"
        assert isinstance(reply.body, bytes)
        return reply.text()

    result = run(shell_type, "call", call, network=allow(server))
    assert result.exit_code == 0, result.stderr
    assert '"method": "POST"' in result.stdout
    assert '"x": "1"' in result.stdout


def test_status_is_not_an_error(server):
    def call(ctx):
        reply = ctx.http.request("GET", f"{server}/missing", headers=[("X-Test", "2")])
        return f"{reply.status} {reply.ok} {reply.json()['x']}"

    assert run(Bash, "call", call, network=allow(server)).stdout == "404 False 2"


def test_no_network_no_client():
    assert run(Bash, "call", lambda ctx: str(ctx.http)).stdout == "None"


def test_allowlist_applies(server):
    def call(ctx):
        with pytest.raises(PermissionError, match="access denied"):
            ctx.http.request("GET", "http://not-allowed.example/")
        # A redirect is not followed, so it cannot leave the allowlist.
        reply = ctx.http.request("GET", f"{server}/redirect")
        assert reply.status == 302
        with pytest.raises(PermissionError):
            ctx.http.request("GET", reply.header("location"))
        return "ok"

    result = run(Bash, "call", call, network=allow(server))
    assert result.stdout == "ok", result.stderr


def test_private_addresses_are_refused_by_default(server):
    def call(ctx):
        with pytest.raises(PermissionError, match="private"):
            ctx.http.request("GET", server)
        return "ok"

    result = run(Bash, "call", call, network={"allow": [server]})
    assert result.stdout == "ok", result.stderr


def test_credentials_are_injected_and_not_visible(server):
    credentials = [{"pattern": server, "kind": "bearer", "token": "secret"}]

    def call(ctx):
        assert "secret" not in repr(ctx.env) + repr(ctx.http)
        return ctx.http.request("GET", server).json()["auth"]

    result = run(Bash, "call", call, network=allow(server, credentials=credentials))
    assert result.stdout == "Bearer secret", result.stderr


def test_bad_arguments(server):
    def call(ctx):
        with pytest.raises(ValueError, match="unsupported HTTP method"):
            ctx.http.request("BREW", server)
        with pytest.raises(ValueError):
            ctx.http.request("GET", server, timeout_seconds=-1)
        with pytest.raises(TypeError, match="body"):
            ctx.http.request("POST", server, body=1.5)
        with pytest.raises(TypeError, match="headers"):
            ctx.http.request("GET", server, headers=3)
        with pytest.raises((ConnectionError, ValueError)):
            ctx.http.request("GET", server, headers={"X": "a\r\nEvil: 1"})
        return "ok"

    result = run(Bash, "call", call, network=allow(server))
    assert result.stdout == "ok", result.stderr


def test_timeout(server):
    def call(ctx):
        with pytest.raises(TimeoutError):
            ctx.http.request("GET", f"{server}/slow", timeout_seconds=0.2)
        return "ok"

    result = run(Bash, "call", call, network=allow(server))
    assert result.stdout == "ok", result.stderr


def test_after_curl_on_the_same_host(server):
    """curl's connection belongs to the shell's thread, which the callback blocks."""

    def call(ctx):
        return ctx.http.request("GET", server, timeout_seconds=2).json()["method"]

    result = run(
        Bash, f"curl -s {server} >/dev/null; call; curl -s {server} >/dev/null; call", call, network=allow(server)
    )
    assert result.stdout == "GETGET", result.stderr


def test_cancel_ends_a_blocked_request(server):
    def call(ctx):
        ctx.http.request("GET", f"{server}/slow")
        return "late"

    shell = Bash(custom_builtins={"call": call}, network=allow(server))
    threading.Timer(0.3, shell.cancel).start()
    start = time.monotonic()
    result = shell.execute_sync("call")
    assert time.monotonic() - start < 2
    assert result.exit_code == 130


def test_client_ends_with_the_execution(server):
    kept = []
    run(Bash, "call", lambda ctx: kept.append(ctx.http) or "", network=allow(server))
    with pytest.raises((ConnectionError, RuntimeError)):
        kept[0].request("GET", server)


@pytest.mark.asyncio
async def test_async_requests_run_side_by_side(server):
    async def call(ctx):
        replies = await asyncio.gather(*(ctx.http.request_async("GET", f"{server}/{n}") for n in range(20)))
        return ",".join(reply.json()["path"] for reply in replies)

    shell = Bash(custom_builtins={"call": call}, network=allow(server))
    result = await shell.execute("call")
    assert result.stdout == ",".join(f"/{n}" for n in range(20)), result.stderr


def test_async_callback_under_execute_sync(server):
    async def call(ctx):
        return (await ctx.http.request_async("GET", server)).json()["method"]

    assert run(Bash, "call", call, network=allow(server)).stdout == "GET"


@pytest.mark.asyncio
async def test_streaming_command_has_the_client(server):
    async def call(ctx):
        with pytest.raises(PermissionError):
            await ctx.http.request_async("GET", "http://not-allowed.example/")
        await ctx.stdout.write((await ctx.http.request_async("GET", server)).body)
        return 0

    shell = Bash(network=allow(server))
    shell.add_command("call", call)
    result = await shell.execute("call | wc -c")
    assert int(result.stdout) > 20, result.stderr

    offline = Bash()

    async def show(ctx):
        await ctx.stdout.write(str(ctx.http).encode())
        return 0

    offline.add_command("show", show)
    assert (await offline.execute("show")).stdout == "None"
