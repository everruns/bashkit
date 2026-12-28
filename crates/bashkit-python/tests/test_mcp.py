"""``mcp=``: MCP servers mounted as files (openai/mcpfs interface)."""

import itertools
import threading
import time

import pytest

from bashkit import Bash, BashTool

TOOL = {
    "name": "do_stuff",
    "description": "Return the arguments",
    "inputSchema": {"type": "object", "properties": {"foo": {"type": "integer"}}},
}


class Server:
    """Minimal synchronous MCP server: one tool, one resource."""

    def __init__(self):
        self.methods = []

    def __call__(self, method, params):
        self.methods.append(method)
        if method == "initialize":
            return {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}, "resources": {}}}
        if method == "tools/list":
            return {"tools": [TOOL]}
        if method == "resources/list":
            return {"resources": [{"uri": "memo://notes/today", "name": "today"}]}
        if method == "resources/read":
            return {"contents": [{"uri": params["uri"], "text": "hello\n"}]}
        if method == "tools/call":
            if params["name"] == "do_stuff" and params["arguments"].get("foo") == 13:
                err = RuntimeError("unlucky")
                err.code = -32000
                raise err
            return {"content": [], "structuredContent": params["arguments"]}
        raise KeyError(method)


def mount(server, single=True, **extra):
    return [{"path": "/mcp", "single": single, "servers": [{"name": "demo", "request": server, **extra}]}]


def test_tools_resources_and_search():
    server = Server()
    bash = Bash(mcp=mount(server))
    assert server.methods == []  # nothing connects at construction
    r = bash.execute_sync("/mcp/tools/do_stuff --foo 7")
    assert r.stdout == '{"foo":7}\n', r.stderr
    assert bash.execute_sync("cat /mcp/resources/memo/notes/today").stdout == "hello\n"
    assert bash.execute_sync("/mcp/search --tools arguments").stdout == "tools/do_stuff\n"


def test_errors_from_the_callable():
    bash = Bash(mcp=mount(Server()))
    r = bash.execute_sync("/mcp/tools/do_stuff --foo 13")
    assert r.exit_code == 1
    assert "unlucky" in r.stdout


def test_multi_server_layout_and_reset():
    bash = Bash(mcp=mount(Server(), single=False))
    assert bash.execute_sync("ls /mcp").stdout.split() == ["demo", "resources", "search", "tools"]
    bash.reset()
    assert bash.execute_sync("/mcp/demo/tools/do_stuff --foo 1").stdout == '{"foo":1}\n'


def test_bash_tool_prompt_and_execution():
    tool = BashTool(mcp=mount(Server()))
    assert "mounted at /mcp" in tool.system_prompt()
    assert tool.execute_sync("/mcp/tools/do_stuff --foo 2").stdout == '{"foo":2}\n'


def test_url_server_without_network_reaches_the_allowlist_only():
    bash = Bash(
        mcp=[{"path": "/mcp", "servers": [{"name": "x", "url": "https://mcp.example.invalid/mcp", "bearer": "t"}]}]
    )
    r = bash.execute_sync("ls /mcp")
    assert r.exit_code != 0
    assert "mcpfs" in r.stderr
    assert "t" not in bash.execute_sync("env").stdout.split("=")


@pytest.mark.parametrize(
    "mcp, message",
    [
        ([{"servers": []}], "path"),
        ([{"path": "mcp", "servers": [{"name": "a", "url": "https://a"}]}], "absolute"),
        ([{"path": "/mcp", "servers": []}], "empty"),
        ([{"path": "/mcp", "servers": [{"name": "a"}]}], "exactly one of"),
        ([{"path": "/mcp", "servers": [{"name": "a", "url": "ftp://a"}]}], "http(s)"),
        ([{"path": "/mcp", "servers": [{"name": "a", "request": 1}]}], "callable"),
        ([{"path": "/mcp", "servers": [{"name": "a", "request": print, "bearer": "x"}]}], "url' servers"),
        ([{"path": "/mcp", "nope": 1, "servers": []}], "unknown key"),
        (
            [
                {
                    "path": "/mcp",
                    "single": True,
                    "servers": [{"name": "a", "url": "https://a"}, {"name": "b", "url": "https://b"}],
                }
            ],
            "exactly one server",
        ),
    ],
)
def test_validation(mcp, message):
    with pytest.raises((ValueError, TypeError), match=message.replace("(", r"\(").replace(")", r"\)")):
        Bash(mcp=mcp)


