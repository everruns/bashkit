#!/usr/bin/env python3
"""Record the MCP Events demo in the docs: the real `bashkit` in a real terminal.

Starts `server.py`, types a session into `bashkit` on a PTY and writes what the
terminal showed, with its real timing, as an asciicast v2 file.

    cargo build -p bashkit-cli --features mcpfs
    python3 examples/mcp-events/record.py site/public/casts/mcp-events.cast
"""

import fcntl
import json
import os
import pty
import select
import struct
import subprocess
import sys
import termios
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASHKIT = HERE.parents[1] / "target/debug/bashkit"
PORT = 8808
COLS, ROWS = 96, 24
KEY_DELAY = 0.04
CTRL_C = "\x03"

COMMAND = f"bashkit --mcp-mount /mcp --mcp http://127.0.0.1:{PORT}/mcp"
WATCH = "./subscribe | jq -c .data"
# In the middle of a pipeline `grep` and `jq` hold lines back unless told not to.
REACT = "./subscribe | grep --line-buffered failed |"
PICK = "jq --unbuffered -r .data.service |"


class Recorder:
    def __init__(self, fd):
        self.fd = fd
        self.start = time.monotonic()
        self.events = []
        self.text = ""

    def show(self, data):
        self.events.append([round(time.monotonic() - self.start, 3), "o", data])
        self.text += data

    def run_for(self, seconds, until=None, count=1):
        """Copy output for `seconds`, or until new output has `until` `count` times."""
        seen = len(self.text)
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            if select.select([self.fd], [], [], left)[0]:
                self.show(os.read(self.fd, 65536).decode())
            if until and self.text.count(until, seen) >= count:
                return
        if until:
            sys.exit(f"no {until!r} after {seconds} s:\n{self.text}")

    def type(self, keys):
        for key in keys:
            os.write(self.fd, key.encode())
            self.run_for(KEY_DELAY)

    def comment(self, text):
        self.type(f"# {text}\r")
        self.run_for(0.6)

    def session(self):
        self.run_for(1.5)
        self.comment("An MCP server with events, mounted as files")
        self.type("ls /mcp /mcp/events\r")
        self.run_for(2)
        self.type("cd /mcp/events/deploy.finished\r")
        self.run_for(0.5)

        self.comment("Running ./subscribe is the subscription")
        self.type("./subscribe | head -n 1\r")
        self.run_for(10, until='"timestamp"')
        self.run_for(1.5)

        self.comment("Follow the events; Ctrl-C ends it")
        self.type(f"{WATCH}\r")
        self.run_for(20, until="\n", count=6)
        self.run_for(0.7)
        self.type(CTRL_C)
        self.run_for(1.2)

        self.comment("React to them with a tool of the same server")
        self.type(f"{REACT}\r")
        self.type(f"{PICK}\r")
        self.type("xargs -n 1 /mcp/tools/rollback --service\r")
        self.run_for(30, until="rolled back", count=2)
        self.run_for(1.2)
        self.type(CTRL_C)
        self.run_for(2)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    server = subprocess.Popen(
        [sys.executable, HERE / "server.py", "--port", str(PORT), "--every", "1.5"],
        stdout=subprocess.PIPE,
    )
    try:
        server.stdout.readline()
        pid, fd = pty.fork()
        if pid == 0:
            os.environ["TERM"] = "xterm-256color"
            os.execv(BASHKIT, COMMAND.split())
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        recorder = Recorder(fd)
        # The command line that starts the session, as typed in the host's shell.
        recorder.show(f"$ {COMMAND}\r\n")
        recorder.session()
        os.close(fd)
        os.waitpid(pid, 0)
    finally:
        server.terminate()
        server.wait()

    header = {
        "version": 2,
        "width": COLS,
        "height": ROWS,
        "env": {"TERM": "xterm-256color"},
        "title": "MCP Events in bashkit",
    }
    lines = [
        json.dumps(line, ensure_ascii=False) for line in [header, *recorder.events]
    ]
    Path(sys.argv[1]).write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(recorder.text)


if __name__ == "__main__":
    main()
