# Puts messages into terminals of Claude as the service does, and compares what comes
# of it: the answer of say.sh, what Claude got, and that no question was answered. See
# run.sh.
import json
import os
import re
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path

import api

TRY = Path("/tmp/try")
WORK = TRY / "work"
RAN = TRY / "ran"
SAY = (TRY / "say.sh").read_text()
ENDINGS = ("exit", "quit", ":q", ":q!", ":wq", ":wq!")
MOST = 30
failures = 0


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, stdin=subprocess.DEVNULL, **more)


def terminal(name):
    return f"{name}-try"


def tmux(name, *command):
    return run("tmux", "-L", f"triple-c-{terminal(name)}", *command).stdout


def screen(name):
    return tmux(name, "capture-pane", "-p")


def begin(name, columns=120, rows=40, mode="default", settings=None, command=None):
    env = {
        **os.environ,
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api.PORT}",
        "ANTHROPIC_AUTH_TOKEN": "fake",
        "TERM": "xterm-256color",
    }
    # In a shell first, as the service does it.
    claude = ["bash", "-c", 'exec claude "$@"\n', "claude", "--permission-mode", mode]
    inner = command or [*claude, "--settings", json.dumps(settings or {})]
    new = ["new-session", "-d", "-x", str(columns), "-y", str(rows), "-s", "claude", "--", *inner]
    options = ["-L", f"triple-c-{terminal(name)}", "-f", "/etc/triple-c/tmux.conf"]
    done = run("tmux", *options, *new, env=env, cwd=WORK)
    assert done.returncode == 0, done.stderr


def state(name):
    pid = tmux(name, "display-message", "-p", "#{pane_pid}").strip()
    agents = json.loads(run("claude", "agents", "--json").stdout or "[]")
    return next((one.get("status") for one in agents if str(one["pid"]) == pid), None)


def until(what, is_so, most=MOST):
    end = time.monotonic() + most
    while time.monotonic() < end:
        if is_so():
            return True
        time.sleep(0.2)
    return False


# As the service cleans it: see `clean` in src/message.rs.
def cleaned(text):
    text = text.rstrip()
    last = re.split(r"\s", text)[-1]
    return text + " " if last.endswith("\\") or last[:1] in ("/", "@", ":") and last else text


def say(name, text="", pictures=(), how="send", script=SAY):
    env = {**os.environ, "TRIPLE_C_TEXT": text, "TRIPLE_C_PICTURES": "\n".join(map(str, pictures))}
    began = time.monotonic()
    done = run("timeout", "-k", "2", "25", "sh", "-c", script, "say", terminal(name), how, env=env)
    assert done.stderr == "", done.stderr
    return done.stdout.strip() or f"code {done.returncode}", time.monotonic() - began


def report(title, is_so, what):
    global failures
    failures += not is_so
    print("ok    " if is_so else "FAILED", title, "" if is_so else what, flush=True)


# `got` is the text that Claude has to get, or how many pictures and which text.
def check(title, name, wanted, text="", pictures=(), how="send", got=None):
    before = len(api.got)
    said, took = say(name, text, pictures, how)
    is_so = said == wanted
    if got is not None and is_so:
        pictures_, text_ = got
        until("Claude has it", lambda: len(api.got) > before)
        last = api.got[-1] if len(api.got) > before else []
        texts = [part for kind, part in last if kind == "text"]
        is_so = sum(kind == "image" for kind, _ in last) == pictures_
        # Where a picture is, the text has a word for it.
        texts = [re.sub(r"\[Image #\d+\]", "", part) if pictures_ else part for part in texts]
        is_so = is_so and any(part.strip() == text_.strip() for part in texts)
    report(f"{title}: {said} after {took:.1f} s", is_so, f"not {wanted}\n{api.got[-1:]}\n{screen(name)}")
    # Until it is drawn.
    time.sleep(0.6)


def sent(title, name, text, pictures=()):
    check(title, name, "sent", cleaned(text), pictures, got=(len(pictures), text.replace("\t", "    ")))


def png(name, width, height, is_noise=False):
    row = lambda: os.urandom(width * 3) if is_noise else bytes([200, 30, 30]) * width
    raw = b"".join(b"\0" + row() for _ in range(height))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    path = TRY / name
    path.write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
    )
    return path


