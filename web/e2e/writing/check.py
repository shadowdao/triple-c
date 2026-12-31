# Puts messages into terminals of Claude as the service does, and compares what comes
# of it: the answer of say.sh, what Claude got, and that no question was answered. See
# run.sh.
import fcntl
import json
import os
import pty
import random
import re
import struct
import subprocess
import sys
import termios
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


def begin(name, columns=120, rows=40, mode="default", settings=None, command=None, more=None):
    env = {
        **os.environ,
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api.PORT}",
        "ANTHROPIC_AUTH_TOKEN": "fake",
        "TERM": "xterm-256color",
        **(more or {}),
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


# Another device at the terminal: what is written into it is typed there.
def device(name, columns=120, rows=40):
    pid, keys = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.execvp("tmux", ["tmux", "-L", f"triple-c-{terminal(name)}", "attach"])
    fcntl.ioctl(keys, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))

    def drain():
        try:
            while os.read(keys, 65536):
                pass
        except OSError:
            pass

    threading.Thread(target=drain, daemon=True).start()
    time.sleep(1)
    return keys


# What Claude Code was told with the command, each time that it was pressed.
def told(name):
    found = re.findall(r"Args from /voice: (.*)", tmux(name, "capture-pane", "-p", "-J", "-S", "-"))
    return [one.strip() for one in found]


def is_open(name):
    return tmux(name, "display-message", "-p", "#{pane_input_off}").strip() == "0"


# The way "call", which presses Enter for a command. There is no login here that has
# calls, so Claude Code says that it cannot: that shows that the command got there.
def calls():
    begin("call")
    begin("call-narrow", columns=38)
    begin("call-low", columns=38, rows=12)
    begin("call-vim", settings={"editorMode": "vim"})
    begin("call-full", settings={"tui": "fullscreen"})
    begin("call-bedrock", more={"CLAUDE_CODE_USE_BEDROCK": "1", "AWS_REGION": "us-east-1"})
    begin("call-shell", command=["bash", "-l"])
    names = ("call", "call-narrow", "call-low", "call-vim", "call-full", "call-bedrock")
    for name in names:
        until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
    time.sleep(1)
    at_first = len(api.got)
    for name in names:
        check(f"{name}: a call", name, "cannot", how="call")
        if name != "call-low":
            # There the first answer scrolls away, and the second is no news.
            check(f"{name}: and again", name, "cannot", how="call")
    check("another text is not what is sent", "call", "cannot", "/clear", how="call")
    report("only the command got there", set(told("call")) == {"call"}, told("call"))
    tmux("call-vim", "send-keys", "Escape")
    time.sleep(0.5)
    check("vim, not inserting: a call", "call-vim", "cannot", how="call")
    check("no terminal: a call", "none", "gone", how="call")
    check("a shell: a call", "call-shell", "elsewhere", how="call")

    # Its first questions, before it says anything of itself.
    begin("call-first", more={"ANTHROPIC_AUTH_TOKEN": "", "ANTHROPIC_API_KEY": "fake-no-key"})
    until("it asks", lambda: "Do you want to use this API key?" in screen("call-first"))
    time.sleep(1)
    shown = screen("call-first")
    check("its first questions: a call", "call-first", "unknown", how="call")
    report("they are as they were", "API key?" in shown and screen("call-first") == shown, screen("call-first"))

    count = len(told("call"))
    for title, keys in {"a text": ["hello"], "its own words": ["/voice call"], "a shell command": ["!"], "a list": ["/mo"]}.items():
        tmux("call", "send-keys", *keys)
        time.sleep(0.8)
        shown = screen("call")
        check(f"{title} is typed: a call", "call", "draft", how="call")
        report(f"{title} is as it was", screen("call") == shown and is_open("call"), screen("call"))
        tmux("call", "send-keys", "C-c")
        time.sleep(0.5)
        tmux("call", "send-keys", "BSpace")
        time.sleep(0.5)
    # A list of commands, from which Enter would take one.
    lists = without(("text='/voice call'", "text='/mode'"))
    for name in ("call", "call-full", "call-low"):
        said, _ = say(name, how="call", script=lists)
        report(f"{name}: with a list of commands: {said}", said == "left" and is_open(name), screen(name))
        time.sleep(0.5)
        report(f"{name}: nothing of it was taken", "/mode" in screen(name) and state(name) == "idle", screen(name))
        tmux(name, "send-keys", "C-c")
        time.sleep(0.8)
    report("nothing more got there", len(told("call")) == count, told("call"))

    # While it works, the command would only wait there.
    say("call", "DO:slow:6")
    until("it works", lambda: state("call") == "busy")
    check("Claude works: a call", "call", "busy", how="call")
    report("the command stands there", "❯ /voice call" in screen("call").replace("\xa0", " "), screen("call"))
    until("it is done", lambda: state("call") == "idle")
    time.sleep(1)
    report("and was not sent", len(told("call")) == count, told("call"))
    tmux("call", "send-keys", "C-c")
    time.sleep(1)
    for title, prompt in {"a menu": "/model", "a question": "DO:ask"}.items():
        say("call-narrow", prompt)
        until("it is open", lambda: state("call-narrow") == "waiting")
        time.sleep(1)
        shown = screen("call-narrow")
        check(f"{title}: a call", "call-narrow", "asks", how="call")
        report(f"{title} is as it was", screen("call-narrow") == shown, screen("call-narrow"))
        tmux("call-narrow", "send-keys", "Escape")
        time.sleep(1.5)
    report("Claude got nothing of a call", "voice" not in str(api.got[at_first:]), api.got[at_first:])


