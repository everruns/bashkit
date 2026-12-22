"""``mcp=``: MCP servers mounted as files (openai/mcpfs interface)."""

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
