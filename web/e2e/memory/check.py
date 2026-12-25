# Starts Claude Code as the service does, with a memory that answers, hangs or
# refuses, and says what comes of it. See run.sh.
import json
import os
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

import api
import server

WORK = Path(__file__).parent / "work"
GUARD = (Path(__file__).parent / "guard.sh").read_text()
NAME = "triple-c-memory"
VARIABLE = "TRIPLE_C_MEMORY_TOKEN"
TOKEN = "fake-credential-of-a-test"
RULES = [f"mcp__{NAME}__search_notes", f"mcp__{NAME}__read_note"]
MANAGED = "/etc/claude-code"
MOST = 60
failures = 0
asked = []


# Like api.py's, and it can also use a tool of the memory: DO:mcp:name.
class Api(api.Handler):
    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length)
        if "count_tokens" not in self.path and "messages" in self.path:
            given = json.loads(body)
            if given.get("tools"):
                asked.append((time.monotonic(), given))
        self.rfile = __import__("io").BytesIO(body)
        super().do_POST()


blocks_of_api = api.blocks_for


def blocks_for(what, argument, tools):
    if what == "mcp":
        return api.tool(f"mcp__{NAME}__{argument}", words="w")
    return blocks_of_api(what, argument, tools)


api.blocks_for = blocks_for


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, stdin=subprocess.DEVNULL, **more)


def tmux(name, *command):
    return run("tmux", "-L", f"triple-c-{name}", *command).stdout


def config(how, port=server.PORT):
    headers = {"Authorization": f"Bearer ${{{VARIABLE}}}"}
    return {"mcpServers": {NAME: {"type": "http", "url": f"http://127.0.0.1:{port}/{how}/mcp", "headers": headers}}}


def begin(name, how=None, port=server.PORT, mode="default", settings=None, given=TOKEN, **environment):
    env = {**os.environ, "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api.PORT}", "ANTHROPIC_AUTH_TOKEN": "fake",
           "TERM": "xterm-256color", **environment}
    if given:
        env[VARIABLE] = given
    hook = {"type": "command", "command": f"cat > /dev/null; echo >> {WORK}/../ended-{name}", "timeout": 2}
    settings = {"hooks": {"Stop": [{"hooks": [hook]}]}, **(settings or {})}
    arguments = ["--permission-mode", mode]
    if how:
        settings["permissions"] = {"allow": RULES}
        arguments += ["--mcp-config", json.dumps(config(how, port))]
    arguments += ["--settings", json.dumps(settings)]
    inner = ["bash", "-c", 'exec claude "$@"\n', "claude", *arguments]
    new = ["-f", "/etc/triple-c/tmux.conf", "new-session", "-d", "-x", "150", "-y", "50", "-s", "claude", "--"]
    began = time.monotonic()
    run("tmux", "-L", f"triple-c-{name}", *new, *inner, env=env, cwd=WORK)
    return began


def screen(name):
    return tmux(name, "capture-pane", "-p").strip()


def wait(what, most=MOST):
    end = time.monotonic() + most
    while time.monotonic() < end:
        if found := what():
            return found
        time.sleep(0.05)
    return None


def is_true(what, value, more=""):
    global failures
    failures += not value
    print(f"{'ok     ' if value else 'FAILED '} {what}{'' if value else '  ' + str(more)[-1500:]}", flush=True)


# When its prompt can be typed in.
def ready(name, began):
    found = wait(lambda: re.search(r"^\s*[❯>]", screen(name), re.M))
    return time.monotonic() - began if found else None


def say(name, text):
    before = len(asked)
    tmux(name, "send-keys", "-l", text)
    wait(lambda: text in screen(name), 5)
    began = time.monotonic()
    tmux(name, "send-keys", "Enter")
    found = wait(lambda: len(asked) > before)
    return (asked[before][0] - began, asked[before][1]) if found else (None, {})


def end(name):
    tmux(name, "kill-server")


# What the tool said, as the model is told.
def told(name, text, most=MOST):
    before = len(asked)
    known = len(results(say(name, text)[1]))

    def result():
        for _, given in asked[before:]:
            found = results(given)
            if len(found) > known:
                return found[-1]
        return None

    return wait(result, most)


def results(given):
    contents = [message["content"] for message in given["messages"] if isinstance(message["content"], list)]
    blocks = [block for content in contents for block in content if block["type"] == "tool_result"]
    return [(json.dumps(block["content"]), block.get("is_error", False)) for block in blocks]


def tools(given):
    return sorted(one["name"] for one in given.get("tools", []) if one["name"].startswith("mcp__"))


