# Stands in for the API of Claude. What it answers follows from what the last
# prompt has in it: DO:what:argument, with _ for a space.
import json
import re
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = 9999
# What Claude got, for each answer: the kind of each part of the last message, and its
# text, or how many bytes a picture has.
got = []
CODE = "# Done\n\n```sh\nrm -rf x\n```\nAll **good**.\n"


def texts(message):
    content = message["content"]
    if isinstance(content, str):
        return content
    return " ".join(block.get("text", "") for block in content if block["type"] == "text")


def parts(messages):
    content = [message for message in messages if message["role"] == "user"][-1]["content"]
    if isinstance(content, str):
        return [("text", content)]
    pictures = {"image": lambda one: len(one["source"].get("data", "")) * 3 // 4}
    return [(one["type"], pictures.get(one["type"], lambda one: one.get("text"))(one)) for one in content]


def tool(name, **given):
    return [{"type": "tool_use", "id": f"toolu_{time.time_ns()}", "name": name, "input": given}]


def blocks_for(what, argument, tools):
    if what == "slow":
        time.sleep(float(argument))
    if what == "long":
        return [{"type": "text", "text": "x" * 300_000}]
    if what == "code":
        return [{"type": "text", "text": CODE}]
    if what in ("bash", "background"):
        given = {"command": argument.replace("_", " "), "description": "d"}
        if what == "background":
            given["run_in_background"] = True
        return tool("Bash", **given)
    if what == "agent":
        name = "Agent" if "Agent" in tools else "Task"
        prompt = "DO:bash:touch_/tmp/try/of-agent"
        return tool(name, description="d", prompt=prompt, subagent_type="general-purpose", run_in_background=True)
    if what == "ask":
        options = [{"label": name, "description": name} for name in ("Red", "Blue")]
        question = {"question": "Which colour?", "header": "Colour", "multiSelect": False, "options": options}
        return tool("AskUserQuestion", questions=[question])
    if what == "plan":
        return tool("ExitPlanMode", plan="1. Do it.")
    return [{"type": "text", "text": "All links checked, 3 fixed."}]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, code, value):
        body = json.dumps(value).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer(200, {})

    do_HEAD = do_GET

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if "count_tokens" in self.path:
            return self.answer(200, {"input_tokens": 5})
        if "messages" not in self.path:
            return self.answer(200, {})
        messages = asked["messages"]
        last = messages[-1]["content"]
        has_result = isinstance(last, list) and any(block["type"] == "tool_result" for block in last)
        said = texts([message for message in messages if message["role"] == "user"][-1])
        tools = [one["name"] for one in asked.get("tools", [])]
        wanted = re.findall(r"DO:(\w+)(?::([^\s<]*))?", said) if tools and not has_result else []
        what, argument = wanted[-1] if wanted else ("", "")
        if tools:
            got.append(parts(messages))
        if what == "error":
            error = {"type": "invalid_request_error", "message": "SERVERWORDS"}
            return self.answer(int(argument), {"type": "error", "error": error})
        blocks = blocks_for(what, argument, tools)
        whole = {
            "id": f"msg_{time.time_ns()}",
            "type": "message",
            "role": "assistant",
            "model": asked["model"],
            "content": blocks,
            "stop_reason": "tool_use" if blocks[-1]["type"] == "tool_use" else "end_turn",
            "stop_sequence": None,
            "usage": {"input_tokens": 5, "output_tokens": 5},
        }
        if not asked.get("stream"):
            return self.answer(200, whole)
        return self.stream(whole, blocks[0])

    def stream(self, whole, block):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        if block["type"] == "text":
            empty = {"type": "text", "text": ""}
            delta = {"type": "text_delta", "text": block["text"]}
        else:
            empty = {**block, "input": {}}
            delta = {"type": "input_json_delta", "partial_json": json.dumps(block["input"])}
        for kind, more in [
            ("message_start", {"message": {**whole, "content": [], "stop_reason": None}}),
            ("content_block_start", {"index": 0, "content_block": empty}),
            ("content_block_delta", {"index": 0, "delta": delta}),
            ("content_block_stop", {"index": 0}),
            ("message_delta", {"delta": {"stop_reason": whole["stop_reason"]}, "usage": {"output_tokens": 5}}),
            ("message_stop", {}),
        ]:
            self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **more})}\n\n".encode())
        self.close_connection = True


def serve():
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