@pytest.mark.parametrize("key", ["tool_timeout_seconds", "resource_timeout_seconds"])
def test_timeouts(key):
    path = {"path": "/mcp", "single": True, "servers": [{"name": "demo", "request": Server()}]}
    bash = Bash(mcp=[{**path, key: 90}])
    assert bash.execute_sync("/mcp/tools/do_stuff --foo 7").stdout == '{"foo":7}\n'
    for bad in (0, -1, float("nan"), float("inf")):
        with pytest.raises(ValueError, match=key):
            Bash(mcp=[{**path, key: bad}])


class Events(Server):
    """A server that pushes: `stream` is a generator function."""

    def __init__(self, fail=None):
        super().__init__()
        self.closed = threading.Event()
        self.fail = fail
        self.streams = 0

    def __call__(self, method, params):
        if method == "initialize":
            extensions = {"io.modelcontextprotocol/events": {}}
            return {"protocolVersion": "2025-11-25", "capabilities": {"extensions": extensions}}
        if method == "events/list":
            return {"events": [{"name": "tick", "delivery": ["push"], "inputSchema": {"type": "object"}}]}
        return super().__call__(method, params)

    def stream(self, method, params):
        assert (method, params["name"]) == ("events/stream", "tick")
        self.streams += 1
        if self.fail:
            raise self.fail
        yield "notifications/events/active", {"cursor": "0", "heartbeatMs": 15000}
        try:
            for i in itertools.count(1):
                yield (
                    "notifications/events/event",
                    {
                        "eventId": str(i),
                        "name": "tick",
                        "timestamp": "2026-12-28T00:00:00Z",
                        "data": {"n": i},
                        "cursor": str(i),
                    },
                )
                for _ in range(5):
                    time.sleep(0.01)
                    yield None
        finally:
            self.closed.set()


def test_events_are_pushed_and_the_generator_closes_with_the_script():
    server = Events()
    bash = Bash(mcp=mount(server, stream=server.stream))
    r = bash.execute_sync("/mcp/events/tick/subscribe | jq --unbuffered .data.n | head -n 3")
    assert r.stdout == "1\n2\n3\n", r.stderr
    assert server.closed.wait(5)
    # Nothing to read, then the timeout: `None` lets the generator see it.
    server.closed.clear()
    r = bash.execute_sync("timeout 0.2 /mcp/events/tick/subscribe > /dev/null; echo $?")
    assert r.stdout == "124\n", r.stderr
    assert server.closed.wait(5)


@pytest.mark.asyncio
async def test_events_reach_an_async_caller():
    server = Events()
    bash = Bash(mcp=mount(server, stream=server.stream))
    r = await bash.execute("/mcp/events/tick/subscribe | while read -r e; do echo got; break; done")
    assert r.stdout == "got\n", r.stderr


def test_errors_from_the_stream_callable():
    error = RuntimeError("no such event")
    error.code = -32602
    server = Events(fail=error)
    r = Bash(mcp=mount(server, stream=server.stream)).execute_sync("timeout 5 /mcp/events/tick/subscribe")
    assert r.exit_code not in (0, 124)
    assert "no such event" in r.stderr
    for stream, message in [
        (lambda method, params: 1, "synchronous iterator"),
        (lambda method, params: iter([1]), "(method, params)"),
    ]:
        r = Bash(mcp=mount(Events(), stream=stream)).execute_sync("timeout 0.5 /mcp/events/tick/subscribe")
        assert r.exit_code != 0
        assert message in r.stderr


def test_streams_that_never_return_are_capped():
    server = Events()
    stop = threading.Event()

    def stream(method, params):
        yield "notifications/events/active", {"cursor": "0", "heartbeatMs": 15000}
        server.streams += 1
        stop.wait(30)

    bash = Bash(mcp=mount(server, stream=stream))
    try:
        r = bash.execute_sync("for i in {1..40}; do timeout 0.02 /mcp/events/tick/subscribe; done")
        assert server.streams <= 32
        assert "too many streams" in r.stderr
    finally:
        stop.set()


def test_stream_option_is_checked():
    with pytest.raises(ValueError, match="goes with 'request'"):
        Bash(mcp=[{"path": "/mcp", "servers": [{"name": "x", "url": "https://x.invalid", "stream": print}]}])
    with pytest.raises(TypeError, match="must be callable"):
        Bash(mcp=mount(Server(), stream=1))