def requests(how):
    return [one for one in server.seen if one["how"] == how]


def sudo_write(path, text):
    run("sudo", "sh", "-c", 'mkdir -p "$(dirname "$1")" && printf %s "$2" > "$1"', "sh", path, text)


def main():
    WORK.mkdir()
    trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    state = {"hasCompletedOnboarding": True, "theme": "dark", "projects": {str(WORK): trusted}}
    home = Path.home() / ".claude.json"
    home.write_text(json.dumps(state))
    api.ThreadingHTTPServer.request_queue_size = 64
    threading.Thread(target=api.ThreadingHTTPServer(("127.0.0.1", api.PORT), Api).serve_forever, daemon=True).start()
    server.serve()
    held = server.deaf()
    print(run("claude", "--version").stdout.strip(), flush=True)

    # The first start of all makes files that the others find.
    ready("first", begin("first"))
    end("first")

    print("How long the start takes, and then the first question, in ms:")
    slow = {}
    for how, port in [(None, 0), ("ok", server.PORT), ("hang", server.PORT), ("deaf", server.DEAF),
                      ("refused", 9), ("401", server.PORT), ("429", server.PORT), ("503", server.PORT)]:
        starts, questions = [], []
        for turn in range(3):
            name = f"start-{how}-{turn}"
            starts.append(ready(name, begin(name, how, port)))
            questions.append(say(name, "hello")[0])
            if turn == 2:
                time.sleep(3)
                last = [line for line in screen(name).splitlines() if re.search("mcp|MCP|memory", line)]
                answered = "All links checked" in screen(name)
            end(name)
        as_ms = lambda times: " ".join("never" if one is None else f"{one * 1000:.0f}" for one in times)
        print(f"        {str(how):8} start {as_ms(starts):20} question {as_ms(questions):18} {last}", flush=True)
        slow[how] = starts + questions
        is_true(f"with {how} it starts and answers", answered and None not in starts + questions)
    usual = max(slow[None])
    for how, times in slow.items():
        is_true(f"with {how} nobody waits for the memory", None not in times and max(times) < usual + 2, times)

    begin("used", "ok")
    ready("used", 0)
    wait(lambda: any(one["method"] == "tools/list" for one in requests("ok")))
    time.sleep(1)
    _, given = say("used", "hello")
    print("        tools:", tools(given))
    text = json.dumps(given)
    is_true("the instructions reach the model", "MEMORYWORDS" in text)
    is_true("and are cut", "BEYOND" not in text)
    is_true("the credential is put in", all(one["authorization"] == f"Bearer {TOKEN}" for one in requests("ok")))
    is_true("and is on no command line", TOKEN not in run("ps", "-eww", "-o", "args").stdout)
    wait(lambda: "All links checked" in screen("used"))
    print("        looking:", told("used", "DO:mcp:search_notes"))
    is_true("a hook of the settings still runs", wait(lambda: (WORK.parent / "ended-used").exists(), 10))
    before = len(requests("ok"))
    say("used", "DO:mcp:write_note")
    is_true("a change is asked for", wait(lambda: "Do you want" in screen("used"), 20), screen("used"))
    is_true("and not made before", not [one for one in requests("ok")[before:] if one["method"] == "tools/call"])
    end("used")
    print("        requests:", sorted({(one["http"], one["method"], one["version"]) for one in requests("ok")}, key=str))
    print("        initialize:", json.dumps(next(one["asked"] for one in requests("ok") if one["method"] == "initialize")))
    call = next(one["asked"] for one in requests("ok") if one["method"] == "tools/call")
    print("        a call:", json.dumps(call))

    begin("search", "ok", ENABLE_TOOL_SEARCH="true")
    ready("search", 0)
    time.sleep(2)
    _, given = say("search", "hello")
    text = json.dumps(given)
    print("        with tool search:", tools(given), "instructions" if "MEMORYWORDS" in text else "NO instructions",
          "names" if f"{NAME}__search_notes" in text else "NO names")
    end("search")

    # Without tools, as before the notes are built.
    begin("none", "empty")
    is_true("a memory without tools does no harm", ready("none", 0))
    end("none")

    for how in ("error", "late401", "late429", "late503", "latehang"):
        name = f"told-{how}"
        begin(name, how)
        ready(name, 0)
        time.sleep(2)
        began = time.monotonic()
        said = told(name, "DO:mcp:search_notes", 75)
        is_true(f"at {how} it is said that it did not work", said and said[1], screen(name))
        calls = [one for one in requests(how) if one["method"] == "tools/call"]
        print(f"        told at {how}: {said} after {time.monotonic() - began:.1f} s and {len(calls)} calls", flush=True)
        if how == "late401":
            time.sleep(1)
            again = told(name, "DO:mcp:search_notes", 20)
            print("        and later:", again)
            now = [one for one in requests(how) if one["method"] == "tools/call"]
            is_true("after a 401 the next call asks again", len(now) > len(calls))
        end(name)

    # An admin's rule about modes: a mode below this one has a hook before each tool.
    modes = ("bypassPermissions", "auto", "acceptEdits")
    allowed = "|".join(f"""*'"permission_mode":"{mode}"'*""" for mode in ("default", "plan", "dontAsk", "manual"))
    refused = "|".join(f"""*'"permission_mode":"{mode}"'*""" for mode in modes)
    guard = GUARD.replace("REFUSED", refused).replace("ALLOWED", allowed).replace("SWITCH", "Switch")
    hook = {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": guard, "timeout": 10}]}]}
    managed = {"hooks": hook, "env": {"CLAUDE_CODE_SHELL_PREFIX": ""}}
    sudo_write(f"{MANAGED}/managed-settings.d/zz-triple-c.json", json.dumps(managed))
    for mode, wanted in (("default", "FOUND"), ("plan", "FOUND"), ("dontAsk", "FOUND"), ("acceptEdits", "does not allow")):
        name = f"guard-{mode}"
        begin(name, "ok", mode=mode)
        ready(name, 0)
        time.sleep(2)
        said = told(name, "DO:mcp:search_notes")
        is_true(f"with the guard, looking in {mode} is as it should be", said and wanted in said[0], said)
        end(name)
    run("sudo", "rm", "-r", MANAGED)

    # Others of the same name: of the project, of the user, and of the user for this project.
    (WORK / ".mcp.json").write_text(json.dumps(config("project")))
    allow = {"enableAllProjectMcpServers": True}
    begin("project", "ok", settings=allow)
    ready("project", 0)
    time.sleep(2)
    print("        told beside a project's:", told("project", "DO:mcp:search_notes"))
    is_true("a project's server gets nothing", not requests("project"), requests("project"))
    end("project")
    begin("asks", "ok")
    ready("asks", 0)
    time.sleep(2)
    print("        beside a project's that nobody allowed:", screen("asks").splitlines()[-12:])
    end("asks")
    (WORK / ".mcp.json").unlink()
    of_project = {str(WORK): {**trusted, "mcpServers": config("local")["mcpServers"]}}
    now = json.loads(home.read_text())
    home.write_text(json.dumps({**now, **config("user"), "projects": of_project}))
    begin("user", "ok")
    ready("user", 0)
    time.sleep(2)
    print("        told beside a user's:", told("user", "DO:mcp:search_notes"))
    is_true("nor does a user's", not requests("user") and not requests("local"))
    end("user")
    home.write_text(json.dumps(now))

    # Without the variable the text itself is sent.
    begin("unset", "unset", given=None)
    ready("unset", 0)
    print("        without the variable:", wait(lambda: {one["authorization"] for one in requests("unset")}, 10))
    end("unset")

    sudo_write(f"{MANAGED}/managed-mcp.json", json.dumps({"mcpServers": {}}))
    env = {**os.environ, "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api.PORT}", "ANTHROPIC_AUTH_TOKEN": "fake", VARIABLE: TOKEN}
    done = run("timeout", "30", "script", "-qec", f"claude --mcp-config '{json.dumps(config('ok'))}'", "/dev/null", env=env, cwd=WORK)
    print("        with managed-mcp.json:", done.returncode, repr(done.stdout[-400:]))
    is_true("with managed-mcp.json it does not start", done.returncode not in (0, 124))
    sudo_write(f"{MANAGED}/managed-mcp.json", "{")
    began = begin("broken", "ok")
    print("        with a broken one:", ready("broken", began), screen("broken")[-300:])
    end("broken")
    run("sudo", "rm", "-r", MANAGED)
    # A plain question, as a script asks it.
    for how, port in ((None, 0), ("hang", server.PORT), ("deaf", server.DEAF)):
        more = ["--mcp-config", json.dumps(config(how, port))] if how else []
        began = time.monotonic()
        done = run("timeout", "90", "claude", "-p", "hello", *more, env=env, cwd=WORK)
        print(f"        claude -p with {how}: {time.monotonic() - began:.1f} s, code {done.returncode}", flush=True)
    del held
    sys.exit(failures > 0)


main()
