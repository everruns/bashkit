"""Runs bashkit_wasi.wasm outside of Java, see bashkit_wasi.py.

pip install wasmtime
python3 test_host.py [path to bashkit_wasi.wasm]
"""

import http.server
import pathlib
import sys
import tempfile
import threading
import unittest

from bashkit_wasi import Bash, Config, Grant, Http, Module

BUILD = "target/wasm32-wasip1/wasm-release/bashkit_wasi.wasm"
PATH = pathlib.Path(__file__).resolve().parents[4] / BUILD
if len(sys.argv) > 1 and sys.argv[1].endswith(".wasm"):
    PATH = sys.argv.pop(1)
MODULE = Module(str(PATH))


class Names(Http):
    """Fixed addresses, and a request goes to the test server whatever they are."""

    def __init__(self, names, port=None):
        self.names, self.port, self.looked_up, self.sent = names, port, [], []

    def resolve(self, host, port):
        self.looked_up.append(host)
        return self.names[host]

    def send(self, method, url, headers, body, timeout, max_bytes, addresses):
        self.sent.append((url, addresses))
        return super().send(method, f"http://127.0.0.1:{self.port}/", headers, body, timeout, max_bytes, ["127.0.0.1"])


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = (self.headers.get("Authorization") or "none").encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class HostTest(unittest.TestCase):
    def test_runs_scripts_and_keeps_state(self):
        bash = Bash(MODULE, Config(env={"NAME": "wasi"}))
        self.assertEqual(bash.exec("x=1; echo $NAME; echo oops >&2; exit 3"), (3, b"wasi\n", b"oops\n"))
        self.assertEqual(bash.exec("echo $x"), (0, b"1\n", b""))
        self.assertEqual(bash.exec("""echo '{"a":[1,2]}' | jq -c .a"""), (0, b"[1,2]\n", b""))
        self.assertIn("jq", bash.builtins())

    def test_output_is_bytes(self):
        self.assertEqual(Bash(MODULE).exec(r"printf '\xff\x00a'"), (0, b"\xff\x00a", b""))

    def test_shares_files_with_the_host_but_only_below_the_root(self):
        with tempfile.TemporaryDirectory() as directory:
            pathlib.Path(directory, "secret").write_text("outside")
            root = pathlib.Path(directory, "root")
            root.mkdir()
            bash = Bash(MODULE, root=str(root))
            (root / "in").write_text("from the host\n")
            (root / "link").symlink_to(directory + "/secret")
            self.assertEqual(bash.exec("cat /in; echo hi > /out"), (0, b"from the host\n", b""))
            self.assertEqual((root / "out").read_text(), "hi\n")
            for path in ("/link", "/../secret", "../../secret"):
                code, out, _ = bash.exec(f"cat {path}")
                self.assertEqual((code, out), (1, b""), path)

    def test_snapshots_move_to_another_shell(self):
        first, second = Bash(MODULE), Bash(MODULE)
        first.exec("x=5; echo data > /tmp/f")
        second.restore(first.snapshot())
        self.assertEqual(second.exec("echo $x; cat /tmp/f"), (0, b"5\ndata\n", b""))
        with self.assertRaises(ValueError):
            second.restore(b"garbage")

    def test_another_interface_version_is_refused(self):
        with self.assertRaisesRegex(ValueError, "the host speaks interface version 9, this module has version 1"):
            Bash(MODULE, version=9)

    def test_the_module_checks_the_configuration(self):
        for config, reason in [
            (Config(username="../../x"), "one path segment"),
            (Config(limits={"max_everything": 1}), "unknown limit"),
            (Config(http=(Grant("example.com"),)), "expected \\*"),
            (Config(http=(Grant("https://*.example.com", bearer="s"),)), "exact host"),
        ]:
            with self.subTest(reason), self.assertRaisesRegex(ValueError, reason):
                Bash(MODULE, config)

    def test_limits_apply(self):
        code, _, error = Bash(MODULE, Config(limits={"max_loop_iterations": 10})).exec("while :; do :; done")
        self.assertNotEqual(code, 0)
        self.assertIn(b"loop", error)

    def test_http_goes_through_the_host_to_checked_addresses(self):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        names = Names(
            {"api.example.com": ["93.184.216.34"], "inside.example.com": ["93.184.216.34", "10.0.0.1"]},
            server.server_port,
        )
        grants = (Grant("http://api.example.com", bearer="secret"), Grant("http://*.example.com"))
        bash = Bash(MODULE, Config(http=grants), http=names)

        self.assertEqual(bash.exec("curl -s http://api.example.com/x"), (0, b"Bearer secret", b""))
        self.assertEqual(names.sent, [("http://api.example.com/x", ["93.184.216.34"])])

        code, _, error = bash.exec("curl -s -S http://inside.example.com")
        self.assertEqual(code, 7, error)
        self.assertIn(b"private IP 10.0.0.1", error)
        self.assertEqual(bash.exec("curl -s http://127.0.0.1")[0], 7)
        self.assertEqual(bash.exec("curl -s -X DELETE http://api.example.com")[0], 7)
        self.assertEqual(len(names.sent), 1)

        # A lookup alone can carry data out, so other names are not looked up.
        self.assertNotEqual(bash.exec("curl -s http://data.evil.test")[0], 0)
        self.assertNotIn("data.evil.test", names.looked_up)

    def test_commands_and_hooks_of_the_host(self):
        def shout(args, stdin):
            return (0, stdin.upper() + " ".join(args).encode() + b"\n", b"")

        def broken(args, stdin):
            raise OSError("a detail of the host")

        config = Config(
            host_commands={"shout": shout, "broken": broken},
            before_exec=lambda script: "not today" if "rm" in script else None,
        )
        bash = Bash(MODULE, config)
        self.assertEqual(bash.exec("echo hi | shout a b | cat"), (0, b"HI\na b\n", b""))
        self.assertEqual(bash.exec("broken < /dev/null"), (1, b"", b"broken: command failed\n"))
        code, out, _ = bash.exec("rm -rf /tmp; echo done")
        self.assertNotIn(b"done", out)
        self.assertNotEqual(code, 0)

    def test_after_a_trap_every_call_is_refused(self):
        def leave(args, stdin):
            raise KeyboardInterrupt  # not caught by the host, so it unwinds through the module

        bash = Bash(MODULE, Config(host_commands={"leave": leave}))
        with self.assertRaises(KeyboardInterrupt):
            bash.exec("x=1; leave < /dev/null")
        with self.assertRaisesRegex(RuntimeError, "was aborted"):
            bash.exec("echo $x")
        with self.assertRaisesRegex(RuntimeError, "was aborted"):
            bash.snapshot()


if __name__ == "__main__":
    unittest.main()
