"""Asks both parts of the program in the system, for the tests of the app that are about the files of a project.

  kit_2.py MOVES names       [[kind, text]]                   -> whether each may come
  kit_2.py MOVES links       [{links, files, folders}]        -> {leads, runs} for each, or null if one leads out
  kit_2.py MOVES place ROOT  {files: [{path, from, time, run, private}], more} -> {items, state}
  kit_2.py MOVES bundles ROOT {plan, bundles: [path]}         -> {items, state}: the same of what the app has made

MOVES is the folder of the program. The last two make ROOT/claude and put all into ROOT/workspace. What comes and what is
answered is JSON.
"""

import contextlib
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import sys
import types
from pathlib import Path

sys.dont_write_bytecode = True
MOVES, VERB = Path(sys.argv[1]), sys.argv[2]
MOVE = "00000000-0000-4000-8000-000000000001"


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


kit = load("move", MOVES / "triple-c-move")
exec(compile((MOVES / "triple-c-files").read_text(), "triple-c-files", "exec"), kit.__dict__)
archives = load("archives_2", MOVES / "../../../moves/tests/archives_2.py")

KINDS = {
    "place": kit.is_place,
    "path": kit.is_path,
    "link": kit.is_link,
    "target": kit.is_target,
    "address": kit.is_address,
    "rule": kit.is_rule,
    "ref": kit.is_ref,
    "loose": lambda text: kit.is_top(text) and text.lower() not in kit.NOT_LOOSE,
    "git": lambda text: kit.fits_git(text, False),
    "worktree": lambda text: kit.fits_git(text, True),
}


def follow(one):
    project = types.SimpleNamespace(files={"": one["files"]}, folders_of={"": set(one["folders"])}, links=one["links"])
    try:
        leads = kit.Project.follow_links(project)
    except kit.Stop:
        return None
    folders = set(one["folders"])
    return {
        "leads": leads,
        "runs": kit.runs_of(one["files"], one["links"], folders, leads),
        "in_claude": sorted(kit.in_claude(one["files"], one["links"], folders, leads)),
    }


def call(*arguments):
    said = io.StringIO()
    with contextlib.redirect_stdout(said):
        kit.main([str(one) for one in arguments])
    answer = json.loads(said.getvalue())
    if not answer["ok"]:
        sys.exit(f"{arguments[0]}: {answer}")
    return answer


def begin_in(root, plan):
    os.umask(0o022)
    kit.CLAUDE, kit.WORKSPACE = f"{root}/claude", f"{root}/workspace"
    kit.MOVES, kit.LEAST_FREE = kit.CLAUDE + "/.triple-c-moves", 1 << 20
    os.makedirs(kit.WORKSPACE, exist_ok=True)
    call("begin", MOVE, json.dumps(plan))


def unpack(number, data):
    digest = hashlib.sha256(data).hexdigest()
    pieces = f"{kit.WORKSPACE}/.triple-c-moves/{MOVE}/pieces/{number}.{digest}"
    for at in range(0, len(data), 1 << 19):
        piece = data[at : at + (1 << 19)]
        Path(f"{pieces}.{at}.{len(piece)}").write_bytes(piece)
    call("unpack", MOVE, number, len(data), digest)


def placed(bundles):
    state = call("place", MOVE, bundles)
    return {"items": call("state", MOVE, "items", 0)["items"], "state": state}


def place_bundles(root, copy):
    plan = {"format": 2, "from": "desktop", "project": "Garden", "memory": "beside", **copy["plan"]}
    begin_in(root, plan)
    for number, path in enumerate(copy["bundles"], 1):
        unpack(number, Path(path).read_bytes())
    return placed(len(copy["bundles"]))


def place(root, copy):
    files = [
        archives.File(f"workspace/{one['path']}", Path(one["from"]).read_bytes(), one["time"], one["run"], private=one["private"])
        for one in copy["files"]
    ]
    size, lines = sum(len(file.data) for file in files), len(files) + len(copy["more"])
    plan = {
        "format": 2, "from": "desktop", "project": "Garden", "files": lines, "bytes": size, "memory": "beside",
        "workspace_files": lines, "workspace_bytes": size, "largest": 1 << 30,
    }  # fmt: skip
    begin_in(root, plan)
    unpack(1, archives.bundle(files, copy["more"], move=MOVE))
    return placed(1)


given = json.load(sys.stdin)
if VERB == "names":
    answer = [KINDS[kind](text) for kind, text in given]
elif VERB == "links":
    answer = [follow(one) for one in given]
elif VERB == "bundles":
    answer = place_bundles(sys.argv[3], given)
else:
    answer = place(sys.argv[3], given)
json.dump(answer, sys.stdout)
