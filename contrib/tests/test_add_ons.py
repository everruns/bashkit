"""The add-on packages with the bashkit package, as a user installs them.

    pytest contrib/tests

A package that is not installed is skipped, unless ADD_ONS names it.
"""

import importlib
import io
import json
import os
import subprocess
import sys
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from bashkit import Bash, BashTool

REQUIRED = os.environ.get("ADD_ONS", "").split()


def add_on(name):
    module = f"bashkit_{name}"
    if name in REQUIRED:
        return getattr(importlib.import_module(module), name)
    return getattr(pytest.importorskip(module), name)


def docx(text):
    main = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    office = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
    types = "http://schemas.openxmlformats.org/package/2006/content-types"
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(
            "[Content_Types].xml",
            f'<Types xmlns="{types}"><Override PartName="/word/document.xml" ContentType="{office}"/></Types>',
        )
        archive.writestr(
            "word/document.xml",
            f'<w:document xmlns:w="{main}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>',
        )
    return out.getvalue()


class Handler(BaseHTTPRequestHandler):
    """A page, and the responses endpoint of OpenRouter."""

    protocol_version = "HTTP/1.1"
    asked = []
    repositories = None

    def reply(self, content_type, body):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/git/"):
            return self.git()
        self.reply("text/html", b"<html><body><main><h1>Title</h1><p>Some text.</p></main></body></html>")

    def git(self):
        """Repositories below ``repositories``, through git's own CGI program."""
        path, _, query = self.path.removeprefix("/git").partition("?")
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        env = {
            **os.environ,
            "GIT_PROJECT_ROOT": str(self.repositories),
            "GIT_HTTP_EXPORT_ALL": "1",
            "PATH_INFO": path,
            "QUERY_STRING": query,
            "REQUEST_METHOD": self.command,
            "CONTENT_TYPE": self.headers.get("content-type", ""),
            "CONTENT_LENGTH": str(len(body)),
            "HTTP_CONTENT_ENCODING": self.headers.get("content-encoding", ""),
            "GIT_PROTOCOL": self.headers.get("git-protocol", ""),
            "REMOTE_USER": "tester",
            "REMOTE_ADDR": "127.0.0.1",
        }
        out = subprocess.run(["git", "http-backend"], input=body, env=env, stdout=subprocess.PIPE, check=True).stdout
        head, _, body = out.partition(b"\r\n\r\n")
        headers = dict(line.split(": ", 1) for line in head.decode().split("\r\n"))
        self.send_response(int(headers.pop("Status", "200")[:3]))
        for name, value in headers.items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path.startswith("/git/"):
            return self.git()
        request = json.loads(self.rfile.read(int(self.headers["content-length"])))
        self.asked.append((self.headers["authorization"], request))
        response = {
            "id": "x",
            "object": "response",
            "created_at": 0,
            "model": request["model"],
            "status": "completed",
            "output": [],
            "usage": {"input_tokens": 7, "output_tokens": 3, "total_tokens": 10, "cost": 0.5},
        }
        events = [
            {"type": "response.output_text.delta", "delta": "four"},
            {"type": "response.completed", "sequence_number": 2, "response": response},
        ]
        self.reply("text/event-stream", "".join(f"data: {json.dumps(e)}\n\n" for e in events).encode())

    def log_message(self, *args):
        pass


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    Handler.repositories = tmp_path_factory.mktemp("repositories")
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_port}"
    server.shutdown()


@pytest.mark.parametrize(("package", "name"), [("markkit", "mk"), ("fetchkit", "fetchkit"), ("git", "git")])
def test_package(package, name):
    command = add_on(package)()
    assert command.name == name
    assert command.version == importlib.import_module(f"bashkit_{package}").__version__
    assert Bash().execute_sync(f"{name} --version").exit_code == 127
    assert Bash(commands=[command]).execute_sync(f"{name} --version").exit_code == 0
    assert f"- {name}: " in BashTool(commands=[command]).help()


def test_markkit(server):
    bash = Bash(commands=[add_on("markkit")()], network={"allow": [server], "block_private_ips": False})
    result = bash.execute_sync("echo '<h1>Hi</h1>' | mk extract -")
    assert (result.stdout, result.exit_code) == ("# Hi\n", 0)
    bash.fs().write_file("/tmp/a.docx", docx("Hello from a document"))
    assert "Hello from a document" in bash.execute_sync("cd /tmp && mk extract --file a.docx").stdout
    assert "# Title" in bash.execute_sync(f"mk extract {server}/page").stdout
    denied = bash.execute_sync("mk extract http://not-allowed.example/")
    assert denied.exit_code != 0
    assert "access denied" in denied.stderr


def test_fetchkit(server):
    bash = Bash(commands=[add_on("fetchkit")()], network={"allow": [server], "block_private_ips": False})
    result = bash.execute_sync(f"fetchkit fetch {server}/page")
    assert "Some text." in result.stdout, result.stderr
    denied = bash.execute_sync("fetchkit fetch http://not-allowed.example/")
    assert denied.exit_code != 0
    assert "access denied" in denied.stderr


def real_git(folder, *args):
    options = []
    for option in ("user.name=Real", "user.email=real@example.com", "core.autocrlf=false"):
        options += ["-c", option]
    return subprocess.run(["git", *options, *args], cwd=folder, check=True, capture_output=True, text=True).stdout


