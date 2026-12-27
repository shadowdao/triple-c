# Opens terminals of Claude as the service does, brings each into another state,
# and compares what look.sh says of it. See run.sh.
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import api

HERE = Path(__file__).parent
REPORTS = Path("/dev/shm/triple-c-reports")
HOOK = (HERE / "hook.sh").read_text()
LOOK = (HERE / "look.sh").read_text()
IN_USE = (HERE / "in_use.sh").read_text()
SAID = (HERE / "said.sh").read_text()
EVENTS = ("UserPromptSubmit", "Stop", "StopFailure", "Interrupt")
MOST = 30
failures = 0


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, stdin=subprocess.DEVNULL, **more)


def terminal(number):
    return f"{number:08x}-1111-4111-8111-111111111111"


def tmux(number, *command):
    return run("tmux", "-L", f"triple-c-{terminal(number)}", *command).stdout


def settings(number, length=1000):
    command = HOOK.replace("TERMINAL", terminal(number)).replace("LENGTH", str(length))
    command = command.replace("ANSWER", "15000").rstrip("\n")
    hooks = [{"hooks": [{"type": "command", "command": command, "timeout": 2}]}]
    return {"hooks": dict.fromkeys(EVENTS, hooks)}


def begin(number, given=None, **environment):
    env = {
        **os.environ,
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api.PORT}",
        "ANTHROPIC_AUTH_TOKEN": "fake",
        "TERM": "xterm-256color",
        **environment,
    }
    tmux_command = ["tmux", "-L", f"triple-c-{terminal(number)}", "-f", "/etc/triple-c/tmux.conf"]
    new = ["new-session", "-d", "-x", "120", "-y", "40", "-s", "claude", "--"]
    # In a shell first, as the service does it.
    inner = ["bash", "-c", 'exec claude "$@"\n', "claude", "--permission-mode", "default"]
    given = ["--settings", json.dumps(settings(number) if given is None else given)]
    name = [";", "set-option", "-q", "@triple_c_name", f"name {number}"]
    done = run(*tmux_command, *new, *inner, *given, *name, env=env, cwd="/tmp/try/work")
    assert done.returncode == 0, done.stderr


def keys(number, *wanted):
    tmux(number, "send-keys", *wanted)


# A question takes no key in its first moment.
def allow(number):
    time.sleep(2)
    keys(number, "Enter")


def say(number, text):
    keys(number, "-l", text)
    time.sleep(0.5)
    keys(number, "Enter")


# What a look says: of each terminal how its process is, its state and what it
# waits for, and the event, kind and message of its hook.
def look(messages="as before", **more):
    done = run("timeout", "-k", "1", "6", "sh", "-c", LOOK, "triple-c-look", messages, **more)
    assert done.returncode == 0 and done.stderr == "", done
    found, processes, code = {}, {}, None
    for line in done.stdout.splitlines():
        kind, *parts = line.split("\t")
        if kind in ("Q", "L"):
            found[parts[0]] = {"how": "stuck"}
        elif kind == "P":
            found.setdefault(parts[0], {"how": parts[2], "name": parts[5]})
            processes[int(parts[1])] = parts[0]
        elif kind == "A":
            code = int(parts[0])
            for one in json.loads(parts[1]) if code == 0 else []:
                state = {"status": one["status"], "waits": one["waitingFor"]}
                found[processes[one["pid"]]].update(state)
        elif kind == "W":
            for one in json.loads(parts[0]):
                found[processes[one["pid"]]]["since"] = one["at"]
        elif kind == "R":
            for one in json.loads(parts[0]):
                state = {"event": one["event"], "kind": one["kind"], "message": one["message"]}
                found[one["id"]].update(state)
    return found, code


# The whole of its last answer, or None.
def answer(number):
    done = run("sh", "-c", SAID, "triple-c-said", terminal(number))
    return done.stdout if done.returncode == 0 else None


# Waits until all that is so of the terminal.
def expect(what, number, **wanted):
    global failures
    end = time.monotonic() + MOST
    while True:
        found = look()[0].get(terminal(number), {})
        if all(found.get(name) == value for name, value in wanted.items()):
            print(f"ok      {what}", flush=True)
            return
        if time.monotonic() > end:
            break
        time.sleep(0.5)
    failures += 1
    print(f"FAILED  {what}: {str(found)[:300]}\n{tmux(number, 'capture-pane', '-p').strip()[-1500:]}", flush=True)


