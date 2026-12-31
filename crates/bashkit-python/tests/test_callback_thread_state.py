"""A worker thread keeps its Python thread state between callbacks (#3359).

Under ``await execute()`` plain callbacks run on threads that Python did not
start. Attaching there made a thread state for each call and destroyed it after.
"""

import asyncio
import contextvars
import subprocess
import sys
import threading

import pytest

from bashkit import Bash, FileSystem

variable = contextvars.ContextVar("thread_state_variable", default="unset")


def execute(bash, script):
    async def main():
        return await bash.execute(script)

    return asyncio.run(main())


class Counter:
    """Counts the calls that found the thread's ``threading.local()`` empty."""

    def __init__(self):
        self.local = threading.local()
        self.calls = 0
        self.new = {}

    def __call__(self, *_args):
        self.calls += 1
        if not hasattr(self.local, "seen"):
            self.local.seen = True
            thread = threading.get_native_id()
            self.new[thread] = self.new.get(thread, 0) + 1
        return ""


class Host:
    def __init__(self, note):
        self.note = note

    def stat(self, path):
        self.note()
        return {"file_type": "directory" if path == "/" else "file"}

    def read_dir(self, path):
        return [{"name": "f", "metadata": {"file_type": "file"}}]

    def read_file(self, path):
        return b""


def assert_one_state_per_thread(counter, calls):
    assert counter.calls >= calls
    assert set(counter.new.values()) == {1}, counter.new


def test_builtin_keeps_its_thread_state():
    counter = Counter()
    bash = Bash(custom_builtins={"note": counter})
    result = execute(bash, "for i in {1..200}; do note; done")
    assert result.exit_code == 0, result.stderr
    assert_one_state_per_thread(counter, 200)


def test_host_filesystem_keeps_its_thread_state():
    counter = Counter()
    bash = Bash()
    bash.mount("/h", FileSystem.host(Host(counter)), read_only=True)
    result = execute(bash, "for i in {1..200}; do [ -e /h/f ]; done")
    assert result.exit_code == 0, result.stderr
    assert_one_state_per_thread(counter, 200)


def test_context_variables_do_not_pass_from_one_callback_to_the_next():
    seen = []

    def note(*_args):
        seen.append(variable.get())
        variable.set("leaked")
        return ""

    async def main():
        for _ in range(4):
            bash = Bash(custom_builtins={"note": note})
            bash.mount("/h", FileSystem.host(Host(note)), read_only=True)
            await bash.execute("note; note; [ -e /h/f ]; [ -e /h/f ]; note")

    asyncio.run(main())
    assert len(seen) >= 20
    assert set(seen) == {"unset"}


@pytest.mark.parametrize("ending", ["", "import sys; sys.exit(0)", "raise SystemExit"])
def test_interpreter_exits_cleanly_with_kept_states(ending, tmp_path):
    code = f"""
import asyncio, threading
from bashkit import Bash

class Local(threading.local):
    pass

local = Local()

def note(ctx):
    local.value = object()
    return ""

async def main():
    shells = [Bash(custom_builtins={{"note": note}}) for _ in range(16)]
    await asyncio.gather(*(s.execute("for i in 1 2 3 4 5; do note; done") for s in shells))

asyncio.run(main())
{ending}
"""
    for _ in range(5):
        # Not here: the source folder `bashkit` would hide the installed package.
        done = subprocess.run([sys.executable, "-c", code], cwd=tmp_path, capture_output=True, text=True, timeout=60)
        assert (done.returncode, done.stderr) == (0, "")
