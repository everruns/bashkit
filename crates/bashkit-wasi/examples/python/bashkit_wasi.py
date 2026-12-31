"""A small host for bashkit_wasi.wasm on wasmtime, to read beside ../../README.md.

An example, not a package: `pip install bashkit` is the way to use Bashkit from
Python. It shows all that a host has to do, and CI runs it (test_host.py), so
that the interface is tested by a host other than Java.
"""

import http.client
import os
import socket
import ssl
import struct
import tempfile
import urllib.parse
from dataclasses import dataclass, field

import wasmtime

INTERFACE_VERSION = 1
I32, I64 = wasmtime.ValType.i32(), wasmtime.ValType.i64()


class Writer:
    def __init__(self):
        self.data = bytearray()

    def u8(self, value):
        self.data.append(value)
        return self

    def u32(self, value):
        self.data += struct.pack("<I", value)
        return self

    def i32(self, value):
        self.data += struct.pack("<i", value)
        return self

    def u64(self, value):
        self.data += struct.pack("<Q", value)
        return self

    def bytes(self, value):
        self.u32(len(value))
        self.data += value
        return self

    def str(self, value):
        return self.bytes(value.encode())

    def opt_str(self, value):
        return self.u8(0) if value is None else self.u8(1).str(value)


class Reader:
    def __init__(self, data):
        self.data, self.at = data, 0

    def _take(self, size):
        if self.at + size > len(self.data):
            raise ValueError("truncated message")
        self.at += size
        return self.data[self.at - size : self.at]

    def u8(self):
        return self._take(1)[0]

    def u32(self):
        return struct.unpack("<I", self._take(4))[0]

    def u64(self):
        return struct.unpack("<Q", self._take(8))[0]

    def bytes(self):
        return self._take(self.u32())

    def str(self):
        return self.bytes().decode()


@dataclass
class Grant:
    url: str
    access: str = "read_only"
    private_ips: bool = False
    bearer: str | None = None


@dataclass
class Config:
    username: str = "sandbox"
    env: dict = field(default_factory=dict)
    commands: tuple = ("*",)
    limits: dict = field(default_factory=dict)
    http: tuple = ()
    # Name to `(args, stdin: bytes) -> (exit code, stdout: bytes, stderr: bytes)`.
    host_commands: dict = field(default_factory=dict)
    # Point to `(Reader) -> None`, or a string to cancel. Here only `before_exec`.
    before_exec: object = None

    def encode(self, caller_root, version=INTERFACE_VERSION):
        w = Writer().u8(version).str("standard").str(self.username)
        w.opt_str(None).opt_str(None)  # cwd, hostname
        w.u32(len(self.env))
        for name, value in self.env.items():
            w.str(name).str(value)
        w.u32(len(self.commands))
        for name in self.commands:
            w.str(name)
        w.u32(len(self.limits))
        for name, value in self.limits.items():
            w.str(name).u64(value)
        w.u8(caller_root).u32(len(self.http))
        for grant in self.http:
            w.str(grant.url).str(grant.access).u8(grant.private_ips)
            if grant.bearer is None:
                w.u8(0)
            else:
                w.u8(1).str("bearer").str(grant.bearer).opt_str(None)
        hooks = ["before_exec"] if self.before_exec else []
        w.u32(len(hooks))
        for point in hooks:
            w.str(point)
        w.u32(len(self.host_commands))
        for name in self.host_commands:
            w.str(name)
        return bytes(w.data)


class HttpFailure(Exception):
    """`kind` is denied, timeout, too_large or transport."""

    def __init__(self, kind, message):
        super().__init__(message)
        self.kind = kind


