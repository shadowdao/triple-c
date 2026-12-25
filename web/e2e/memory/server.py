# Stands in for the service's /mcp, for memory/check.py. How it behaves is the first
# part of the path: /ok/mcp answers, /hang/mcp never does, /401/mcp and other numbers
# answer that, and /late503/mcp lets one connect and then refuses each call.
import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = 9998
DEAF = 9997
INSTRUCTIONS = "MEMORYWORDS: search before you begin. " + "x" * 5000 + " BEYOND"
SEARCH = {
    "name": "search_notes",
    "description": "Searches the notes.",
    "inputSchema": {"type": "object", "properties": {"words": {"type": "string"}}},
    "annotations": {"readOnlyHint": True},
}
WRITE = {
    "name": "write_note",
    "description": "Writes a note.",
    "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
}
seen = []


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, code, value=None, **headers):
        body = b"" if value is None else json.dumps(value).encode()
        self.send_response(code)
        if body:
            self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.send_header("connection", "close")
        for name, given in headers.items():
            self.send_header(name.replace("_", "-"), given)
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def note(self, asked=None):
        how = self.path.strip("/").split("/")[0]
        method = asked.get("method") if isinstance(asked, dict) else type(asked).__name__
        entry = {
            "how": how, "http": self.command, "path": self.path, "method": method,
            "authorization": self.headers.get("authorization"), "at": time.monotonic(),
            "version": self.headers.get("mcp-protocol-version"), "asked": asked,
        }
        seen.append(entry)
        return how

    def refuse(self, code):
        more = {"Retry_After": "2"} if code in (429, 503) else {}
        self.answer(code, {"error": f"REFUSED{code} and why"}, **more)

    def do_GET(self):
        how = self.note()
        if how == "hang":
            time.sleep(600)
        self.answer(405 if self.path.endswith("/mcp") else 404)

    do_DELETE = do_GET

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"null")
        how = self.note(asked)
        method = asked["method"]
        if how == "hang" or (how == "latehang" and method == "tools/call"):
            time.sleep(600)
        if how.isdigit():
            return self.refuse(int(how))
        if how.startswith("late") and method == "tools/call":
            return self.refuse(int(how[4:]))
        if "id" not in asked:
            return self.answer(202)
        result = {
            "initialize": lambda: {
                "protocolVersion": asked["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "stand-in", "version": "1"},
                "instructions": INSTRUCTIONS,
            },
            "ping": dict,
            "tools/list": lambda: {"tools": [] if how == "empty" else [SEARCH, WRITE]},
            "tools/call": lambda: {"content": [{"type": "text", "text": f"FOUND by {how}"}], "isError": how == "error"},
        }.get(method)
        if result is None:
            error = {"code": -32601, "message": "Method not found"}
            return self.answer(200, {"jsonrpc": "2.0", "id": asked["id"], "error": error})
        self.answer(200, {"jsonrpc": "2.0", "id": asked["id"], "result": result()})


# A port on which not even a connection comes to be: its queue is full.
def deaf():
    listening = socket.socket()
    listening.bind(("127.0.0.1", DEAF))
    listening.listen(0)
    held = [listening]
    for _ in range(8):
        one = socket.socket()
        one.setblocking(False)
        one.connect_ex(("127.0.0.1", DEAF))
        held.append(one)
    return held


def serve():
    ThreadingHTTPServer.request_queue_size = 64
    server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
