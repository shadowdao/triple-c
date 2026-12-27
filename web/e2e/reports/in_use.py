# Opens terminals with a real tmux, runs something in each, and compares what in_use.sh says
# of them. It needs no Claude Code. See run.sh.
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).parent
SCRIPT = (HERE / "in_use.sh").read_text()
LONG = 20
SHELL = ("bash", "--norc")
# Something else under its name.
CLAUDE = "exec -a claude"

# What the terminal is opened with, what is typed in it, and what is in front then.
CASES = {
    "a shell": (SHELL, None, "shell"),
    "a shell as the page opens it": (("bash", "-l"), None, "shell"),
    "a program": (SHELL, "sleep 100", "other"),
    "a script": (SHELL, "./build.sh", "other"),
    "a script that a shell was given": (SHELL, "bash build.sh", "other"),
    "a command that a shell was given": (SHELL, "bash -c 'sleep 100; :'", "other"),
    "several programs": (SHELL, "sleep 100 | cat", "other"),
    "a shell in a shell": (SHELL, "bash --norc", "shell"),
    "something in the background": (SHELL, "sleep 100 &", "shell"),
    "Claude Code": (("bash", "-c", f"{CLAUDE} sleep 100"), None, "claude"),
    "Claude Code in a shell": (SHELL, f"({CLAUDE} sleep 100)", "claude"),
    "Claude Code with one question": (SHELL, f"({CLAUDE} bash -c 'sleep 100; :' x -p)", "other"),
    "a set-up": (("bash", "-c", "sleep 100; exec bash --norc"), None, "other"),
    "a set-up that is over": (("bash", "-c", "true; exec bash --norc"), None, "shell"),
    "a program that has gone": (SHELL, "sleep 0.1", "shell"),
}


def main():
    failures = 0

    def check(what, is_so, seen):
        nonlocal failures
        failures += not is_so
        print("ok     " if is_so else "WRONG  ", what, "" if is_so else seen, flush=True)

    # Sockets have short names, so not wherever this is.
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="tcw-") as directory:
        (work := Path(directory, "work")).mkdir()
        (work / "build.sh").write_text("#!/bin/bash\nsleep 100\necho never\n")
        (work / "build.sh").chmod(0o755)
        env = {**os.environ, "TMUX_TMPDIR": directory, "TERM": "xterm-256color"}
        env.pop("TMUX", None)

        def terminal(number):
            return f"{number:08x}-1111-4111-8111-111111111111"

        def tmux(number, *command):
            command = ["tmux", "-L", f"triple-c-{terminal(number)}", *command]
            done = subprocess.run(command, env=env, cwd=work, capture_output=True, text=True, timeout=LONG)
            return done.stdout

        def look():
            done = subprocess.run(["sh", "-c", SCRIPT], env=env, capture_output=True, text=True, timeout=LONG)
            assert done.returncode == 0, done
            first, *lines = done.stdout.splitlines()
            letter, now = first.split("\t")
            assert letter == "N" and abs(time.time() - int(now)) < LONG
            return [line.split("\t") for line in lines]

        try:
            for number, (command, typed, _) in enumerate(CASES.values()):
                name = (";", "set-option", "-q", "@triple_c_name", f"name {number}")
                tmux(number, "new-session", "-d", "-s", "bash", "--", *command, *name)
                if typed:
                    tmux(number, "send-keys", typed, "Enter")
            end = time.monotonic() + LONG
            while True:
                found = {line[1]: line for line in look() if line[0] == "T"}
                wrong = [
                    n for n, (_, _, is_so) in enumerate(CASES.values()) if found.get(terminal(n), [""] * 6)[4] != is_so
                ]
                if not wrong or time.monotonic() > end:
                    break
                time.sleep(0.5)
            for number, what in enumerate(CASES):
                line = found.get(terminal(number))
                check(what, number not in wrong and line[5] == f"name {number}", line)
            is_told = all(re.fullmatch(r"\d{10}", line[3]) for line in found.values())
            check("when each last showed something", is_told, found)
            said = str(look())
            check("nothing of what runs is told", "sleep" not in said and "build" not in said, said)

            server = int(tmux(0, "display-message", "-p", "#{pid}"))
            os.kill(server, signal.SIGSTOP)
            lines = look()
            os.kill(server, signal.SIGCONT)
            check("a tmux that hangs is told of", ["Q", terminal(0)] in lines, lines)
            check("and hides no other", len(lines) == len(CASES), lines)
        finally:
            for number in range(len(CASES)):
                tmux(number, "kill-server")
        check("terminals that are gone are not there", look() == [], look())
    sys.exit(failures > 0)


main()
