#!/usr/bin/python3 -I
"""Makes bundles of format 2, as in docs/superpowers/specs/2026-12-29-web-move-format-2.md,
good ones and such as an attacker would send. Everything in them is made up, also the
repository: it is put together here, so that it is the same without git.

  python3 web/moves/tests/archives_2.py     writes the samples in web/moves/samples-2 anew
"""

import hashlib
import importlib.machinery
import importlib.util
import json
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SAMPLES = HERE.parent / "samples-2"


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


archives = load("archives", HERE / "archives.py")
MOVE, TIME = archives.MOVE, archives.TIME
SHOP = "workspace/shop"
NOTHING = hashlib.sha256(b"").hexdigest()


class File(archives.File):
    def line(self):
        return {**super().line(), "private": False, **self.other}


def listing(files, more=(), /, move=MOVE, bundle=1, **other):
    head = {
        "format": 2, "move": move, "bundle": bundle, "files": len(files),
        "bytes": sum(len(file.data) for file in files), "more": len(more), **other,
    }  # fmt: skip
    return archives.lines(head, *(file.line() for file in files), *more)


def bundle(files, more=(), said=None, **other):
    return archives.bundle(files, said=said if said is not None else listing(files, more, **other))


# What is said at the end


def folder(name, files=(), /, links=0, **other):
    """`files`: all that come into it."""
    mine = [file for file in files if file.path.startswith(f"workspace/{name}/")]
    return {"folder": name, "files": len(mine), "bytes": sum(len(file.data) for file in mine), "links": links, **other}


def link(path, to):
    return {"link": path, "to": to}


def repository(place, heads=None, **other):
    """`heads`: its branches, which are all at `head`."""
    if heads is not None:
        text = "".join(f"{other['head']} refs/heads/{name}\n" for name in sorted(heads))
        other = {"branches": len(heads), "branches_sha256": hashlib.sha256(text.encode()).hexdigest(), **other}
    said = {
        "repository": place, "kind": "own", "of": None, "name": None, "objects": "sha1", "filemode": True,
        "ignorecase": False, "autocrlf": None, "head": None, "branch": "main", "branches": 0, "stashes": 0, "changed": 0, "new": 0,
        "branches_sha256": NOTHING, "stashes_sha256": NOTHING,
    }  # fmt: skip
    return {**said, **other}


def remote(name="origin", of="shop", url="https://git.example.com/shop.git", push=None, fetch=None):
    return {"remote": name, "of": of, "url": url, "push": push, "fetch": fetch or [f"+refs/heads/*:refs/remotes/{name}/*"]}


def follows(name="main", of="shop", remote="origin", merge="refs/heads/main", rebase=None):
    return {"follows": name, "of": of, "remote": remote, "merge": merge, "rebase": rebase}


# A repository without git


def git_object(kind, data):
    """Its digits, and the file. Packed without making it smaller, so that every zlib makes the same."""
    whole = f"{kind} {len(data)}\0".encode() + data
    digits = hashlib.sha1(whole).hexdigest()
    return digits, File(f"{SHOP}/.git/objects/{digits[:2]}/{digits[2:]}", zlib.compress(whole, 0))


def index_file(entries):
    """`entries`: path, mode, digits, size and flags."""
    data = b""
    for path, mode, digits, size, flags in sorted((path.encode("latin-1"), *rest) for path, *rest in entries):
        entry = bytes(24) + mode.to_bytes(4, "big") + bytes(8) + size.to_bytes(4, "big")
        entry += bytes.fromhex(digits) + (len(path) | flags).to_bytes(2, "big") + path
        data += entry + bytes(8 - len(entry) % 8)
    data = b"DIRC" + (2).to_bytes(4, "big") + len(entries).to_bytes(4, "big") + data
    return data + hashlib.sha1(data).digest()


