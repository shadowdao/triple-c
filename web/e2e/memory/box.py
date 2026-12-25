# What service.py has done in the container of a system: it stands in for the API of
# Claude, passes the service on at 127.0.0.1, asks the service and uses a terminal.
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import api

HERE = Path(__file__).parent
ASKED = HERE / "asked"
SERVICE = 8080
NAME = "triple-c-memory"


# A prompt can use a tool of the memory: DO:mcp:name:{"json":"without_spaces"}.
class Api(api.Handler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        if "count_tokens" not in self.path and "messages" in self.path and json.loads(body).get("tools"):
            now = ASKED / f"{time.monotonic_ns()}"
            now.with_suffix(".new").write_bytes(body)
            now.with_suffix(".new").rename(now)
        self.rfile = __import__("io").BytesIO(body)
        super().do_POST()


of_api = api.blocks_for


def blocks_for(what, argument, tools):
    if what == "mcp":
        name, _, given = argument.partition(":")
        return api.tool(f"mcp__{NAME}__{name}", **json.loads(given or "{}"))
    return of_api(what, argument, tools)


def pass_on(near, host):
    def copy(one, other):
        try:
            while piece := one.recv(65536):
                other.sendall(piece)
        except OSError:
            pass
        for end in (one, other):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    try:
        far = socket.create_connection((host, SERVICE), 5)
    except OSError:
        near.close()
        return
    far.settimeout(None)
    threading.Thread(target=copy, args=(far, near), daemon=True).start()
    copy(near, far)


def serve(host):
    ASKED.mkdir(exist_ok=True)
    api.blocks_for = blocks_for
    api.ThreadingHTTPServer.request_queue_size = 64
    threading.Thread(target=api.ThreadingHTTPServer(("127.0.0.1", api.PORT), Api).serve_forever, daemon=True).start()
    listener = socket.create_server(("127.0.0.1", SERVICE), backlog=64)
    while True:
        near, _ = listener.accept()
        threading.Thread(target=pass_on, args=(near, host), daemon=True).start()


def ask(method, path, body=None):
    origin = f"http://127.0.0.1:{SERVICE}"
    session = (HERE / "session").read_text()
    headers = {"Origin": origin, "Cookie": f"tcw={session}", "Content-Type": "application/json"}
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(origin + path, data, headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=90) as reply:
            text = reply.read()
            return reply.status, json.loads(text) if text else None
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def tmux(terminal, *command):
    done = subprocess.run(["tmux", "-L", f"triple-c-{terminal}", *command], capture_output=True, text=True)
    return done.stdout


def screen(terminal):
    return tmux(terminal, "capture-pane", "-p").strip()


def wait(what, most=90):
    end = time.monotonic() + most
    while time.monotonic() < end:
        if found := what():
            return found
        time.sleep(0.02)
    return None


# How long it takes until the service has answered, until `claude` runs, which is after
# its update, and from there until one can type.
def open_terminal(system):
    began = time.monotonic()
    code, opened = ask("POST", f"/api/systems/{system}/terminals", {"kind": "claude", "name": "work"})
    answered = time.monotonic()
    if code != 201:
        return {"code": code, "error": opened}
    terminal = opened["id"]
    runs = wait(lambda: tmux(terminal, "display-message", "-p", "#{pane_current_command}").strip() not in ("bash", "timeout", ""))
    started = time.monotonic()
    ready = wait(lambda: re.search(r"^\s*[❯>]", screen(terminal), re.M))
    ms = lambda one, other: round((other - one) * 1000)
    times = {"answer": ms(began, answered), "start": ms(started, time.monotonic()) if runs and ready else None}
    return {**opened, "times": times, "screen": None if ready else screen(terminal)}


def results(given):
    contents = [message["content"] for message in given["messages"] if isinstance(message["content"], list)]
    blocks = [block for content in contents for block in content if block["type"] == "tool_result"]
    return [[json.dumps(block["content"]), block.get("is_error", False)] for block in blocks]


# Types this. Gives how long its Claude needed to ask the API, the whole of what it sent,
# and what the last tool of the memory said to that, if one is used.
def say(terminal, text):
    before = {one.name for one in ASKED.iterdir()}
    new = lambda: sorted(one for one in ASKED.iterdir() if one.name not in before and not one.suffix)
    tmux(terminal, "send-keys", "-l", text)
    wait(lambda: text[-12:] in screen(terminal).replace("\n", ""), 3)
    began = time.monotonic_ns()
    tmux(terminal, "send-keys", "Enter")
    if not wait(new):
        return {"screen": screen(terminal)}
    first = new()[0]
    known = len(results(json.loads(first.read_text())))
    said = {"ms": round((int(first.name) - began) / 1e6), "told": None, "asks": False}
    if "DO:mcp" not in text:
        said["sent"] = first.read_text()
        wait(lambda: "All links checked" in screen(terminal), 20)
        return said

    def told():
        for one in new():
            found = results(json.loads(one.read_text()))
            if len(found) > known:
                return found[-1]
        return "Do you want" in screen(terminal) and "asks"

    found = wait(told)
    if found == "asks":
        said["asks"] = True
    else:
        said["told"] = found
    said["took"] = round((time.monotonic_ns() - began) / 1e6)
    return said


# Says yes to a question, and gives what the tool said then.
def yes(terminal):
    before = {one.name for one in ASKED.iterdir()}

    def told():
        for one in sorted(ASKED.iterdir()):
            if one.name not in before and not one.suffix and (found := results(json.loads(one.read_text()))):
                return found[-1]

    # One that comes right after the question is not taken for an answer to it.
    for _ in range(10):
        if "Do you want" in screen(terminal):
            tmux(terminal, "send-keys", "Enter")
        if found := wait(told, 2):
            return {"told": found}
    return {"told": None, "screen": screen(terminal)}


# The credential of a terminal, from the environment of its `claude`, and where else on the
# system it can be read.
def credential(terminal):
    pid = tmux(terminal, "display-message", "-p", "#{pane_pid}").strip()
    env = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
    held = [one.split(b"=", 1)[1].decode() for one in env if one.startswith(b"TRIPLE_C_MEMORY_TOKEN=")]
    if not held:
        return {"credential": None}
    seen = [path for path in Path("/proc").glob("[0-9]*/cmdline") if held[0].encode() in (path.read_bytes() if path.exists() else b"")]
    # Only here: what is looked for is in no argument.
    found = subprocess.run(["grep", "-rlsF", "--exclude-dir=asked", "-f", "/dev/stdin", str(Path.home()), "/tmp", "/dev/shm", "/workspace"],
                           input=held[0], capture_output=True, text=True).stdout.split()
    return {"credential": held[0], "in_arguments": len(seen), "in_files": found, "tmux": tmux(terminal, "show-options", "-A").count(held[0])}


def call(credential):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"}).encode()
    headers = {"Authorization": f"Bearer {credential}", "Content-Type": "application/json"}
    request = urllib.request.Request(f"http://127.0.0.1:{SERVICE}/mcp", body, headers)
    try:
        return {"code": urllib.request.urlopen(request, timeout=20).status}
    except urllib.error.HTTPError as error:
        return {"code": error.code}


if __name__ == "__main__":
    does = {"ask": ask, "open": open_terminal, "say": say, "yes": yes, "credential": credential, "call": call,
            "screen": screen, "serve": serve}
    print(json.dumps(does[sys.argv[1]](*json.loads(sys.stdin.read()))))
