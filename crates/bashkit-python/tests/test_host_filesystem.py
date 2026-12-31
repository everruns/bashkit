"""FileSystem.host(): a file system that a Python object answers (issue #3322)."""

import asyncio
import errno
import sys

import pytest

from bashkit import Bash, BashTool, FileSystem


class Project:
    """A read-only tree that is not made of files. Counts its calls."""

    def __init__(self):
        self.tree = {
            "/": ["bin", "docs", "aux", "Name", "name", "link"],
            "/bin": ["tool", "secret", "big"],
            "/docs": ["a.txt", "b.txt"],
        }
        self.content = {
            "/bin/tool": b"\x00tool\xff",
            "/bin/big": b"0123456789abcdef" * (1 << 18),
            "/docs/a.txt": b"alpha\n",
            "/docs/b.txt": b"beta\n",
            "/aux": b"aux\n",
            "/Name": b"upper\n",
            "/name": b"lower\n",
        }
        self.calls = []

    def _metadata(self, path):
        if path in self.tree:
            return {"file_type": "directory"}
        if path == "/link":
            return {"file_type": "symlink", "size": 4}
        if path == "/bin/secret":
            return {"file_type": "file", "size": 9, "mode": 0o600}
        if path in self.content:
            return {"file_type": "file", "size": len(self.content[path]), "mode": 0o640, "modified": 86400.0}
        raise FileNotFoundError(errno.ENOENT, "nope", "/host/path" + path)

    def stat(self, path):
        self.calls.append(("stat", path))
        return self._metadata(path)

    def read_dir(self, path):
        self.calls.append(("read_dir", path))
        return [{"name": name, "metadata": self._metadata(path.rstrip("/") + "/" + name)} for name in self.tree[path]]

    def read_file(self, path):
        self.calls.append(("read_file", path))
        if path == "/bin/secret":
            raise PermissionError(errno.EACCES, "nope", "/host/path" + path)
        if path not in self.content:
            raise FileNotFoundError(path)
        return self.content[path]

    def read_link(self, path):
        return "name"


def mounted(host, *, read_only=True, **kwargs):
    bash = Bash()
    bash.mount("/project", FileSystem.host(host, **kwargs), read_only=read_only)
    return bash


def run(bash, script):
    result = bash.execute_sync(script)
    return result.stdout, result.stderr, result.exit_code


def test_shell_works_on_the_tree():
    bash = mounted(Project())
    assert run(bash, "cd /project/docs && cat *.txt; echo /project/*") == (
        "alpha\nbeta\n/project/Name /project/aux /project/bin /project/docs /project/link /project/name\n",
        "",
        0,
    )
    assert run(bash, "[ -f /project/docs/a.txt ] && [ -d /project/docs ] && [ ! -e /project/no ]")[2] == 0
    out, _, _ = run(bash, "find /project -type f | sort")
    assert out.split() == [
        "/project/Name",
        "/project/aux",
        "/project/bin/big",
        "/project/bin/secret",
        "/project/bin/tool",
        "/project/docs/a.txt",
        "/project/docs/b.txt",
        "/project/name",
    ]
    assert run(bash, "readlink /project/link")[0] == "name\n"
    assert run(bash, "stat -c '%a %s %Y' /project/docs/a.txt")[0] == "640 6 86400\n"
    # /dev and /tmp are still the interpreter's own.
    assert run(bash, "echo x > /tmp/x; cat /tmp/x /dev/null")[0] == "x\n"


def test_content_is_bytes():
    fs = FileSystem.host(Project())
    assert fs.read_file("/bin/tool") == b"\x00tool\xff"
    assert run(mounted(Project()), "wc -c < /project/bin/tool")[0].strip() == "6"


def test_find_costs_one_listing_a_directory():
    host = Project()
    bash = mounted(host)
    host.calls.clear()
    run(bash, "find /project -type f > /dev/null")
    listed = [path for name, path in host.calls if name == "read_dir"]
    assert sorted(listed) == ["/", "/bin", "/docs"]


def test_errno_reaches_the_script():
    bash = mounted(Project())
    out, err, code = run(bash, "cat /project/bin/secret")
    assert (out, code) == ("", 1)
    assert err == "cat: /project/bin/secret: Permission denied\n"
    _, err, _ = run(bash, "cat /project/no")
    assert err == "cat: /project/no: No such file or directory\n"
    assert "Is a directory" in run(bash, "cat /project/bin")[1]


@pytest.mark.parametrize(
    ("error", "text"),
    [
        (FileNotFoundError("/host/x"), "No such file or directory"),
        (PermissionError("/host/x"), "Permission denied"),
        (IsADirectoryError("/host/x"), "Is a directory"),
        (OSError(errno.EIO, "/host/x"), "Input/output error"),
        (OSError(errno.EROFS, "/host/x"), "Read-only file system"),
        (OSError(987654, "/host/x"), "Input/output error"),
        (OSError("/host/x"), "Input/output error"),
    ],
)
def test_errors_never_show_the_text_of_the_exception(error, text):
    class Host(Project):
        def read_file(self, path):
            raise error

    _, err, code = run(mounted(Host()), "cat /project/name")
    assert (err, code) == (f"cat: /project/name: {text}\n", 1)