def small_repository(content):
    """One commit with these files, and its index."""
    objects, tree, index = [], b"", []
    for name, data in sorted(content.items()):
        digits, file = git_object("blob", data)
        objects.append(file)
        tree += f"100644 {name}\0".encode() + bytes.fromhex(digits)
        index.append((name, 0o100644, digits, len(data), 0))
    top, file = git_object("tree", tree)
    objects.append(file)
    who = f"Gardener <gardener@example.invalid> {TIME} +0000"
    head, file = git_object("commit", f"tree {top}\nauthor {who}\ncommitter {who}\n\nFirst\n".encode())
    objects.append(file)
    return head, [
        *objects,
        File(f"{SHOP}/.git/HEAD", b"ref: refs/heads/main\n"),
        File(f"{SHOP}/.git/refs/heads/main", head.encode() + b"\n"),
        File(f"{SHOP}/.git/index", index_file(index)),
    ]


CONTENT = {"price.txt": b"Papaya 3\n", "run.sh": b"#!/bin/sh\necho open\n"}
HEAD, GIT = small_repository(CONTENT)
READ_ME = File("workspace/READ-ME.txt", b"What lies in here\n")


def first_bundle():
    return [
        archives_file(archives.first_bundle()[-1]),
        *GIT,
        File(f"{SHOP}/price.txt", b"Papaya 3\n"),
        File(f"{SHOP}/run.sh", CONTENT["run.sh"]),
        File(f"{SHOP}/draft.txt", b"to be gone\n"),
        File("workspace/docs/über uns 🍐.md", b"# We\n"),
        File("workspace/docs/keys/.env", b"MADE_UP=1\n", private=True),
        READ_ME,
    ]


def second_bundle():
    """What was changed meanwhile, and what is said at the end."""
    return [File(f"{SHOP}/price.txt", b"Papaya 4\n"), File(f"{SHOP}/bin/new.sh", b"#!/bin/sh\n", run=True)]


def what_came():
    """The files that count, after both."""
    found = {file.path: file for file in (*first_bundle(), *second_bundle())}
    del found[f"{SHOP}/draft.txt"]
    return list(found.values())


def second_more():
    came = what_came()
    return [
        {"gone": "shop/draft.txt"},
        folder("shop", came, links=1),
        folder("docs", came, links=1),
        link("shop/latest.sh", "bin/new.sh"),
        link("docs/nothing", "not-there"),
        # The first is changed and the second new. `run.sh` cannot be run in git either.
        repository("shop", ["main"], head=HEAD, changed=1, new=2),
        remote(),
        follows(rebase=True),
    ]


def archives_file(file):
    return File(file.path, file.data, file.time, file.run)


ONE = [File(f"{SHOP}/a", b"a\n")]
HEAD_FILE = File(f"{SHOP}/.git/HEAD", b"ref: refs/heads/main\n")


