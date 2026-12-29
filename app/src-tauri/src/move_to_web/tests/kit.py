"""Asks the program in the system, for the tests of the app, on a folder that stands for ~/.claude.

  kit.py PROGRAM where             paths                     -> [kind, unit] or null for each
  kit.py PROGRAM brings            [is_agent, base64]        -> words for each
  kit.py PROGRAM invisible         -                         -> [all that may not be in names, all it knows]
  kit.py PROGRAM place CLAUDE      {move, files, bytes, bundles: [paths]} -> items

What comes and what is answered is JSON.
"""

import base64
import contextlib
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import sys
import tempfile
import types
import unicodedata

sys.dont_write_bytecode = True
loader = importlib.machinery.SourceFileLoader("move", sys.argv[1])
kit = importlib.util.module_from_spec(importlib.util.spec_from_loader("move", loader))
loader.exec_module(kit)


def where(path):
    try:
        return kit.where(path)
    except kit.Stop:
        return None


def brings(texts):
    with tempfile.NamedTemporaryFile() as file:
        for is_agent, text in texts:
            data = base64.b64decode(text)
            file.seek(0)
            file.truncate()
            file.write(data)
            file.flush()
            entry = types.SimpleNamespace(staged=file.name, size=len(data))
            yield sorted(kit.brought_by("agent" if is_agent else "command", entry))


def invisible():
    odd, known = [], []
    for code in range(sys.maxunicode + 1):
        category = unicodedata.category(chr(code))
        if category in ("Cc", "Cf", "Co", "Zl", "Zp"):
            odd.append(code)
        if category not in ("Cn", "Cs"):
            known.append(code)
    return [odd, known]


def call(*arguments):
    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        kit.main([str(one) for one in arguments])
    answer = json.loads(said.getvalue())
    if not answer["ok"]:
        sys.exit(f"{arguments[0]}: {answer}")
    return answer


def place(claude, copy):
    kit.CLAUDE, kit.MOVES = claude, claude + "/.triple-c-moves"
    kit.LEAST_FREE = 1 << 20
    move = copy["move"]
    plan = {"format": 1, "from": "desktop", "project": "Garden", "files": copy["files"], "bytes": copy["bytes"], "memory": "beside"}
    call("begin", move, json.dumps(plan))
    for number, path in enumerate(copy["bundles"], 1):
        with open(path, "rb") as file:
            data = file.read()
        digest = hashlib.sha256(data).hexdigest()
        for offset in range(0, len(data), 512 << 10):
            piece = data[offset : offset + (512 << 10)]
            with open(f"{kit.MOVES}/{move}/pieces/{number}.{digest}.{offset}.{len(piece)}", "wb") as file:
                file.write(piece)
        call("unpack", move, number, len(data), digest)
    call("place", move, len(copy["bundles"]))
    items, start = [], 0
    while start is not None:
        answer = call("state", move, "items", start)
        items, start = items + answer["items"], answer["next"]
    return items


verb = sys.argv[2]
if verb == "invisible":
    answer = invisible()
elif verb == "place":
    answer = place(sys.argv[3], json.load(sys.stdin))
else:
    given = json.load(sys.stdin)
    answer = list(brings(given)) if verb == "brings" else [where(path) for path in given]
json.dump(answer, sys.stdout)