def test_a_bug_of_the_host_is_reported_to_the_host(monkeypatch):
    class Host(Project):
        def read_file(self, path):
            return {}["/host/secret"]

    seen = []
    monkeypatch.setattr(sys, "unraisablehook", lambda info: seen.append(info.exc_type))
    _, err, code = run(mounted(Host()), "cat /project/name")
    assert code == 1
    assert "KeyError" in err and "secret" not in err
    assert seen == [KeyError]


@pytest.mark.parametrize("missing", ["stat", "read_dir", "read_file"])
def test_required_methods(missing):
    host = Project()
    setattr(host, missing, None)
    with pytest.raises(TypeError, match=missing):
        FileSystem.host(host)


def test_async_methods_are_refused():
    class Host(Project):
        async def read_file(self, path):
            return b""

    with pytest.raises(TypeError, match="read_file"):
        FileSystem.host(Host())

    class Sneaky(Project):
        def read_file(self, path):
            return asyncio.sleep(0)

    assert "awaitable" in run(mounted(Sneaky()), "cat /project/name")[1]


@pytest.mark.parametrize(
    "entries",
    [
        [{"name": name, "metadata": {"file_type": "file"}}]
        for name in ("", ".", "..", "a/b", "../x", "a\\b", "a\0b", "\ud800", 1)
    ]
    + [
        None,
        ["name"],
        [{"name": "x"}],
        [{"name": "x", "metadata": {}}],
        [{"name": "x", "metadata": {"file_type": "socket"}}],
        [{"name": "x", "metadata": {"file_type": "file", "size": -1}}],
    ],
)
def test_bad_listings_fail(entries):
    class Host(Project):
        def read_dir(self, path):
            return entries

    out, err, code = run(mounted(Host()), "ls /project")
    assert out == "" and code != 0 and err != ""


def test_wrong_content_type_fails():
    class Host(Project):
        def read_file(self, path):
            return "text"

    assert "must return bytes" in run(mounted(Host()), "cat /project/name")[1]


def test_odd_times_do_not_fail():
    class Host(Project):
        def stat(self, path):
            meta = super().stat(path)
            meta["modified"] = float("nan") if path == "/name" else 1e300
            return meta

    assert run(mounted(Host()), "stat -c %s /project/name /project/aux")[0] == "6\n4\n"


def test_file_size_limit():
    bash = mounted(Project(), max_file_size=1000)
    assert run(bash, "cat /project/bin/big") == ("", "cat: /project/bin/big: File too large\n", 1)
    assert run(bash, "cat /project/name")[0] == "lower\n"


def test_read_range_reads_only_what_is_needed():
    class Host(Project):
        def read_range(self, path, offset, size):
            self.calls.append(("read_range", path, offset, size))
            return self.content[path][offset : offset + size]

    host = Host()
    bash = mounted(host, max_file_size=1000)
    assert run(bash, "head -c 20 /project/bin/big")[0] == "0123456789abcdef0123"
    ranges = [call for call in host.calls if call[0] == "read_range"]
    assert len(ranges) == 1 and ranges[0][3] <= 1 << 20
    assert not [call for call in host.calls if call[0] == "read_file"]
    # More than `max_file_size` in all, a part at a time.
    assert run(bash, "wc -c < /project/bin/big")[0].strip() == str(1 << 22)
    small = run(bash, "cat /project/name")
    assert small[0] == "lower\n"


def test_read_range_may_not_return_more_than_asked():
    class Host(Project):
        def read_range(self, path, offset, size):
            return self.content[path]

    out, err, code = run(mounted(Host()), "head -c 5 /project/bin/big")
    assert out == "" and code == 1 and "more bytes" in err


def test_a_host_without_write_file_is_read_only():
    bash = mounted(Project(), read_only=False)
    for script in (
        "echo x > /project/new",
        "echo x >> /project/name",
        "mkdir /project/d",
        "rm /project/name",
        "mv /project/name /project/n2",
        "chmod 600 /project/name",
    ):
        _, err, code = run(bash, script)
        assert code != 0 and "read-only" in err.lower(), script


def test_a_filesystem_is_a_host():
    """The contract is that of FileSystem itself, reads and writes."""
    inner = FileSystem()
    bash = mounted(inner, read_only=False)
    script = """
cd /project && mkdir -p a/b && echo one > a/b/f && echo two >> a/b/f && cp a/b/f g && mv g h
ln -s h l && readlink l && chmod 700 h && stat -c %a h && cat a/b/f h && rm h && rm -r a && ls -d l h a 2>&1
cat a/b/f
"""
    out, err, code = run(bash, script)
    assert out.startswith("h\n700\none\ntwo\none\ntwo\n") and "\nl\n" in out
    assert (err, code) == ("cat: a/b/f: No such file or directory\n", 1)
    assert [e["name"] for e in inner.read_dir("/") if e["name"] == "l"] == ["l"]