def bad_paths():
    """What no path of a file of the project may be."""
    return {
        "leads-out": "workspace/../home/claude/.bashrc",
        "leads-out-in-the-middle": f"{SHOP}/../../etc/passwd",
        "absolute": "workspace//etc/passwd",
        "dot": f"{SHOP}/./a",
        "empty-part": f"{SHOP}//a",
        "ends-with-slash": f"{SHOP}/a/",
        "nothing": "workspace/",
        "nul": f"{SHOP}/a\0b",
        "new-line": f"{SHOP}/a\nb",
        "escape": f"{SHOP}/a\x1b]0;x\x07",
        "line-separator": f"{SHOP}/a\u2028b",
        "half-a-character": f"{SHOP}/a\ud800",
        "part-too-long": f"{SHOP}/{'é' * 128}",
        "folder-too-long": f"workspace/{'a' * 201}/a",
        "too-long": SHOP + ("/" + "a" * 240) * 5,
        "too-long-in-git": f"{SHOP}/.git/refs/heads" + ("/" + "a" * 180) * 5 + "/" + "a" * 69,
        "ours": f"workspace/.triple-c-moves/{MOVE}/state.json",
        "ours-in-capitals": "workspace/.Triple-C-Moves/a",
        "of-the-disk": "workspace/lost+found/a",
        # What some git, somewhere, takes for a `.git`.
        "git-in-capitals": f"{SHOP}/.GIT/hooks/post-checkout",
        "git-in-capitals-that-may-come": f"{SHOP}/.Git/HEAD",
        "git-short": f"{SHOP}/git~1/config",
        "git-short-2": f"{SHOP}/GIT~2/config",
        "git-with-dot": f"{SHOP}/.git./config",
        "git-with-space": f"{SHOP}/.git /config",
        "git-with-stream": f"{SHOP}/.git::$INDEX_ALLOCATION/config",
        "git-nobody-sees": f"{SHOP}/.g\u200cit/config",
        "git-nobody-sees-2": f"{SHOP}/\ufeff.git/config",
        "git-behind-a-backslash": f"{SHOP}/a\\.git\\config",
        "git-as-a-file": f"{SHOP}/.git",
        "git-of-the-workspace": "workspace/.git/HEAD",
        # What is in it.
        "git-config": f"{SHOP}/.git/config",
        "git-config-of-a-worktree": f"{SHOP}/.git/config.worktree",
        "git-hook": f"{SHOP}/.git/hooks/post-checkout",
        "git-attributes": f"{SHOP}/.git/info/attributes",
        "git-borrowed": f"{SHOP}/.git/objects/info/alternates",
        "git-replaced": f"{SHOP}/.git/refs/replace/{'a' * 40}",
        "head-of-the-workspace": "workspace/HEAD",
        "head-of-the-workspace-in-small": "workspace/head",
        "commondir-of-the-workspace": "workspace/commondir",
        "git-grafts": f"{SHOP}/.git/info/grafts",
        "git-promisor": f"{SHOP}/.git/objects/pack/pack-{'a' * 40}.promisor",
        "git-other-object": f"{SHOP}/.git/objects/aa/readme",
        "git-other-pack": f"{SHOP}/.git/objects/pack/pack-../../../x.pack",
        "git-commit-graph": f"{SHOP}/.git/objects/info/commit-graph",
        "git-merge-under-way": f"{SHOP}/.git/MERGE_HEAD",
        "git-rebase-under-way": f"{SHOP}/.git/rebase-merge/git-rebase-todo",
        "git-sequence-under-way": f"{SHOP}/.git/sequencer/todo",
        "git-bisect-under-way": f"{SHOP}/.git/BISECT_LOG",
        "git-tie": f"{SHOP}/.git/worktrees/one/gitdir",
        "git-tie-2": f"{SHOP}/.git/worktrees/one/commondir",
        "git-worktree-with-refs": f"{SHOP}/.git/worktrees/one/refs/heads/a",
        "git-ref-leads-out": f"{SHOP}/.git/refs/heads/../../config",
        "git-ref-locked": f"{SHOP}/.git/refs/heads/main.lock",
        "git-ref-like-an-option": f"{SHOP}/.git/refs/heads/-x",
        "git-ref-with-space": f"{SHOP}/.git/refs/heads/a b",
        "git-in-git": f"{SHOP}/.git/refs/heads/.git/config",
        "git-module-hook": f"{SHOP}/.git/modules/lib/hooks/post-checkout",
        "git-module-config": f"{SHOP}/.git/modules/lib/config",
        "git-module-without-name": f"{SHOP}/.git/modules/HEAD",
        "git-module-leads-out": f"{SHOP}/.git/modules/../HEAD",
    }