class Http:
    """Sends one request, to an address that Bashkit has checked."""

    def resolve(self, host, port):
        found = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        return list(dict.fromkeys(entry[4][0].split("%")[0] for entry in found))

    def send(self, method, url, headers, body, timeout, max_bytes, addresses):
        parts = urllib.parse.urlsplit(url)
        secure = parts.scheme == "https"
        port = parts.port or (443 if secure else 80)
        # A second lookup here could give another address than the checked one.
        # Without any, the host is an IP literal or the grant allows private IPs.
        target = addresses[0] if addresses else parts.hostname
        connection = http.client.HTTPConnection(parts.hostname, port, timeout=timeout)
        try:
            sock = socket.create_connection((target, port), timeout)
            connection.sock = sock
            if secure:
                context = ssl.create_default_context()
                context.minimum_version = ssl.TLSVersion.TLSv1_2
                connection.sock = context.wrap_socket(sock, server_hostname=parts.hostname)
            path = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
            # No redirects: Bashkit follows them, and checks each one.
            connection.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
            if not any(name.lower() == "host" for name, _ in headers):
                connection.putheader("Host", parts.netloc.rpartition("@")[2])
            for name, value in headers:
                if name.lower() != "content-length":
                    connection.putheader(name, value)
            if body is not None:
                connection.putheader("Content-Length", str(len(body)))
            connection.endheaders(body)
            response = connection.getresponse()
            data = response.read(max_bytes + 1)
            if len(data) > max_bytes:
                raise HttpFailure("too_large", f"more than {max_bytes} bytes")
            return response.status, response.getheaders(), data
        finally:
            connection.close()


class Commands:
    """Runs a command once its input has ended. Java's host streams both ways."""

    def __init__(self, commands):
        self.commands, self.runs, self.last = commands, {}, 0

    def call(self, r):
        op = r.str()
        if op == "start":
            name = r.str()
            args = [r.str() for _ in range(r.u32())]
            # The environment and the working directory follow; not used here.
            self.last += 1
            self.runs[self.last] = {"name": name, "args": args, "stdin": b"", "events": [Writer().str("stdin")]}
            return Writer().u8(1).u32(self.last)
        key = r.u32()
        run = self.runs[key]
        if op == "next":
            if not run["events"]:
                return Writer().str("wait")
            event = run["events"].pop(0)
            if event.data[4:8] == b"exit":
                del self.runs[key]
            return event
        if op == "input":
            chunk = r.bytes()
            run["stdin"] += chunk
            run["events"] = [Writer().str("stdin")] if chunk else self.finish(run)
        elif op == "close":
            del self.runs[key]
        return Writer()

    def finish(self, run):
        try:
            code, out, err = self.commands[run["name"]](run["args"], run["stdin"])
        except Exception:
            code, out, err = 1, b"", f"{run['name']}: command failed\n".encode()
        return [Writer().str("stdout").bytes(out), Writer().str("stderr").bytes(err), Writer().str("exit").i32(code)]


class Module:
    """The compiled module. Compiling takes seconds, a shell a millisecond."""

    def __init__(self, path):
        self.engine = wasmtime.Engine()
        self.module = wasmtime.Module.from_file(self.engine, path)


