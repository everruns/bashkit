#!/usr/bin/env python3
"""A small MCP server with events, to try `bashkit --mcp` against.

It speaks the stateless 2026-07-28 revision over Streamable HTTP and announces
a made-up deploy every few seconds: pushed with `events/stream`, or kept for
`events/poll`. One tool, `rollback`, lets a script react to them.

    python3 examples/mcp-events/server.py [--port 8808] [--every 2]

Standard library only. For local use: it listens on 127.0.0.1 and has no
authentication.
"""

import argparse
import itertools
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

EVENTS = "io.modelcontextprotocol/events"
VERSION = "2026-07-28"
HEARTBEAT_SECONDS = 15
MAX_BODY = 1 << 20

DEPLOYS = [
    ("web", "v142", "ok"),
    ("api", "v87", "ok"),
    ("billing", "v31", "failed"),
    ("search", "v12", "ok"),
    ("api", "v88", "failed"),
    ("web", "v143", "ok"),
]

SERVICE = {"service": {"type": "string", "description": "Service name"}}

EVENT = {
    "name": "deploy.finished",
    "description": "A deploy finished",
    "delivery": ["push", "poll"],
    "inputSchema": {"type": "object", "properties": SERVICE},
    "payloadSchema": {
        "type": "object",
        "properties": {
            **SERVICE,
            "version": {"type": "string"},
            "status": {"type": "string", "enum": ["ok", "failed"]},
        },
    },
}

TOOL = {
    "name": "rollback",
    "description": "Roll a service back to its previous version",
    "inputSchema": {"type": "object", "properties": SERVICE, "required": ["service"]},
}


class RpcError(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


class Log:
    """The events so far. A cursor is a position in this list."""

    def __init__(self):
        self.events = []
        self.changed = threading.Condition()

    def add(self, service, version, status):
        with self.changed:
            at = len(self.events)
            self.events.append(
                {
                    "eventId": f"deploy-{at + 1}",
                    "name": EVENT["name"],
                    "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                    "data": {"service": service, "version": version, "status": status},
                    "cursor": str(at + 1),
                }
            )
            self.changed.notify_all()

    def start(self, params):
        """Where a subscription begins. No cursor means "from now"."""
        if params.get("name") != EVENT["name"]:
            raise RpcError(-32602, "unknown event type")
        cursor = params.get("cursor")
        if cursor is None:
            return len(self.events)
        if not str(cursor).isdecimal() or int(cursor) > len(self.events):
            raise RpcError(-32602, "unknown cursor")
        return int(cursor)

    def since(self, at, params):
        service = (params.get("arguments") or {}).get("service")
        return [
            event
            for event in self.events[at:]
            if service in (None, event["data"]["service"])
        ]


LOG = Log()


def answer(method, params):
    if method == "server/discover":
        return {
            "supportedVersions": [VERSION],
            "serverInfo": {"name": "deploys", "version": "1.0.0"},
            "capabilities": {"tools": {}, "extensions": {EVENTS: {}}},
        }
    if method == "tools/list":
        return {"tools": [TOOL]}
    if method == "tools/call" and params.get("name") == TOOL["name"]:
        service = params.get("arguments", {}).get("service")
        return {"content": [{"type": "text", "text": f"rolled back {service}\n"}]}
    if method == "events/list":
        return {"events": [EVENT]}
    if method == "events/poll":
        at = LOG.start(params)
        end = len(LOG.events)
        return {"events": LOG.since(at, params), "cursor": str(end), "hasMore": False}
    raise RpcError(-32601, "method not found")


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        if length > MAX_BODY:
            return self.send_error(413)
        message = json.loads(self.rfile.read(length))
        method, params = message["method"], message.get("params") or {}
        reply = {"jsonrpc": "2.0", "id": message.get("id")}
        try:
            if method == "events/stream":
                return self.stream(LOG.start(params), params)
            reply["result"] = answer(method, params)
        except RpcError as error:
            reply["error"] = {"code": error.code, "message": str(error)}
        body = json.dumps(reply).encode()
        self.send_response(400 if "error" in reply else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def stream(self, at, params):
        """Push events until the client closes the connection."""
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        try:
            self.notify(
                "active", {"cursor": str(at), "heartbeatMs": HEARTBEAT_SECONDS * 1000}
            )
            while True:
                with LOG.changed:
                    if len(LOG.events) == at:
                        LOG.changed.wait(HEARTBEAT_SECONDS)
                    events, at = LOG.since(at, params), len(LOG.events)
                for event in events:
                    self.notify("event", event)
                if not events:
                    self.notify("heartbeat", {"cursor": str(at)})
        except OSError:
            pass  # The script stopped reading.

    def notify(self, kind, params):
        message = {
            "jsonrpc": "2.0",
            "method": f"notifications/events/{kind}",
            "params": params,
        }
        self.wfile.write(f"event: message\ndata: {json.dumps(message)}\n\n".encode())
        self.wfile.flush()

    def log_message(self, *_):
        pass


def deploy(every):
    pause = threading.Event()
    for deploy in itertools.cycle(DEPLOYS):
        pause.wait(every)
        LOG.add(*deploy)


def main():
    parser = argparse.ArgumentParser(description="MCP Events demo server")
    parser.add_argument("--port", type=int, default=8808)
    parser.add_argument(
        "--every", type=float, default=2, help="seconds between deploys"
    )
    args = parser.parse_args()
    threading.Thread(target=deploy, args=(args.every,), daemon=True).start()
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    server.daemon_threads = True
    print(f"MCP server on http://127.0.0.1:{args.port}/mcp", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