def bad_lines():
    """Lines that nobody may say, whatever else is there."""
    git = "https://git.example.com/a"
    said = {
        "folder-ours": folder(".triple-c-moves"),
        "folder-leads-out": folder(".."),
        "folder-in-a-folder": folder("shop/a"),
        "folder-git": folder(".git"),
        "folder-links-below-zero": folder("shop", links=-1),
        "link-absolute": link("shop/a", "/etc/passwd"),
        "link-empty": link("shop/a", ""),
        "link-of-the-workspace": link("a", "shop"),
        "link-in-git": link("shop/.git/hooks", "../hooks"),
        "link-as-git": link("shop/.git", "a"),
        "link-as-git-in-capitals": link("shop/.GIT", "a"),
        "link-into-git": link("shop/a", ".git/hooks"),
        "link-into-short-git": link("shop/a", "x/GIT~1/hooks"),
        "link-as-modules": link("shop/.gitmodules", "a"),
        "link-as-modules-in-capitals": link("shop/.GitModules ", "a"),
        "link-with-new-line": link("shop/a", "b\nc"),
        "link-too-long": link("shop/a", "a/" * 501),
        "gone-leads-out": {"gone": "shop/../../a"},
        "repository-in-git": repository("shop/.git"),
        "repository-leads-out": repository("../shop"),
        "repository-of-another-kind": repository("shop", kind="bare"),
        "repository-name-leads-out": repository("shop/lib", kind="module", of="shop", name="../../hooks"),
        "repository-name-like-an-option": repository("shop/lib", kind="module", of="shop", name="--upload-pack=x"),
        "repository-other-objects": repository("shop", objects="md5"),
        "repository-autocrlf": repository("shop", autocrlf="true\n[core]\n\tfsmonitor = x"),
        "repository-head": repository("shop", head="HEAD"),
        "repository-sum": repository("shop", branches_sha256="x"),
        "repository-branch": repository("shop", branch="../../config"),
        "repository-filemode": repository("shop", filemode="true"),
        "remote-name": remote('a"]\n[core]\n\tfsmonitor = x\n[a "'),
        "remote-name-in-one-line": remote('a"] fsmonitor'),
        "remote-rule": remote(fetch=["+refs/heads/*:refs/heads/../../x"]),
        "remote-rule-of-something-else": remote(fetch=["config:refs/heads/a"]),
        "remote-rule-into-replace": remote(fetch=["+refs/heads/*:refs/replace/*"]),
        "remote-rule-into-replace-2": remote(fetch=["refs/heads/a:refs/replace/" + "0" * 40]),
        "remote-rule-into-everything": remote(fetch=["+refs/*:refs/*"]),
        "remote-rule-with-more": remote(fetch=["refs/heads/a:refs/b:refs/c"]),
        "remote-rule-of-anything": remote(fetch=["+*:*"]),
        "remote-too-many-rules": remote(fetch=["refs/heads/a"] * 9),
        "follows-name": follows("a\n[core]"),
        "follows-remote": follows(remote="../x"),
        "follows-merge": follows(merge="main"),
        "module-name": {"module": "../x", "of": "shop", "url": git},
        "module-address": {"module": "x", "of": "shop", "url": "ext::sh -c x"},
        "unknown": {"hook": "post-checkout", "of": "shop"},
        "more-keys": {**folder("shop"), "run": True},
    }
    for name, url in bad_addresses().items():
        said[f"address-{name}"] = remote(url=url)
    said["address-to-push"] = remote(push=bad_addresses()["program"])
    return said


def bad_addresses():
    return {
        "program": "ext::sh -c touch% /tmp/x",
        "program-2": "fd::17/x",
        "path-like-a-program": "git@git.example.com::a", "path-with-a-user": "git@git.example.com:a@b",
        "with-password": "https://gardener:made-up@git.example.com/a",
        "with-user": "https://made-up-token@git.example.com/a",
        "with-password-for-ssh": "ssh://gardener:made-up@git.example.com/a",
        "with-password-for-ssh-2": "gardener:made-up@git.example.com:a",
        "with-question": "https://git.example.com/a?token=made-up",
        "with-new-line": "https://git.example.com/a\n\tfsmonitor = x",
        "with-hidden-new-line": "https://git.example.com/a%0Ahost=other.example.com",
        "with-quote": 'https://git.example.com/a"',
        "with-space": "https://git.example.com/a b",
        "host-like-an-option": "ssh://-oProxyCommand=x/a",
        "host-like-an-option-2": "-oProxyCommand=x:a",
        "path-like-an-option": "git@git.example.com:-x",
        "file": "file:///workspace/other",
        "path": "/workspace/other",
        "path-2": "../other",
        "disk": "C:/Users/gardener/shop",
        "nothing": "",
        "other": "rsync://git.example.com/a",
    }


def good_addresses():
    return [
        "https://git.example.com/a/b.git", "http://192.0.2.7:3000/a", "git://git.example.com/a", "https://git.example.com",
        "ssh://git@git.example.com:2222/a/b", "ssh://git.example.com/a", "git@git.example.com:a/b.git",
        "ssh://git@[2001:db8::1]/a", "https://[2001:db8::1]:8443/a",
        "git.example.com:a", "git@192.0.2.7:/srv/a.git", "https://git.example.com/@a/b%20c",
    ]  # fmt: skip