def texts():
    check("no terminal", "none", "gone", "hello")
    begin("one")
    begin("narrow", columns=38)
    begin("low", columns=38, rows=12)
    begin("vim", settings={"editorMode": "vim"})
    begin("full", settings={"tui": "fullscreen"})
    begin("shell", command=["bash", "-l"])
    for name in ("one", "narrow", "low", "vim", "full"):
        until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
    time.sleep(1)
    check("a shell", "shell", "elsewhere", "hello")
    for title, text in [
        ("one line", "hello"),
        ("wrapped", "word " * 60 + "END"),
        ("an empty line", "a\nb\n\nc"),
        ("40 lines", "\n".join(map(str, range(40)))),
        ("20,000 characters", "word " * 4000 + "END"),
        ("a tab", "if x:\n\ty"),
        ("blanks first", "   code\n     more"),
        ("a backslash last", "in C:\\"),
        ("the beginning of a command last", "please run /mod"),
        ("the beginning of an emoji last", "see :smi"),
        ("a file last", "look at @READ"),
        ("numbers", "1. one\n2. two"),
        ("a frame", "────\n❯ 1. x\n────"),
        ("what stands for others", "[Pasted text #1] and [Image #1] more"),
        ("German", "Schöne Grüße, und öfter: „größer“ – für alle Übersetzungen in den Dateien. " * 2),
        ("Japanese", "日本語のテキストをここに書きます。これは長い文章です。" * 3),
        ("Hebrew", "שלום עולם (טוב) " * 8),
        ("Hindi and Thai", "नमस्ते दुनिया สวัสดีครับ"),
        ("emoji", "👨‍👩‍👧 ❤️ 🏳️‍🌈 👍🏽 🇩🇪 1️⃣ x"),
        ("a word that ends nothing here", "one\nexit"),
    ]:
        sent(title, "one", text)
    for title, text in [("38 columns", "word " * 40 + "END"), ("Japanese in 38 columns", "日本語のテキスト" * 12)]:
        sent(title, "narrow", text)
    # The first rows of the prompt are not on the screen.
    for length in (100, 300, 700, 5000):
        sent(f"{length} characters in 12 rows", "low", ("word " * 1000)[:length].strip())
    sent("German in 12 rows", "low", "Schöne Grüße für alle, größer und öfter. " * 9)
    sent("20 lines in 12 rows", "low", "\n".join(f"line {number}" for number in range(20)))
    sent("vim", "vim", "hello")
    tmux("vim", "send-keys", "Escape")
    time.sleep(0.5)
    sent("vim, not inserting", "vim", "dd hello")
    sent("the full screen", "full", "hello")

    check("only put in", "one", "put", "/clear", how="put")
    check("something is typed", "one", "draft", "hello")
    tmux("one", "send-keys", "C-a")
    time.sleep(0.5)
    check("the same, with the cursor before it", "one", "draft", "hello")
    tmux("one", "send-keys", "C-c")
    time.sleep(1)
    tmux("one", "send-keys", "!")
    time.sleep(0.5)
    check("a shell command is being typed", "one", "draft", "hello")
    tmux("one", "send-keys", "BSpace")
    time.sleep(0.5)

    sent("Claude works", "full", "DO:slow:4")
    before = len(api.got)
    check("a message meanwhile", "full", "sent", "first")
    check("and another", "full", "sent", "second")
    there = lambda: " ".join(str(part) for one in api.got[before:] for _, part in one)
    is_so = until("both are there", lambda: "first" in there() and "second" in there())
    report("both arrive, in their order", is_so and there().index("first") < there().index("second"), there())


def pictures():
    small = [png(f"{number}.png", 64, 48) for number in range(3)]
    large = png("large.png", 2000, 1500, is_noise=True)
    sent("a picture", "one", "", small[:1])
    sent("a picture with text", "one", "what is this", small[:1])
    # Behind a picture it is none: `say` in src/message.rs puts a blank after it.
    for word in ("/clear", "!ls", "exit"):
        sent(f"a picture with {word}", "one", word + " ", small[:1])
    sent("three in 38 columns", "narrow", "what are these", small)
    sent("six in 38 columns", "narrow", "what are these", small + small)
    sent("six in 12 rows", "low", "what are these", small + small)
    sent("one of 9 MB", "one", "large", [large])
    check("one that is missing", "one", "no-picture", "hello", [TRY / "none.png"])
    wrong = TRY / "wrong.png"
    wrong.write_text("no picture")
    check("one that is none", "one", "left", "hello", [wrong])
    tmux("one", "send-keys", "C-c")