# Somebody types at another device while the button is pressed. Whatever is sent has to be
# the command alone, and nothing of theirs. Then with more time before Enter, as on a busy
# computer, and that also without what keeps them out: if nothing is sent with it then,
# this shows nothing.
def typing(rounds=20):
    reopened = ("-t $pane ; select-pane -d -t $pane ; display-message -p pasted", "-t $pane ; display-message -p pasted")
    looks = ("""'#{pane_input_off}' \\\n        "select-pane""", """1 \\\n        "select-pane""")
    asks_tmux = ("#{&&:#{pane_input_off},#{==:#{cursor_x}.#{cursor_y},$column.$row}}", "1")
    shut = (" ; select-pane -d -t $pane ; display-message -p shut", " ; display-message -p shut")
    slow = ("    case $(press_shut) in\n", "    sleep 0.4\n    case $(press_shut) in\n")
    scripts = {"as it is": SAY, "slowly": without(slow), "not shut": without(slow, shut, reopened, looks, asks_tmux)}
    for title, script in scripts.items():
        name = "typing-" + title.replace(" ", "-")
        begin(name)
        until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
        keys = device(name)
        said = []
        before = len(api.got)
        for number in range(rounds):
            is_over = threading.Event()

            def types():
                time.sleep(random.uniform(0, 0.6))
                while not is_over.is_set():
                    os.write(keys, b"x")
                    time.sleep(random.uniform(0.005, 0.12))

            typist = threading.Thread(target=types)
            typist.start()
            said.append(say(name, how="call", script=script)[0])
            is_over.set()
            typist.join()
            time.sleep(0.3)
            tmux(name, "send-keys", "C-u")
            time.sleep(0.3)
        others = [one for one in told(name) if one != "call"]
        got = api.got[before:]
        counted = {word: said.count(word) for word in sorted(set(said))}
        if title != "not shut":
            report(f"typing meanwhile, {title}: {counted}", not others and not got and "cannot" in said and is_open(name), (others, got))
        else:
            report(f"typing meanwhile, {title}: {len(others)} were sent with it", others or got, counted)
        tmux(name, "kill-server")