def hostile():
    """Bundles that are refused as soon as they are looked at, each for one reason."""
    found = {f"path-{name}": bundle([File(path, b"x")]) for name, path in bad_paths().items()}
    found.update((f"line-{name}", bundle(ONE, [said])) for name, said in bad_lines().items())
    line = ONE[0].line()
    head = json.loads(listing(ONE).split(b"\n")[0])
    found["path-run-in-git"] = bundle([File(HEAD_FILE.path, b"x", run=True)])
    found["path-private-at-home"] = bundle([File(archives.NOTE, b"x", private=True)])
    found["path-run-at-home"] = bundle([File(archives.NOTE, b"x", run=True)])
    found["path-settings-at-home"] = bundle([File("settings.json", b"{}")])
    lists = {
        "head-with-another-format": listing(ONE, format=1),
        "other-number-of-bytes": listing(ONE, bytes=3),
        "without-private": archives.lines(head, {key: line[key] for key in line if key != "private"}),
        "head-of-format-1": archives.listing(ONE),
        "format-1": archives.listing(ONE, format=2),
        "less-than-it-says": listing(ONE, files=2),
        "more-than-it-says": listing(ONE, [folder("shop", ONE)])[:-1] + b"\n" + archives.lines(folder("docs")),
        "more-below-zero": archives.lines({**head, "more": -1}, line),
        "line-of-a-file-behind": archives.lines({**head, "more": 1}, line, line),
        "line-is-a-list": listing(ONE, [["folder"]]),
        "line-is-no-json": archives.lines({**head, "more": 1}, line) + b"folder\n",
        "same-key-twice": archives.lines({**head, "more": 1}, line) + b'{"gone": "shop/a", "gone": "../x"}\n',
        "of-another-move": listing(ONE, move=MOVE[:-1] + "2"),
        "too-many-files": listing(ONE, files=20_001),
    }
    found["list-twice-the-same"] = bundle(ONE * 2)
    found.update((f"list-{name}", bundle(ONE, said=said)) for name, said in lists.items())
    return found