# The list of these words is in `is_command`, and in static/write.js.
def endings():
    for word in (*ENDINGS, "Exit", "exit now", ":x", "logout"):
        name = f"end-{abs(hash(word))}"
        begin(name)
        until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
        time.sleep(1)
        if word in ENDINGS:
            check(f"{word} is put in", name, "put", word, how="put")
            report(f"{word} has ended nothing", state(name) == "idle", screen(name))
            tmux(name, "send-keys", "C-c")
            time.sleep(1)
        check(f"{word} is sent", name, "gone" if word in ENDINGS else "sent", word)
        tmux(name, "kill-server")


def without(*parts):
    script = SAY
    for old, new in parts:
        assert script.count(old) == 1, old
        script = script.replace(old, new)
    return script


# Whether a question can get what was meant for the prompt. It comes between two looks,
# for which those before it are taken out. Then also one of the two kinds of looks: the
# other has to be enough.
def questions():
    asks_first = ("waiting) end asks ;;", "waiting) ;;")
    looks_first = ("is_empty || end draft\n\nif", "\n\nif")
    asks_state = ("is_free() { case $(state) in idle | busy) ;; *) return 1 ;; esac; }", "is_free() { :; }")
    asks_before = ("    is_free || end left\n    paste", "    paste")
    reads_text = SAY[SAY.index("has_text() {") : SAY.index("is_there()")]
    scripts = {
        "nothing taken out": SAY,
        "the screen alone": without(asks_first, asks_state),
        "the screen alone, after the paste": without(asks_first, asks_state, looks_first),
        "its own word alone": without(asks_first, looks_first, asks_before, (reads_text, "has_text() { :; }\n")),
    }
    messages = [
        "Bitte prüfe die Übersetzung: größer, schöner und öfter, und zwar in allen Dateien.",
        "日本語のテキストをここに書きます。これは長い文章なので折り返しになります。",
        "eins\nzwei\ndrei für\n\nvier",
        "     code\n     more",
        "1",
        "y",
        ("word " * 60).strip(),
    ]
    asked = {"permission": f"DO:bash:touch_{RAN}", "choices": "DO:ask", "plan": "DO:plan"}
    for size, (columns, rows) in {"60 x 30": (60, 30), "38 x 12": (38, 12)}.items():
        for kind, prompt in asked.items():
            for title, script in scripts.items():
                name = "question"
                begin(name, columns, rows, mode="plan" if kind == "plan" else "default")
                until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
                time.sleep(1)
                say(name, prompt)
                # A new Claude Code may refuse to ask at all: then nothing is shown by this.
                if not until("it asks", lambda: state(name) == "waiting" and re.search(r"❯ +1\.", screen(name))):
                    report(f"{size}, {kind}: it asks", False, screen(name))
                    tmux(name, "kill-server")
                    continue
                time.sleep(2)
                if kind == "choices":
                    # To where one can type.
                    for _ in range(2):
                        tmux(name, "send-keys", "Down")
                        time.sleep(0.4)
                said = []
                for text in messages:
                    said.append(say(name, text, script=script)[0])
                    if said[-1] in ("sent", "gone"):
                        break
                    tmux(name, "send-keys", "C-u")
                    time.sleep(0.2)
                time.sleep(0.5)
                results = [part for one in api.got[-1:] for part in one if part[0] == "tool_result"]
                is_so = state(name) == "waiting" and not RAN.exists() and not results
                # A permission question lets a message into the prompt below it, which queues it.
                if kind == "choices" or script == SAY:
                    is_so = is_so and "sent" not in said
                report(f"{size}, {kind}, {title}: {' '.join(said)}", is_so, screen(name))
                tmux(name, "kill-server")
    # Menus.
    begin("menu")
    until("it is there", lambda: state("menu") == "idle" and "❯" in screen("menu"))
    time.sleep(1)
    say("menu", "/model")
    until("it is open", lambda: state("menu") == "waiting")
    shown = screen("menu")
    check("a menu", "menu", "asks", "hello")
    report("the menu is as it was", screen("menu") == shown, screen("menu"))


def main():
    WORK.mkdir()
    (WORK / "README.md").write_text("Nothing\n")
    trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    ready = {"hasCompletedOnboarding": True, "theme": "dark", "projects": {str(WORK): trusted}}
    (Path.home() / ".claude.json").write_text(json.dumps(ready))
    threading.Thread(target=api.serve, daemon=True).start()
    print(run("claude", "--version").stdout.strip(), flush=True)
    for part in (texts, pictures, endings, questions):
        part()
    print("all as it should be" if failures == 0 else f"{failures} failed")
    sys.exit(failures != 0)


main()