def test_git(server):
    """Changes, a merge and a push that git itself accepts and reads."""
    git = add_on("git")
    root = Handler.repositories
    real_git(root, "init", "-q", "-b", "main", ".")
    (root / "a.txt").write_text("".join(f"{n}\n" for n in range(1, 41)), newline="\n")
    real_git(root, "add", ".")
    real_git(root, "commit", "-qm", "one")
    up = root / "up.git"
    real_git(root, "clone", "-q", "--bare", ".", str(up))
    real_git(up, "config", "http.receivepack", "true")
    bash = Bash(
        commands=[git(author=("Agent", "agent@example.com"))],
        network={"allow": [server], "block_private_ips": False},
    )
    bash.execute_sync_or_throw(
        f"""set -e; cd /tmp; git clone -q {server}/git/up.git r; cd r
        git switch -qc side; sed -i 's/^5$/five/' a.txt; git commit -qam side
        git switch -q main; sed -i 's/^30$/thirty/' a.txt; git commit -qam two
        git merge -q --no-edit side; git push -q; git push -q origin side"""
    )
    real_git(up, "fsck", "--strict")
    assert real_git(up, "log", "-1", "--format=%an <%ae>%n%s", "main") == (
        "Agent <agent@example.com>\nMerge branch 'side'\n"
    )
    merged = real_git(up, "show", "main:a.txt")
    assert "five\n" in merged and "thirty\n" in merged
    # The host sees the files, and the script those of the host.
    assert bash.fs().read_file("/tmp/r/a.txt").decode() == merged
    bash.fs().write_file("/tmp/r/new", b"x")
    assert bash.execute_sync("cd /tmp/r; git status --short").stdout == "?? new\n"

    denied = bash.execute_sync("git clone http://not-allowed.example/r.git /tmp/x")
    assert denied.exit_code == 128
    assert "access denied" in denied.stderr, denied.stderr


def test_git_starts_hooks_and_editors_in_the_shell():
    bash = Bash(commands=[add_on("git")(author=("A", "a@example.com"))])
    result = bash.execute_sync(
        """cd /tmp; git init -q r; cd r; echo a > a; git add a
        printf 'echo "from an editor" > "$1"\\n' > /tmp/edit
        printf '#!/bin/bash\\necho "hook in $PWD"\\n' > .git/hooks/post-commit; chmod +x .git/hooks/post-commit
        GIT_EDITOR="bash /tmp/edit" git commit -q; git log --format=%s"""
    )
    assert result.stdout + result.stderr == "from an editor\nhook in /tmp/r\n", result


def test_git_options_and_limits():
    git = add_on("git")
    script = "cd /tmp; git init -q r; cd r; head -c 5000 /dev/zero > a; git add a && git commit -qm a"
    small = Bash(commands=[git(max_object_bytes=1000)]).execute_sync(script)
    assert small.exit_code == 128
    assert "1000" in small.stderr, small.stderr
    nobody = Bash(commands=[git(cache_bytes=0)]).execute_sync(script)
    assert "Please tell me who you are" in nobody.stderr
    with pytest.raises(TypeError):
        git(nope=1)
    with pytest.raises(OverflowError):
        git(max_object_bytes=-1)
    # The work inside of the add-on counts for the shell that called it.
    many = "cd /tmp; git init -q r; cd r; while true; do git status; done"
    assert Bash(commands=[git()], timeout_seconds=1).execute_sync(many).exit_code != 0


def test_llm(server):
    llm = add_on("llm")
    command = llm(
        openrouter_key="secret",
        base_urls={"openrouter": f"{server}/v1"},
        default_model="openai/gpt-6-luna",
        max_calls=2,
    )
    bash = Bash(commands=[command])
    result = bash.execute_sync("echo 2+2 | llm -s 'Only the number'")
    assert (result.stdout, result.exit_code) == ("four\n", 0), result.stderr
    auth, request = Handler.asked[-1]
    assert auth == "Bearer secret"
    assert "2+2" in json.dumps(request)
    assert (command.calls_used, command.tokens_used) == (1, 10)
    assert command.cost_usd > 0
    # The limit is of the command, so a second shell does not renew it.
    assert Bash(commands=[command]).execute_sync("llm hi").exit_code == 0
    assert Bash(commands=[command]).execute_sync("llm hi").exit_code != 0
    assert "secret" not in bash.execute_sync("env; set; find / -type f | xargs cat").stdout + repr(command)


@pytest.mark.asyncio
async def test_llm_async(server):
    command = add_on("llm")(openrouter_key="k", base_urls={"openrouter": server}, default_model="openai/gpt-6-luna")
    result = await Bash(commands=[command]).execute("for i in 1 2 3; do llm $i & done; wait")
    assert result.stdout.count("four") == 3, result.stderr


def test_llm_refuses_bad_options():
    llm = add_on("llm")
    with pytest.raises(ValueError, match="at least one provider"):
        llm()
    with pytest.raises(ValueError, match="gemini"):
        llm(openai_key="k", base_urls={"gemini": "http://x"})
    with pytest.raises(ValueError, match="claude-haiku-4.5"):
        llm(openai_key="k", default_model="claude-haiku-4.5")


@pytest.mark.skipif(not hasattr(os, "fork") or sys.platform == "darwin", reason="needs a safe fork")
@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_works_after_fork():
    command = add_on("markkit")()
    script = "echo '# a' | mk extract -"
    assert Bash(commands=[command]).execute_sync(script).exit_code == 0
    pid = os.fork()
    if pid == 0:
        os._exit(Bash(commands=[command]).execute_sync(script).exit_code)
    assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == 0