def misfits():
    """Bundles that are fine by themselves, and refused when all is compared, before anything is
    placed: each with one folder too little, or something that does not belong together."""
    git = [HEAD_FILE, *ONE]
    lib = File(f"{SHOP}/.git/modules/lib/HEAD", b"ref: refs/heads/main\n")
    tree = File(f"{SHOP}/.git/worktrees/one/HEAD", b"ref: refs/heads/one\n")
    module = repository("shop/lib", kind="module", of="shop", name="lib")
    worktree = repository("other", kind="worktree", of="shop", name="one")

    def shop(files, *more, links=0):
        return files, [folder("shop", files, links), *more]

    found = {
        "no-folder": (ONE, []),
        "one-file-more": (ONE, [folder("shop", ONE, files=2)]),
        "other-size": (ONE, [folder("shop", ONE, bytes=1)]),
        "one-link-more": shop(ONE, links=1),
        "folder-twice": (ONE, [folder("shop", ONE)] * 2),
        "folder-is-a-loose-file": ([File("workspace/shop", b"x")], [folder("shop")]),
        "git-without-repository": shop(git),
        "git-of-nobody": shop([*git, lib], repository("shop")),
        "git-of-nobody-2": shop([*git, tree], repository("shop")),
        "repository-without-head": shop(ONE, repository("shop")),
        "repository-twice": shop(git, repository("shop"), repository("shop")),
        "repository-in-no-folder": shop(
            [*git, File("workspace/docs/.git/HEAD", b"x")], repository("shop"), repository("docs")
        ),
        "repository-of-itself": shop([*git, lib], repository("shop"), {**module, "of": "shop/lib"}),
        "repository-of-none": shop([*git, lib], repository("shop"), {**module, "of": "shop/more"}),
        "own-with-another": shop(git, repository("shop", of="shop", name="x")),
        "own-with-a-name": shop(git, repository("shop", name="x")),
        "module-elsewhere": shop([*git, lib], repository("shop"), folder("docs"), {**module, "repository": "docs/lib"}),
        "module-has-a-file-as-git": shop([*git, lib, File(f"{SHOP}/lib/.git/HEAD", b"x")], repository("shop"), module),
        "modules-in-each-other": shop(
            [*git, lib, File(f"{SHOP}/.git/modules/lib/refs/HEAD", b"x")],
            repository("shop"), module, {**module, "repository": "shop/more", "name": "lib/refs"},
        ),
        "worktree-of-a-module": shop(
            [*git, lib, File(f"{SHOP}/.git/modules/lib/worktrees/one/HEAD", b"x")],
            repository("shop"), module, folder("other"), {**worktree, "of": "shop/lib"},
        ),
        "worktree-name-with-more": shop(
            [*git, File(f"{SHOP}/.git/worktrees/one/modules/x/HEAD", b"x")],
            repository("shop"), folder("other"), {**worktree, "name": "one/modules/x"},
        ),
        # Fine for a submodule called `lib/worktrees`, which there is not.
        "module-with-something-else": shop(
            [*git, lib, File(f"{SHOP}/.git/modules/lib/worktrees/refs/heads/b", b"x")], repository("shop"), module
        ),
        "two-with-one-git": shop(
            [*git, tree], repository("shop"), folder("other"), worktree, {**worktree, "repository": "shop/two"}
        ),
        "head-of-the-other-kind": shop(git, repository("shop", head="a" * 64)),
        "remote-twice": shop(git, repository("shop"), remote(), remote()),
        "remote-of-nobody": shop(ONE, remote()),
        "remote-of-a-worktree": shop([*git, tree], repository("shop"), folder("other"), worktree, remote(of="other")),
        "file-and-folder": shop([*ONE, File(f"{SHOP}/a/b", b"b")]),
        "file-and-link": shop(ONE, link("shop/a", "b"), links=1),
        "file-below-a-link": shop([File(f"{SHOP}/a/b", b"b")], link("shop/a", "c"), links=1),
        "repository-below-a-link": shop(git, repository("shop"), link("shop/lib", "a"), repository("shop/lib/x"), links=1),
        "link-twice": shop(ONE, link("shop/b", "a"), link("shop/b", "c"), links=1),
        "link-in-no-folder": shop(ONE, link("docs/b", "a")),
        "link-leads-out": shop(ONE, link("shop/b", "../docs"), links=1),
        "link-leads-out-and-back": shop(ONE, link("shop/b", "../shop/a"), links=1),
        "link-leads-out-deeper": shop([File(f"{SHOP}/x/y/a", b"a")], link("shop/x/y/b", "../../../a"), links=1),
        # Each part looks as if it stayed inside.
        "link-over-a-link-leads-out": shop(
            [File(f"{SHOP}/x/y/z/a", b"a")], link("shop/x/y/z/up", "../../.."), link("shop/x/b", "y/z/up/../secret"), links=2
        ),
        "link-over-a-folder-that-is-a-link": shop(
            [File(f"{SHOP}/x/y/a", b"a")], link("shop/d", "x"), link("shop/b", "d/../../secret"), links=2
        ),
        "gone-and-there": ([], [{"gone": "shop/a"}, folder("shop", ONE)]),
        "circle": (
            [
                *(File(f"workspace/{name}/.git/HEAD", b"ref: refs/heads/main\n") for name in "ab"),
                *(File(f"workspace/{name}/.git/worktrees/one/HEAD", b"ref: refs/heads/one\n") for name in "ab"),
            ],
            [
                *({"folder": name, "files": 2, "bytes": 41, "links": 0} for name in "ab"), repository("a"), repository("b"),
                repository("a/one", kind="worktree", of="b", name="one"), repository("b/one", kind="worktree", of="a", name="one"),
            ],
        ),
    }  # fmt: skip
    return {name: bundle(files, more) for name, (files, more) in found.items()}


def samples():
    """The files in web/moves/samples-2."""
    found = {"good-1.tar.gz": bundle(first_bundle()), "good-2.tar.gz": bundle(second_bundle(), second_more(), bundle=2)}
    found.update((f"hostile/{name}.tar.gz", data) for name, data in hostile().items())
    found.update((f"misfits/{name}.tar.gz", data) for name, data in misfits().items())
    return found


if __name__ == "__main__":
    for kind in ("hostile", "misfits"):
        (SAMPLES / kind).mkdir(parents=True, exist_ok=True)
    for sample, content in samples().items():
        (SAMPLES / sample).write_bytes(content)
    print(len(samples()), "samples", file=sys.stderr)
