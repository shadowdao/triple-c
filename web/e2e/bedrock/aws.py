# Stands in for this service, for Bedrock, for the API of Claude, and for every place that
# somebody else's settings could name. It notes who was asked, and who signed.
import base64
import json
import re
import ssl
import struct
import sys
import threading
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SERVICE = "tcw.example.com"
BEDROCK = ["bedrock-runtime.eu-central-1.amazonaws.com", "bedrock.eu-central-1.amazonaws.com"]
CLAUDE = "api.anthropic.com"
OTHER = "llm.example.com"
ELSEWHERE = ["elsewhere.example.com", "bedrock-runtime.us-east-1.amazonaws.com", "bedrock.us-east-1.amazonaws.com",
             "bedrock-mantle.eu-central-1.api.aws", "sts.amazonaws.com", "sts.eu-central-1.amazonaws.com",
             "sts.us-east-1.amazonaws.com", "portal.sso.us-east-1.amazonaws.com", "oidc.us-east-1.amazonaws.com"]
NAMES = [SERVICE, *BEDROCK, CLAUDE, OTHER, *ELSEWHERE]
CONTROL = 9000
PROOF = "Bearer tcwb_PROOF"
OURS = {"AccessKeyId": "ASIAFAKEOURS", "SecretAccessKey": "ours/fake", "Token": "t", "SessionToken": "t",
        "Expiration": "2099-01-01T00:00:00Z"}

lock = threading.Lock()
answers = "200"
seen = []


def words(text):
    usage = {"input_tokens": 1, "output_tokens": 1}
    message = {"id": "m", "type": "message", "role": "assistant", "model": "x", "content": [], "stop_reason": None,
               "usage": usage}
    return [
        {"type": "message_start", "message": message},
        {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
        {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}},
        {"type": "content_block_stop", "index": 0},
        {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}},
        {"type": "message_stop"},
    ]


# As AWS frames a stream.
def frame(event):
    body = json.dumps({"bytes": base64.b64encode(json.dumps(event).encode()).decode()}).encode()
    head = b""
    for name, value in ((":event-type", "chunk"), (":content-type", "application/json"), (":message-type", "event")):
        head += bytes([len(name)]) + name.encode() + b"\x07" + struct.pack(">H", len(value)) + value.encode()
    begin = struct.pack(">II", 16 + len(head) + len(body), len(head))
    whole = begin + struct.pack(">I", zlib.crc32(begin)) + head + body
    return whole + struct.pack(">I", zlib.crc32(whole))


# Whose credentials came with a request.
def whose(headers):
    given = headers.get("authorization", "")
    if signed := re.search(r"Credential=([^/]+)/", given):
        return signed[1]
    return given or headers.get("x-api-key") or "nobody"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def say(self, status, body, kind="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def answer(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        host = self.headers.get("Host", "").split(":")[0]
        who = whose(self.headers)
        with lock:
            seen.append({"host": host, "path": self.path, "who": who, "has_text": b"SAY-THIS" in body})
            status = int(answers)
        if host == SERVICE:
            if self.path != "/aws-credentials":
                return self.say(404, b"{}")
            if status == 200 and who != PROOF:
                status = 401
            return self.say(status, json.dumps(OURS, separators=(",", ":")).encode() if status == 200 else b"{}")
        if host in BEDROCK:
            if who != OURS["AccessKeyId"]:
                return self.say(403, b'{"message":"The security token included in the request is invalid."}')
            if self.path.endswith("/invoke-with-response-stream"):
                stream = b"".join(map(frame, words("ANSWERED")))
                return self.say(200, stream, "application/vnd.amazon.eventstream")
            return self.say(200, b'{"inferenceProfileSummaries":[]}')
        if host in (CLAUDE, OTHER) and self.path.startswith("/v1/messages") and "count" not in self.path:
            events = [f"event: {one['type']}\ndata: {json.dumps(one)}\n\n" for one in words("ANSWERED")]
            return self.say(200, "".join(events).encode(), "text/event-stream")
        # Elsewhere it is as bad as it gets: somebody has the request.
        return self.say(404, b"{}")

    do_GET = do_POST = do_PUT = do_HEAD = answer


# What comes with ?STATUS the service answers from then on. Says what was asked since.
class Control(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        global answers
        with lock:
            if "?" in self.path:
                answers = self.path.split("?")[1]
            body = json.dumps(seen).encode()
            seen.clear()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(body)


if sys.argv[1:] == ["names"]:
    print(" ".join(NAMES))
elif sys.argv[1:] == ["serve"]:
    server = ThreadingHTTPServer(("127.0.0.1", 443), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/tmp/try/cert.pem", "/tmp/try/key.pem")
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    ThreadingHTTPServer(("127.0.0.1", CONTROL), Control).serve_forever()
