"""Says which conversations with Claude there are on this system. It changes nothing.

"list" says of the newest what a person needs to choose one, and "find ID" says the same
of one. The answer is one line of JSON.

A file can have hundreds of MB, and there can be hundreds of them: of each only the
beginning and the end are read, and only until the time is up. Claude Code keeps these files
for itself, and may write them differently one day: what is not understood is left out.
"""

import datetime
import heapq
import json
import os
import re
import stat
import sys
import time

ROOTS = ("/workspace", "/home/claude")
MOST = 50
# How many bytes of each end of a file are read, and of each small file.
END = 64 * 1024
# How many files are looked at for their age, how many of them are read, and for how long. A
# task that runs each hour leaves many.
MOST_FILES = 20000
MOST_READ = 5000
SECONDS = 5
# The answer may have 64 KiB.
MOST_SAID = 60000
MOST_TITLE = 200
MOST_FOLDER = 1024
UUID = "[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"

HOME = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.expanduser("~/.claude")


def ends(path):
    """The first and the last bytes of a file, and whether that is all of it."""
    # Nothing that would make this wait, and nothing from elsewhere.
    file = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        about = os.fstat(file)
        if not stat.S_ISREG(about.st_mode):
            raise OSError("no file")
        first = os.pread(file, END, 0)
        rest = max(len(first), about.st_size - END)
        return first, os.pread(file, END, rest), rest == len(first)
    finally:
        os.close(file)


def objects(lines):
    for line in lines:
        try:
            one = json.loads(line)
        except (ValueError, RecursionError):
            continue
        if isinstance(one, dict):
            yield one


def small(path):
    try:
        return next(objects([ends(path)[0]]), {})
    except OSError:
        return {}


def text(value):
    """In one line, or None if there is nothing."""
    return " ".join(value[:20000].split())[:MOST_TITLE] or None if isinstance(value, str) else None


def words(one):
    """What a person has typed in this line of a conversation, if anything."""
    if one.get("type") != "user" or any(one.get(no) for no in ("isMeta", "isSidechain", "isCompactSummary")):
        return None
    message = one.get("message")
    content = message.get("content") if isinstance(message, dict) else None
    if isinstance(content, str):
        content = [{"type": "text", "text": content}]
    for part in content if isinstance(content, list) else []:
        if not isinstance(part, dict) or part.get("type") != "text":
            continue
        said = text(part.get("text"))
        # What Claude Code adds by itself is in such brackets.
        if said and not re.match(r"</?[a-z-]+>", said):
            return said
    return None


def folder_name(folder):
    """How Claude Code calls the folder for the conversations of this one."""
    return "".join(c if c.isascii() and c.isalnum() else "-" * (1 + (ord(c) > 0xFFFF)) for c in folder)


def is_theirs(folder, name):
    ours = folder_name(folder)
    # A long one is cut, and gets an end of its own.
    return name == ours or (len(ours) > 200 and name.startswith(ours[:200]))


def is_text(folder):
    """Whether it arrives as it is. Otherwise the answer would have the name of another one."""
    try:
        return bool(folder.encode())
    except UnicodeEncodeError:
        return False


def state(folder):
    """Whether a terminal can begin there: "there", "gone" or "unusable"."""
    if folder is None:
        return "unusable"
    try:
        real = os.path.realpath(folder)
        is_folder = stat.S_ISDIR(os.stat(real).st_mode)
    except (FileNotFoundError, NotADirectoryError):
        return "gone"
    except (OSError, ValueError):
        return "unusable"
    if not is_folder:
        return "gone"
    is_ours = any(real == root or real.startswith(root + "/") for root in ROOTS)
    return "there" if is_ours and os.access(real, os.X_OK) else "unusable"


def seconds(moment):
    """The time in a line, or None."""
    try:
        # Before 3.11, Python does not know the Z.
        found = datetime.datetime.fromisoformat(re.sub("Z$", "+00:00", moment))
        return found.timestamp() if found.tzinfo else None
    except (TypeError, ValueError, OverflowError):
        return None


def titles(lines):
    """The last of each kind."""
    found = {}
    for one in lines:
        for kind in ("customTitle", "aiTitle", "summary", "lastPrompt"):
            found[kind] = text(one.get(kind)) or found.get(kind)
    return found