class Bash:
    def __init__(self, module, config=None, root=None, http=None, version=INTERFACE_VERSION):
        config = config or Config()
        self.config, self.http = config, http or Http()
        self.commands = Commands(config.host_commands)
        self.temporary = tempfile.TemporaryDirectory() if root is None else None
        self.root = root or self.temporary.name
        self.panic = tempfile.NamedTemporaryFile()

        self.store = wasmtime.Store(module.engine)
        # A bound on the memory of the whole instance, which Bashkit's limits don't give.
        self.store.set_limits(memory_size=1 << 30)
        wasi = wasmtime.WasiConfig()
        wasi.preopen_dir(self.root, "/")
        wasi.stderr_file = self.panic.name
        self.store.set_wasi(wasi)

        linker = wasmtime.Linker(module.engine)
        linker.define_wasi()
        for name in ("http", "resolve", "hook", "command"):
            handler = getattr(self, f"_{name}")
            linker.define_func(
                "bashkit_wasi", name, wasmtime.FuncType([I32, I32], [I64]), self._import(handler), access_caller=True
            )
        self.exports = linker.instantiate(self.store, module.module).exports(self.store)
        if "_initialize" in self.exports:
            self._call("_initialize")
        if self._call("bashkit_interface_version") != INTERFACE_VERSION:
            raise RuntimeError("this host is for another version of the interface")

        data = config.encode(caller_root=root is not None, version=version)
        if self._with_input("bashkit_init", data) != 0:
            raise ValueError(self.last_error())
        # After init, which has checked the name: it becomes a path here.
        for path in ("tmp", os.path.join("home", config.username)):
            os.makedirs(os.path.join(self.root, path), exist_ok=True)

    def exec(self, script):
        """The exit code, stdout and stderr. The output is bytes."""
        result = self._take(self._with_input("bashkit_exec", script.encode()))
        code, out, _ = struct.unpack_from("<iII", result)
        return code, result[12 : 12 + out], result[12 + out :]

    def snapshot(self):
        return self._take(self._call("bashkit_snapshot"))

    def restore(self, snapshot):
        if self._with_input("bashkit_restore", snapshot) != 0:
            raise ValueError(self.last_error())

    def builtins(self):
        return self._take(self._call("bashkit_builtins")).decode().split("\0")

    def last_error(self):
        # Owned by the module, so it is not freed.
        return self._read(self._call("bashkit_last_error")).decode()

    # Calls into the module.

    def _call(self, name, *args):
        # After a trap the module refuses every call by itself.
        return self.exports[name](self.store, *args)

    def _with_input(self, name, data):
        pointer = self._call("bashkit_alloc", len(data))
        self.exports["memory"].write(self.store, data, pointer)
        result = self._call(name, pointer, len(data))
        self._call("bashkit_free", pointer, len(data))
        return result

    def _read(self, packed):
        packed &= 2**64 - 1  # wasmtime gives a signed i64
        pointer, size = packed >> 32, packed & 0xFFFFFFFF
        return bytes(self.exports["memory"].read(self.store, pointer, pointer + size))

    def _take(self, packed):
        if packed == 0:
            raise RuntimeError(self.last_error())
        data = self._read(packed)
        packed &= 2**64 - 1
        self._call("bashkit_free", packed >> 32, packed & 0xFFFFFFFF)
        return data

    # Calls from the module.

    def _import(self, handler):
        def call(caller, pointer, size):
            request = bytes(caller["memory"].read(caller, pointer, pointer + size))
            reply = bytes(handler(Reader(request)).data)
            # The module takes this buffer and frees it.
            target = caller["bashkit_alloc"](caller, len(reply))
            caller["memory"].write(caller, reply, target)
            packed = target << 32 | len(reply)
            return packed - 2**64 if packed >= 2**63 else packed

        return call

    def _failure(self, error):
        # An exception must not unwind through the module: that ends the shell.
        if isinstance(error, HttpFailure):
            return Writer().str(error.kind).str(str(error))
        if isinstance(error, TimeoutError):
            return Writer().str("timeout").str("")
        return Writer().str("transport").str(str(error))

    def _resolve(self, r):
        try:
            addresses = self.http.resolve(r.str(), r.u32())
            w = Writer().str("ok").u32(len(addresses))
            for address in addresses:
                family = socket.AF_INET6 if ":" in address else socket.AF_INET
                w.bytes(socket.inet_pton(family, address))
            return w
        except Exception as error:
            return self._failure(error)

    def _http(self, r):
        try:
            method, url = r.str(), r.str()
            headers = [(r.str(), r.str()) for _ in range(r.u32())]
            body = r.bytes() if r.u8() else None
            timeout, _connect_timeout, max_bytes = r.u64(), r.u64(), r.u64()
            r.u8()  # whether the grant allows private IPs
            raw = [r.bytes() for _ in range(r.u32())]
            addresses = [socket.inet_ntop(socket.AF_INET if len(a) == 4 else socket.AF_INET6, a) for a in raw]
            status, headers, data = self.http.send(method, url, headers, body, timeout / 1000, max_bytes, addresses)
            w = Writer().str("ok").u32(status).u32(len(headers))
            for name, value in headers:
                w.str(name).str(value)
            return w.bytes(data)
        except Exception as error:
            return self._failure(error)

    def _hook(self, r):
        try:
            assert r.str() == "before_exec"
            script = r.str()
            reason = self.config.before_exec(script)
        except Exception:
            reason = "hook failed"
        return Writer().u8(0).str(script) if reason is None else Writer().u8(1).str(reason)

    def _command(self, r):
        return self.commands.call(r)