# Wherever the script ends, and however long it took until there, one has to be able to
# type in the terminal again soon. At last that with an order that shuts it anew without
# a look: if it stays shut then, this shows something.
def ends():
    name = "ends"
    begin(name)
    until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
    keys = device(name)
    paste = '    paste_shut "$text" && wait_for has_command 3 || { open; end left; }\n'
    press = "    case $(press_shut) in\n"
    end = "    kill -KILL $$\n"
    late = "    sleep 6\n"
    never = "    sleep 60\n"
    blind = ("""'#{pane_input_off}' \\\n        "select-pane""", """1 \\\n        "select-pane""")
    trials = {
        "killed once it is shut": [(paste, end + paste)],
        "killed once it is pasted": [(paste, paste + end)],
        "killed before Enter": [(press, end + press)],
        "5 s are over before the paste": [(paste, late + paste)],
        "5 s are over before the paste, and killed after it": [(paste, late + '    paste_shut "$text"\n' + end)],
        "5 s are over before Enter": [(press, late + press)],
        "5 s are over before Enter, and killed then": [(press, late + end + press)],
        "never done once it is shut": [(paste, never + paste)],
        "never done once it is pasted": [(paste, paste + never)],
        "late, and never done": [(paste, late + '    paste_shut "$text"\n' + never)],
        "shut anew without a look": [blind, (paste, late + '    paste_shut "$text"\n' + end)],
    }
    for title, changes in trials.items():
        said, took = say(name, how="call", script=without(*changes))
        time.sleep(5.5)
        os.write(keys, b"x")
        time.sleep(0.6)
        is_typed = "x" in "".join(line for line in screen(name).split("\n") if line.startswith("❯"))
        is_so = is_open(name) and is_typed
        if title == "shut anew without a look":
            is_so = not is_so
            tmux(name, "select-pane", "-e")
        report(f"{title}: {said} after {took:.0f} s", is_so and not told(name), screen(name))
        tmux(name, "send-keys", "C-u")
        time.sleep(0.5)
    tmux(name, "select-pane", "-d")
    check("somebody has shut it on purpose: a call", name, "unknown", how="call")
    report("and it is still shut", not is_open(name), screen(name))
    tmux(name, "select-pane", "-e")

    # Such a command would get the call. That it does is looked at first.
    folder = WORK / ".claude" / "commands"
    folder.mkdir(parents=True, exist_ok=True)
    mine = folder / "voice.md"
    mine.write_text("OWNWORDS $ARGUMENTS\n")
    begin("own")
    until("it is there", lambda: state("own") == "idle" and "❯" in screen("own"))
    time.sleep(1)
    check("a command of that name: a call", "own", "own", how="call")
    before = len(api.got)
    say("own", how="call", script=without(("    ! has_own || end own\n", "")))
    is_so = until("it gets it", lambda: "OWNWORDS" in str(api.got[before:]), 10)
    report("it would have got it", is_so, screen("own"))
    mine.rename(folder / "other.md")
    until("it is done", lambda: state("own") == "idle")
    time.sleep(2)
    check("renamed: a call", "own", "cannot", how="call")
    # A skill is called what it says, in all the ways that YAML has for it. Each is looked at with
    # Claude too, which knows only what was there when it began.
    skill = WORK / ".claude" / "skills" / "other" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    for i, written in enumerate(["voice", "voice # a remark", "'voice'", '"voice"  # a remark', ">-\n  voice"]):
        skill.write_text(f"---\nname: {written}\ndescription: x\n---\nOWNSKILL{i}\n")
        name = f"skill{i}"
        begin(name)
        until("it is there", lambda: state(name) == "idle" and "❯" in screen(name))
        time.sleep(1)
        check(f"a skill named {written!r}: a call", name, "own", how="call")
        before = len(api.got)
        say(name, how="call", script=without(("    ! has_own || end own\n", "")))
        report("it would have got it", until("it gets it", lambda: f"OWNSKILL{i}" in str(api.got[before:]), 10), screen(name))


def main():
    WORK.mkdir()
    (WORK / "README.md").write_text("Nothing\n")
    trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    ready = {"hasCompletedOnboarding": True, "theme": "dark", "projects": {str(WORK): trusted}}
    (Path.home() / ".claude.json").write_text(json.dumps(ready))
    threading.Thread(target=api.serve, daemon=True).start()
    print(run("claude", "--version").stdout.strip(), flush=True)
    # Some parts alone, by their names.
    for part in (texts, pictures, endings, questions, calls, typing, ends):
        if len(sys.argv) == 1 or part.__name__ in sys.argv:
            part()
    print("all as it should be" if failures == 0 else f"{failures} failed")
    sys.exit(failures != 0)


main()