def is_true(what, value):
    global failures
    failures += not value
    print(f"{'ok     ' if value else 'FAILED '} {what}", flush=True)


def main():
    work = HERE / "work"
    work.mkdir()
    trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    state = {"hasCompletedOnboarding": True, "theme": "dark", "projects": {str(work): trusted}}
    (Path.home() / ".claude.json").write_text(json.dumps(state))
    # Of the user, which has to run all the same.
    own = {"type": "command", "command": "cat > /dev/null; echo >> /tmp/try/own"}
    (Path.home() / ".claude").mkdir(exist_ok=True)
    (Path.home() / ".claude/settings.json").write_text(json.dumps({"hooks": {"Stop": [{"hooks": [own]}]}}))
    threading.Thread(target=api.serve, daemon=True).start()
    print(run("claude", "--version").stdout.strip(), flush=True)

    is_true("without a terminal there is nothing", look() == ({}, None))
    for number in [*range(1, 9), 12]:
        begin(number)
    begin(9, settings(9, 0))
    begin(10, CLAUDE_CONFIG_DIR="/tmp/try/elsewhere")
    begin(11, {"disableAllHooks": True, **settings(11)})
    for number in [*range(1, 10), 11, 12]:
        expect(f"{number} is ready", number, status="idle", how="there", name=f"name {number}")
    expect("one with its things elsewhere is not found", 10, how="elsewhere")

    # Until a look has said that answers may be read aloud, none is kept. The first hook has
    # made the folder in which that is noted.
    say(1, "DO:code")
    expect("it is done before anybody may hear it", 1, status="idle", event="Stop", message=api.CODE.strip())
    is_true("so there is no whole answer", answer(1) is None and list(REPORTS.glob("*.said")) == [])
    look("aloud")
    say(1, "DO:code")
    expect("it is done, and says what", 1, status="idle", event="Stop", message=api.CODE.strip())
    is_true("a hook of the user's own runs too", (HERE / "own").exists())
    is_true("the whole answer is there", (answer(1) or "").strip() == api.CODE.strip())
    is_true("which only the user reads", (REPORTS / f"{terminal(1)}.said").stat().st_mode & 0o777 == 0o600)
    is_true("only the user reads the report", (REPORTS / terminal(1)).stat().st_mode & 0o777 == 0o600)
    say(2, "DO:error:400")
    expect("it failed, without the server's words", 2, status="idle", event="StopFailure", message=None)
    say(3, "DO:bash:touch_/tmp/try/asked")
    expect("it asks for a permission", 3, status="waiting", waits="permission prompt")
    allow(3)
    expect("and is done when it has it", 3, status="idle", event="Stop")
    say(4, "DO:agent")
    expect("an agent of its own asks, after it stopped itself", 4, status="waiting", waits="permission prompt")
    # One question right after another, between two looks.
    say(12, "DO:bash:touch_/tmp/try/first")
    expect("another asks", 12, status="waiting", waits="permission prompt")
    first = look()[0][terminal(12)]["since"]
    is_true("it is said since when", abs(time.time() * 1000 - first) < 60_000)
    time.sleep(1.1)
    is_true("which stays the same", look()[0][terminal(12)]["since"] == first)
    allow(12)
    say(12, "DO:bash:touch_/tmp/try/second")
    expect("and asks again", 12, status="waiting", waits="permission prompt")
    is_true("which is seen", look()[0][terminal(12)]["since"] > first)
    say(5, "DO:slow:60")
    expect("it works", 5, status="busy", event="UserPromptSubmit")
    time.sleep(1)
    keys(5, "Escape")
    expect("it is interrupted", 5, status="idle", event="Interrupt")
    say(6, "DO:background:sleep_20")
    expect("work in the background is work too", 6, status="busy", event="Stop")
    expect("until it is over", 6, status="idle")
    say(7, "DO:long")
    expect("a long message is cut", 7, event="Stop", message="x" * 1000)
    is_true("and the answer is not", (answer(7) or "").strip() == "x" * 15000)
    say(8, "/model")
    expect("a menu that somebody opened is no question", 8, status="waiting", waits="dialog open")
    say(9, "hello")
    expect("without messages there is none", 9, status="idle", event="Stop", message="")
    is_true("nor an answer", answer(9) is None and not (REPORTS / f"{terminal(9)}.said").exists())
    say(11, "DO:slow:5")
    expect("without hooks the state is still there", 11, status="busy", event=None)

    server = tmux(9, "display-message", "-p", "#{pid}").strip()
    run("kill", "-STOP", server)
    expect("a tmux that hangs is told of", 9, how="stuck")
    expect("and holds up no other", 1, status="idle", event="Stop")
    run("kill", "-CONT", server)
    tmux(1, "kill-server")
    is_true("one that ended is gone", terminal(1) not in look()[0])
    is_true("and its report too", not (REPORTS / terminal(1)).exists())
    is_true("and its answer", not (REPORTS / f"{terminal(1)}.said").exists())

    # Whatever keeps tmux from answering, nothing ends by that.
    slow = HERE / "slow"
    slow.mkdir()
    (slow / "tmux").write_text("#!/bin/sh\nexec sleep 3\n")
    (slow / "tmux").chmod(0o755)
    paths = {**os.environ, "PATH": f"{slow}:{os.environ['PATH']}"}
    found = look(env=paths)[0]
    is_true("with a slow tmux all are still there", all(found[terminal(n)]["how"] == "stuck" for n in range(2, 13)))
    is_true("and their reports", all((REPORTS / terminal(n)).exists() for n in (2, 3, 7, 9)))

    # What an update takes for Claude Code, whatever that calls itself.
    panes = [line.split("\t") for line in run("sh", "-c", IN_USE).stdout.splitlines() if line.startswith("T")]
    is_true(f"Claude Code is in front {panes}", panes and all(pane[4] == "claude" for pane in panes))

    # Messages are turned off while it is open.
    look("off")
    is_true("no answer is left", list(REPORTS.glob("*.said")) == [])
    written = "".join(one.read_text() for one in REPORTS.iterdir() if one.name not in ("off", "aloud"))
    is_true("what was written before is gone", "message" in written and "links checked" not in written)
    is_true("and the reports are only the user's", all(one.stat().st_mode & 0o777 == 0o600 for one in REPORTS.iterdir()))
    say(3, "hello")
    expect("what says nothing any more is still done", 3, status="idle", event="Stop", message="")
    is_true("and nothing is written down", json.loads((REPORTS / terminal(3)).read_text())["message"] == "")
    look("on")
    is_true("no answer is asked for", not (REPORTS / "aloud").exists())
    say(3, "hello")
    expect("until it may again", 3, status="idle", event="Stop", message="All links checked, 3 fixed.")
    is_true("but no whole answer is kept", list(REPORTS.glob("*.said")) == [])

    # Somebody else has made the folder: nobody writes there, and all else is told.
    others = Path(f"{REPORTS}-of-others")
    for made, folder in (("mkdir -m 777 {0}", REPORTS), ("mkdir -m 777 {1}; ln -s {1} {0}", others)):
        run("sudo", "rm", "-rf", str(REPORTS), str(others))
        run("sudo", "-u", "nobody", "sh", "-c", made.format(REPORTS, others))
        say(3, "hello")
        time.sleep(4)
        is_true("a folder of somebody else is not used", list(folder.iterdir()) == [])
        found = look("off")[0]
        is_true("nor by a look, which tells the rest", found[terminal(3)]["how"] == "there")
        is_true("and leaves nothing there", list(folder.iterdir()) == [])
    run("sudo", "rm", "-rf", str(REPORTS), str(others))
    say(3, "hello")
    expect("without it all is as before", 3, status="idle", event="Stop", message="All links checked, 3 fixed.")

    mark = HERE / "mark"
    mark.touch()
    time.sleep(1.1)
    began = time.monotonic()
    for _ in range(5):
        look()
    print(f"        a look takes {(time.monotonic() - began) * 200:.0f} ms")
    reports = run("find", "/dev/shm", "-newer", str(mark), "-type", "f").stdout
    is_true(f"a look writes nothing {reports}", reports == "")
    for number in range(2, 13):
        tmux(number, "kill-server")
    sys.exit(failures > 0)


main()