def test_errors_of_a_filesystem_have_an_errno():
    fs = FileSystem()
    fs.mkdir("/d/x", recursive=True)
    for call, number in (
        (lambda: fs.read_file("/no"), errno.ENOENT),
        (lambda: fs.read_file("/d"), errno.EISDIR),
        (lambda: fs.mkdir("/d"), errno.EEXIST),
        (lambda: fs.remove("/d"), errno.ENOTEMPTY),
        (lambda: FileSystem.host(Project()).write_file("/new", b""), errno.EACCES),
    ):
        with pytest.raises(RuntimeError) as caught:
            call()
        assert caught.value.errno == number


def test_missing_write_methods_are_made_from_others():
    class Host:
        def __init__(self):
            self.fs = FileSystem()
            for name in ("stat", "read_dir", "read_file", "write_file", "remove"):
                setattr(self, name, getattr(self.fs, name))

    bash = mounted(Host(), read_only=False)
    out, err, code = run(bash, "cd /project; echo 1 > a; echo 2 >> a; cp a b; mv b c; chmod +x c; cat c; ls -d c")
    assert (out, err, code) == ("1\n2\nc\n", "", 0)
    assert "not supported" in run(bash, "mkdir /project/d")[1]


def test_read_only_mount_of_a_writable_host():
    inner = FileSystem()
    inner.write_file("/f", b"kept\n")
    bash = mounted(inner)
    assert run(bash, "echo x > /project/f")[2] != 0
    assert inner.read_file("/f") == b"kept\n"


def test_async_execute_and_concurrent_runs():
    async def main():
        host = Project()
        tools = [mounted(host) for _ in range(8)]
        results = await asyncio.gather(*(b.execute("cat /project/docs/*.txt | wc -l") for b in tools))
        return [r.stdout.strip() for r in results]

    assert asyncio.run(main()) == ["2"] * 8


def test_the_thread_of_the_methods():
    import threading

    seen = set()

    class Host(Project):
        def read_file(self, path):
            seen.add(threading.get_ident() == main)
            return super().read_file(path)

    main = threading.get_ident()
    bash = mounted(Host())
    run(bash, "cat /project/name | cat")
    assert seen == {True}
    seen.clear()

    async def read():
        return await bash.execute("cat /project/name")

    asyncio.run(read())
    assert seen == {False}


def test_custom_builtin_and_python_read_the_host():
    bash = Bash(custom_builtins={"show": lambda ctx: ctx.fs.read_file("/project/name").decode()}, python=True)
    bash.mount("/project", FileSystem.host(Project()), read_only=True)
    assert run(bash, "show")[0] == "lower\n"
    script = "python3 -c \"print(open('/project/name').read())\""
    assert run(bash, script)[0] == "lower\n\n"
    refused = "python3 -c \"\ntry:\n    open('/project/bin/secret').read()\nexcept PermissionError:\n    print('no')\""
    assert run(bash, refused)[0] == "no\n"


def test_survives_reset_and_works_in_bash_tool():
    bash = mounted(Project())
    bash.reset()
    assert run(bash, "cat /project/name")[0] == "lower\n"
    tool = BashTool()
    tool.mount("/project", FileSystem.host(Project()), read_only=True)
    assert tool.execute_sync("cat /project/name").stdout == "lower\n"


def test_listing_one_directory_does_not_depend_on_the_others():
    """In memory: `find` over many directories was quadratic."""
    import time

    def seconds(folders):
        fs = FileSystem(fs_limits={"max_file_count": 10**6, "max_dir_count": 10**6})
        for i in range(folders):
            fs.mkdir(f"/d{i}")
            fs.write_file(f"/d{i}/f", b"")
        started = time.perf_counter()
        for i in range(200):
            assert len(fs.read_dir(f"/d{i}")) == 1
        return time.perf_counter() - started

    small, large = seconds(200), seconds(6000)
    assert large < small * 8 + 0.2


class Many:
    """One directory of ``count`` empty files."""

    def __init__(self, count):
        self.count = count

    def stat(self, path):
        return {"file_type": "directory" if path == "/" else "file"}

    def read_dir(self, path):
        return [{"name": f"f{i}", "metadata": {"file_type": "file"}} for i in range(self.count)]

    def read_file(self, path):
        return b""


def test_glob_over_too_many_entries_is_an_error_not_an_empty_match():
    # Issue #3360: the pattern stayed as a word and the script went on.
    result = mounted(Many(6), max_dir_entries=5).execute_sync("echo /project/*; echo after")
    assert result.stdout == ""
    assert result.exit_code != 0
    assert "more than 5 entries" in result.stderr

    result = mounted(Many(5), max_dir_entries=5).execute_sync("set -- /project/*; echo $#")
    assert (result.stdout, result.stderr) == ("5\n", "")


def test_max_dir_entries_raises_the_default():
    script = "ls /project | wc -l"
    assert "more than 100000 entries" in mounted(Many(100_001)).execute_sync(script).stderr
    assert mounted(Many(100_001), max_dir_entries=200_000).execute_sync(script).stdout.strip() == "100001"


@pytest.mark.parametrize("value", [-1, "5", 1.5])
def test_max_dir_entries_is_checked(value):
    with pytest.raises((TypeError, OverflowError)):
        FileSystem.host(Many(1), max_dir_entries=value)