def read(path, changed, now):
    """None if nobody has said anything in it, or no person."""
    identity = os.path.basename(path)[: -len(".jsonl")]
    first, last, is_whole = ends(path)
    head, tail = first.split(b"\n"), last.split(b"\n")
    if is_whole:
        head, tail = (first + last).split(b"\n"), []
    else:
        # Both are cut there.
        head.pop()
        tail.pop(0)
    head, tail = list(objects(head)), list(objects(tail))
    both = head + tail
    ways = {one["entrypoint"] for one in both if isinstance(one.get("entrypoint"), str)}
    # Scheduled tasks, and what other programs have asked.
    if ways and all(way.startswith("sdk") for way in ways):
        return None
    old, new = titles(head), titles(tail)
    # Of a long one, the line with its name can be where nobody looks. This has it too.
    named = small(os.path.join(path[: -len(".jsonl")], "custom-title.json"))
    begins = next((said for said in map(words, both) if said), None)
    title = new.get("customTitle") or text(named.get("customTitle")) or old.get("customTitle")
    for kind in ("aiTitle", "summary"):
        title = title or new.get(kind) or old.get(kind)
    title = title or begins or new.get("lastPrompt") or old.get("lastPrompt")
    if is_whole and not title:
        return None
    # It can go elsewhere meanwhile, and is found by the one in which it was begun.
    folders = [one["cwd"] for one in both if isinstance(one.get("cwd"), str)]
    kept_in = os.path.basename(os.path.dirname(path))
    folder = next((one for one in folders if is_theirs(one, kept_in)), folders[0] if folders else None)
    if folder is None or not folder.startswith("/") or len(folder) > MOST_FOLDER or not is_text(folder):
        folder = None
    # The file may be a copy, which is younger, and is changed by only opening it.
    at = next((at for at in (seconds(one.get("timestamp")) for one in reversed(both)) if at), changed)
    return {
        "id": identity,
        "title": title,
        "folder": folder,
        "folder_is": state(folder),
        # No more than the service takes for a time.
        "ago": min(max(0, int(now - at)), 2**32 - 1),
    }


def open_now():
    """Where each conversation is open: the ID of its terminal, or None if it is another
    program."""
    found = {}
    is_one = re.compile(UUID).fullmatch

    def add(conversation, process):
        terminal = None
        try:
            with open(f"/proc/{process}/environ", "rb") as file:
                around = file.read(256 * 1024).split(b"\0")
            sockets = [pair for pair in around if pair.startswith(b"TMUX=")]
            place = re.match(f"TMUX=/[^,]*/triple-c-({UUID}),", sockets[0].decode()) if sockets else None
            terminal = place and place[1]
        except (OSError, ValueError):
            pass
        found[conversation] = found.get(conversation) or terminal

    for process in filter(str.isdigit, os.listdir("/proc")):
        try:
            if os.stat(f"/proc/{process}").st_uid != os.getuid():
                continue
            with open(f"/proc/{process}/stat", "rb") as file:
                state = file.read(4096).rpartition(b")")[2].split()
            with open(f"/proc/{process}/cmdline", "rb") as file:
                command = file.read(256 * 1024).decode(errors="replace").split("\0")
        except OSError:
            continue
        if state[0] in b"ZX":
            continue
        # Claude Code says it itself. The number may be that of an older process.
        says = small(os.path.join(HOME, "sessions", f"{process}.json"))
        if says and str(says.get("procStart", "")) in ("", state[19].decode()):
            conversation = says.get("sessionId")
            if isinstance(conversation, str) and is_one(conversation):
                add(conversation, process)
            continue
        # It does not say so before it has started, which takes a minute if there is an
        # update. That of the terminal itself has the same words, for as long as it is there.
        if os.path.basename(command[0]) not in ("bash", "claude") or "--resume" not in command[:-1]:
            continue
        conversation = command[command.index("--resume") + 1]
        if is_one(conversation):
            add(conversation, process)
    return found


def files(wanted):
    """The time and path of each conversation, and whether these are all."""
    found, count = {}, 0
    root = os.path.join(HOME, "projects")
    try:
        folders = [one.path for one in os.scandir(root) if one.is_dir(follow_symlinks=False)]
    except OSError:
        return [], True
    for folder in folders:
        try:
            for one in os.scandir(folder):
                count += 1
                if count > MOST_FILES:
                    return list(found.values()), False
                if re.fullmatch(f"{wanted}\\.jsonl", one.name) and one.is_file(follow_symlinks=False):
                    # The same one can be in two folders.
                    now = (one.stat(follow_symlinks=False).st_mtime, one.path)
                    found[one.name] = max(now, found.get(one.name, now))
        except OSError:
            continue
    return list(found.values()), True


def main(what, wanted=UUID):
    now, until = time.time(), time.monotonic() + SECONDS
    if what == "find" and not re.fullmatch(UUID, wanted):
        sys.exit(2)
    there, are_all = files(wanted)
    is_open = open_now()
    said, length, count = [], 0, 0
    for changed, path in heapq.nlargest(MOST_READ, there):
        if len(said) == MOST or time.monotonic() > until:
            break
        count += 1
        try:
            one = read(path, changed, now)
        except OSError:
            continue
        # Whoever asks for one knows it already.
        if one is None:
            continue
        if one["id"] in is_open:
            one["open"] = {"terminal": is_open[one["id"]]}
        length += len(json.dumps(one, ensure_ascii=False).encode(errors="replace"))
        if length > MOST_SAID:
            count -= 1
            break
        said.append(one)
    are_all = are_all and count == len(there)
    said.sort(key=lambda one: one["ago"])
    answer = json.dumps({"conversations": said, "are_all": are_all}, ensure_ascii=False)
    sys.stdout.buffer.write(answer.encode(errors="replace"))


main(*sys.argv[1:])
