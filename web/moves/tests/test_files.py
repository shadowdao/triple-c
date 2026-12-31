"""Tests of format 2, in which the files of a project come too: `triple-c-files` behind
`triple-c-move`, on directories that stand for ~/.claude and /workspace.

  python3 -I web/moves/tests/test_files.py           all but what needs a small disk
  ... -v TakeBack Kept.test_a_test ...               only these
  FILL_SMALL_DISK=yes ... --small-disk DIRECTORY     only that, on a disk of 64 MiB. **It fills it.**

What needs git is left out without it. It runs with any Python from 3.9 on: run.sh does that.
"""

import ast
import base64
import collections
import contextlib
import errno
import fcntl
import gzip
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import random
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time
import types
import unittest
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True


def load(name):
    loader = importlib.machinery.SourceFileLoader(name, str(HERE / f"{name}.py"))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


test_move, archives, desktop = load("test_move"), load("archives_2"), load("desktop")
PROGRAM = test_move.PROGRAM
SECOND = PROGRAM.parent / "triple-c-files"
FORMAT = test_move.FORMAT.parent / "2026-12-29-web-move-format-2.md"
File, MOVE, SHOP, Cut = archives.File, archives.MOVE, archives.SHOP, test_move.Cut
OTHER_MOVE = MOVE[:-1] + "2"
HAS_GIT = shutil.which("git")
needs_git = unittest.skipUnless(HAS_GIT, "there is no git")
CHANGES = ("open", "write", "mkdir", "rename", "remove", "link", "symlink", "rmdir", "ftruncate", "utime", "chmod", "fchmod")
git = desktop.git


def content(root):
    """All that is there but the program's own: folders, links and files."""
    found = {}
    for above, folders, files in os.walk(root):
        for name in (*folders, *files):
            path = f"{above}/{name}"
            inside = os.path.relpath(path, root)
            if inside.split("/")[0] == ".triple-c-moves":
                continue
            if os.path.islink(path):
                found[inside] = "-> " + os.readlink(path)
            elif os.path.isdir(path):
                found[inside] = None
            elif os.path.isfile(path):
                found[inside] = Path(path).read_bytes()
            else:
                found[inside] = "?"
    return found


class Test(test_move.Test):
    def setUp(self):
        self.base = None
        super().setUp()

    def fresh(self):
        self.base = self.base or self.root
        self.claude, self.workspace = self.base / "claude", self.base / "workspace"
        self.workspace.mkdir(exist_ok=True)
        kit = super().fresh()
        exec(compile(SECOND.read_text(), str(SECOND), "exec"), kit.__dict__)
        kit.WORKSPACE = str(self.workspace)
        return kit

    def anew(self):
        shutil.rmtree(self.claude)
        shutil.rmtree(self.workspace)
        self.fresh()

    def plan(self, **other):
        plan = {
            "format": 2, "from": "desktop", "project": "My Garden", "files": 1000, "bytes": 1 << 20, "memory": "beside",
            "workspace_files": 900, "workspace_bytes": 1 << 19, "largest": 1 << 20,
        }  # fmt: skip
        return json.dumps({**plan, **other})

    @property
    def waiting(self):
        return self.workspace / ".triple-c-moves" / MOVE

    @property
    def pieces(self):
        return self.waiting / "pieces"

    def send(self, data, number=1, length=1 << 20, move=MOVE):
        digest = hashlib.sha256(data).hexdigest()
        folder = self.workspace / ".triple-c-moves" / move / "pieces"
        for offset in range(0, len(data), length):
            piece = data[offset : offset + length]
            (folder / f"{number}.{digest}.{offset}.{len(piece)}").write_bytes(piece)
        return number, len(data), digest

    def bring(self, files, more=(), /, move=MOVE, **plan):
        """A move of one bundle, up to where it can be placed."""
        self.begin(move, **plan)
        self.unpack(archives.bundle(files, more, move=move), move=move)

    def copy(self, files, more=(), /, move=MOVE, **plan):
        self.bring(files, more, move, **plan)
        return self.works("place", move, 1)

    def folders(self, **folders):
        """Plain folders with these files, as a copy: `shop={"a": b"a"}`."""
        files = [File(f"workspace/{name}/{path}", data) for name, those in folders.items() for path, data in those.items()]
        return files, [archives.folder(name, files) for name in folders]

    def there(self):
        return content(self.workspace)

    def runs(self, files, **links):
        files, more = self.folders(shop=files)
        more = [archives.folder("shop", files, links=len(links))]
        more += (archives.link(f"shop/{path}", to) for path, to in links.items())
        self.copy(files, more, files=10_000, workspace_files=10_000, bytes=1 << 24, workspace_bytes=1 << 23)
        found = self.items()["shop"].get("runs", [])
        self.anew()
        return found

    def nothing_waits(self):
        self.assertFalse((self.workspace / ".triple-c-moves").exists())


class Format(Test):
    def test_the_samples_are_those_that_are_made_here(self):
        there = {str(path.relative_to(archives.SAMPLES)) for path in archives.SAMPLES.rglob("*.gz")}
        made = archives.samples()
        self.assertEqual(there, set(made))
        for name, data in made.items():
            self.assertEqual(gzip.decompress((archives.SAMPLES / name).read_bytes()), gzip.decompress(data), name)

    def test_the_good_samples_arrive_as_they_are(self):
        self.begin()
        for number in (1, 2):
            self.unpack((archives.SAMPLES / f"good-{number}.tar.gz").read_bytes(), number)
        self.assertEqual((self.there(), test_move.files(self.claude)), ({}, {}))
        answer = self.works("place", MOVE, 2)
        self.assertEqual(answer["counts"], {"conversation": {"placed": 1}, "file": {"placed": 1}, "folder": {"placed": 2}})
        there = self.there()
        items = self.items()
        name = "shop" if HAS_GIT else "shop-desktop"
        for file in archives.what_came()[1:]:
            path = file.path[len("workspace/") :].replace("shop/", name + "/", 1)
            if HAS_GIT or "/.git/" not in path:
                self.assertEqual(there[path], file.data, path)
        self.assertEqual(there[f"{name}/latest.sh"], "-> bin/new.sh")
        self.assertNotIn(f"{name}/draft.txt", there)
        self.assertEqual((there["docs/nothing"], items["docs"]["links"]), ("-> not-there", 1))
        if not HAS_GIT:
            self.assertEqual(items["shop"]["history"], {"repository": "shop", "why": "git"})
        else:
            self.assertEqual(there[f"{name}/.git/config"].decode(), CONFIG)
            found = {"head": archives.HEAD, "branch": "main", "branches": 1, "stashes": 0, "changed": 1, "new": 2}
            self.assertEqual(items["shop"]["git"], found)
            self.assertNotIn("differs", items["shop"])
        self.nothing_waits()
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {})

    def test_every_hostile_sample_is_refused_and_leaves_nothing(self):
        (self.workspace / "shop").mkdir()
        (self.workspace / "shop/mine").write_bytes(b"mine")
        before = content(self.root)
        for name, data in archives.hostile().items():
            with self.subTest(name):
                self.fresh()
                self.begin()
                answer = self.fails("refused", "unpack", MOVE, *self.send(data))
                self.assertNotIn("shop", json.dumps(answer))
                self.assertEqual(os.listdir(self.pieces), [])
                self.assertEqual(os.listdir(self.waiting / "bundles"), [])
                self.works("cancel", MOVE)
                shutil.rmtree(self.kit.MOVES)
                self.assertEqual(content(self.root), before)
                self.nothing_waits()

    def test_what_does_not_fit_together_is_refused_before_anything_is_placed(self):
        for name, data in archives.misfits().items():
            with self.subTest(name):
                self.begin()
                self.unpack(data)
                self.fails("refused", "place", MOVE, 1)
                self.assertEqual(self.works("state", MOVE)["state"], "sending")
                self.assertEqual((self.there(), content(self.claude)), ({}, {}))
                self.works("cancel", MOVE)
                self.nothing_waits()
                shutil.rmtree(self.kit.MOVES)

    def test_there_are_not_too_many_folders_or_repositories(self):
        for most in ("MOST_FOLDERS", "MOST_REPOSITORIES"):
            self.anew()
            setattr(self.kit, most, 1)
            self.bring(archives.first_bundle(), [
                *(archives.folder(name, archives.first_bundle()) for name in ("shop", "docs")),
                archives.repository("shop"), archives.repository("docs"),
            ])  # fmt: skip
            self.assertIn("too many", self.fails("refused", "place", MOVE, 1)["why"])

    def test_names_that_people_give_are_taken(self):
        names = [
            ".hidden", "-rf", " a ", "a\\x2db", "日本語/🧑‍🌾.md", "a..b", "...", "CON", "é" * 127, ".github/workflows/a.yml",
            ".gitignore", ".gitmodules", ".gitattributes", "git", "git~", ".gitx/a", "x.git/HEAD", "a\u202eb", '"quoted" $(a) `b`',
        ]  # fmt: skip
        files, more = self.folders(**{"My Shop (2)": {name: name.encode() for name in names}})
        self.copy(files, more)
        self.assertEqual({name: data for name, data in self.there().items() if data is not None},
                         {f"My Shop (2)/{name}": name.encode() for name in names})  # fmt: skip

    def test_addresses(self):
        for url in archives.good_addresses():
            self.assertTrue(self.kit.is_address(url), url)
        for url in archives.bad_addresses().values():
            self.assertFalse(self.kit.is_address(url), url)

    def test_the_document_has_every_word(self):
        text = FORMAT.read_text()
        kit = self.kit
        for shape in (kit.Files.PLAN, kit.Files.HEAD, *kit.Files.MORE.values()):
            for key in shape:
                self.assertIn(f"`{key}`", text, key)
        kinds = ("claude-" + kind for kind in kit.BY_CONTENT.values())
        for word in (*(word for word, _ in kit.RUNS), *kinds, "bare-repository", "look", *kit.Files.answer()):
            self.assertIn(f"`{word}", text, word)
        self.assertIn(f"{kit.MOST_FOLDERS:,} folders", text)
        self.assertIn(f"{kit.MOST_INSIDE:,}", text)
        reasons = set(re.findall(r'(?:why=|why = |"why": |"words": \[)"([a-z-]+)"', SECOND.read_text()))
        self.assertLessEqual({"in-use", "given-up", "lost", "index", "replace", "repository"}, reasons)
        for word in (*reasons, *kit.OF_REPOSITORY, "history", "differs_more", "steps", "left", "rest", "gone", "tie", "memory", "time"):
            self.assertIn(f"`{word}`", text, word)

    def test_it_is_written_for_old_pythons_too(self):
        ast.parse(SECOND.read_text(), feature_version=(3, 8))

    def test_it_runs_as_the_document_says(self):
        run = FORMAT.read_text().split("```python\n")[1].split("\n```")[0]
        packed = {
            name: base64.b64encode(zlib.compress(path.read_bytes(), 9)).decode()
            for name, path in {"MOVE": PROGRAM, "MOVE_FILES": SECOND}.items()
        }
        for text in packed.values():
            self.assertLess(len(text), 100 * 1024)
        # Three times in a request, and a list as an answer: what the service has room for today.
        self.assertLess(3 * sum(map(len, packed.values())) + 8 * 48 * 1024 + 16 * 1024, 640 * 1024)
        for environment, formats in ((packed, [1, 2]), ({"MOVE": packed["MOVE"]}, [1])):
            plan = test_move.Test.plan(self, format=3)
            done = subprocess.run(
                [sys.executable, "-I", "-c", run, "begin", MOVE, plan], env=environment, capture_output=True, text=True, timeout=60
            )  # fmt: skip
            answer = json.loads(done.stdout)
            self.assertEqual((answer["error"], done.returncode, done.stderr), ("other-format", 1, ""))
            self.assertEqual(answer["formats"], formats)


CONFIG = """[core]
\trepositoryformatversion = 0
\tfilemode = true
\tbare = false
\tlogallrefupdates = true
[remote "origin"]
\turl = "https://git.example.com/shop.git"
\tfetch = "+refs/heads/*:refs/remotes/origin/*"
[branch "main"]
\tremote = "origin"
\tmerge = "refs/heads/main"
\trebase = true
"""


class OldAndNew(Test):
    def alone(self):
        """The first part without the second, as the service sends it today."""
        kit = test_move.Test.fresh(self)
        self.assertEqual((kit.FORMATS, kit.FORMS, kit.MORE_VERBS), ((1,), {}, {}))
        return kit

    def test_without_the_second_part_only_format_1_is_offered(self):
        self.alone()
        answer = self.works("state")
        self.assertEqual(set(answer), {"ok", "version", "formats", "free", "conversations", "memory", "moves"})
        self.assertEqual(answer["formats"], [1])
        # Word for word as before there was another format.
        self.fails("usage", "begin", MOVE, self.plan())
        self.fails("usage", "begin", MOVE, '{"format": 3}')
        self.assertEqual(self.fails("other-format", "begin", MOVE, test_move.Test.plan(self, format=2))["formats"], [1])
        self.fails("usage", "look", '["shop"]')
        self.assertEqual(self.there(), {})

    def test_a_move_of_format_1_is_as_before_with_both_parts(self):
        plan = test_move.Test.plan(self)
        one = test_move.archives
        for alone in (True, False):
            if alone:
                self.alone()
            answer = self.works("begin", MOVE, plan)
            data = one.bundle(one.first_bundle())
            pieces = self.claude / ".triple-c-moves" / MOVE / "pieces"
            digest = hashlib.sha256(data).hexdigest()
            # A list of the other format is none, nor one that only says so.
            for other in (archives.bundle(archives.ONE, archives.second_more()), one.bundle(one.SHORT, format=2)):
                (pieces / f"1.{hashlib.sha256(other).hexdigest()}.0.{len(other)}").write_bytes(other)
                self.fails("refused", "unpack", MOVE, 1, len(other), hashlib.sha256(other).hexdigest())
            (pieces / f"1.{digest}.0.{len(data)}").write_bytes(data)
            self.works("unpack", MOVE, 1, len(data), digest)
            answer = self.works("place", MOVE, 1)
            self.assertNotIn("workspace_free", answer)
            self.assertEqual(test_move.files(self.claude), {file.path: file.data for file in one.first_bundle()})
            self.works("take-back", MOVE)
            self.assertEqual(self.there(), {})
            self.assertFalse((self.workspace / ".triple-c-moves").exists())
            self.anew()

    def test_an_older_service_leaves_a_move_of_the_new_format_alone(self):
        files, more = self.folders(shop={"a": b"a"})
        self.bring(files, more)
        self.alone()
        for call in (["state", MOVE], ["place", MOVE, 1], ["take-back", MOVE], ["unpack", MOVE, 1, 5, "a" * 64], ["state", MOVE, "items", 0]):
            self.assertEqual(self.fails("other-format", *call)["formats"], [1])
        self.fresh()
        self.works("place", MOVE, 1)
        kept = sorted(os.listdir(self.claude / ".triple-c-moves" / MOVE))
        self.alone()
        self.works("state")
        self.assertEqual(sorted(os.listdir(self.claude / ".triple-c-moves" / MOVE)), kept)
        self.fresh()
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {})

    def test_an_older_service_can_cancel_it_and_the_new_one_clears_the_rest(self):
        self.bring(*self.folders(shop={"a": b"a"}))
        self.alone()
        self.assertEqual(self.works("cancel", MOVE)["state"], "cancelled")
        self.assertTrue(self.waiting.exists())
        self.fresh()
        self.works("state")
        self.nothing_waits()

    def test_after_seven_silent_days_either_of_them_ends_it(self):
        for is_older in (False, True):
            self.bring(*self.folders(shop={"a": b"a"}))
            if is_older:
                self.alone()
            real = time.time
            self.kit.time = types.SimpleNamespace(**{**vars(time), "time": lambda: real() + 6 * 24 * 3600})
            self.works("state")
            self.assertEqual(self.works("state")["moves"][0]["state"], "sending")
            self.kit.time.time = lambda: real() + 8 * 24 * 3600
            self.works("state")
            self.assertEqual(self.works("state")["moves"][0]["state"], "cancelled")
            self.fresh()
            self.works("state")
            self.nothing_waits()
            self.anew()

    def test_what_nobody_knows_is_removed_after_a_day(self):
        self.begin()
        os.remove(self.claude / ".triple-c-moves" / MOVE / "state.json")
        self.works("state")
        self.assertTrue(self.waiting.exists())
        for path in (self.waiting, self.claude / ".triple-c-moves" / MOVE):
            for one in (*path.rglob("*"), path):
                os.utime(one, (1, 1))
        self.works("state")
        self.nothing_waits()


class Calls(Test):
    def test_a_wrong_call_is_told_from_a_failure(self):
        for arguments in (
            ["look"], ["look", "[]"], ["look", "x"], ["look", '"shop"'], ["look", '["../x"]'], ["look", '[".git"]'], ["look", "[1]"],
            ["look", '["a/b"]'], ["look", "[" * 3000], ["begin", MOVE, self.plan(workspace_files=1001)],
            ["begin", MOVE, self.plan(workspace_bytes=1 << 21)], ["begin", MOVE, self.plan(more=1)],
        ):  # fmt: skip
            with self.subTest(arguments):
                self.fails("usage", *arguments)
        self.assertFalse((self.workspace / ".triple-c-moves").exists())

    def test_it_says_which_names_are_taken(self):
        for name in ("empty", "full", "full-desktop", "twice", "twice-desktop", "twice-desktop-2"):
            (self.workspace / name).mkdir()
            if name != "empty":
                (self.workspace / name / "a").write_bytes(b"a")
        (self.workspace / "file").write_bytes(b"")
        (self.workspace / "link").symlink_to("empty")
        (self.workspace / "broken").symlink_to("nowhere")
        for n in range(100):
            (self.workspace / self.kit.beside("all", n)).write_bytes(b"")
        names = ["nothing", "empty", "full", "twice", "file", "link", "broken", "all"]
        self.assertEqual(self.works("look", json.dumps(names))["places"], [0, 0, 2, 3, 1, 1, 1, None])

    def test_pieces_wait_in_the_workspace(self):
        self.begin()
        data = archives.bundle(archives.ONE)
        _, size, digest = self.send(data, length=100)
        self.assertEqual(self.works("state", MOVE, 1, digest)["received"], size)
        self.assertFalse((self.claude / ".triple-c-moves" / MOVE / "pieces").exists())
        self.assertGreater(self.works("state", MOVE)["workspace_free"], 0)

    def test_our_own_folder_is_no_link(self):
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "mine").write_bytes(b"mine")
        (self.workspace / ".triple-c-moves").symlink_to(outside)
        self.fails("failed", "begin", MOVE, self.plan())
        self.works("state")
        os.remove(self.workspace / ".triple-c-moves")
        self.bring(*self.folders(shop={"a": b"a"}))
        (self.workspace / ".triple-c-moves").rename(self.root / "ours")
        (outside / MOVE / "pieces").mkdir(parents=True)
        (outside / MOVE / "pieces/mine").write_bytes(b"mine")
        (self.workspace / ".triple-c-moves").symlink_to(outside)
        self.fails("failed", "place", MOVE, 1)
        self.works("cancel", MOVE)
        self.assertEqual((outside / MOVE / "pieces/mine").read_bytes(), b"mine")
        shutil.rmtree(outside / MOVE)
        os.remove(self.workspace / ".triple-c-moves")
        for part in ("", "/pieces", "/bundles", "/trees"):
            with self.subTest(part):
                shutil.rmtree(self.kit.MOVES, ignore_errors=True)
                self.bring(*self.folders(shop={"a": b"a"}))
                there = Path(f"{self.waiting}{part}")
                if there.exists():
                    there.rename(self.root / f"away{len(part)}")
                there.symlink_to(outside)
                self.fails("failed", "place", MOVE, 1)
                self.works("cancel", MOVE)
                self.assertEqual(content(outside), {"mine": b"mine"})
                with contextlib.suppress(FileNotFoundError):
                    os.remove(self.waiting)


class Names(Test):
    """What is there stays as it is."""

    def test_a_folder_takes_the_place_of_nothing_or_of_an_empty_one(self):
        for prepare in (lambda path: None, lambda path: path.mkdir()):
            prepare(self.workspace / "shop")
            self.copy(*self.folders(shop={"a": b"a", "b/c": b"c"}))
            self.assertEqual(self.there(), {"shop": None, "shop/a": b"a", "shop/b": None, "shop/b/c": b"c"})
            self.assertEqual({key: self.items()["shop"].get(key) for key in ("status", "to", "why")},
                             {"status": "placed", "to": None, "why": None})  # fmt: skip
            self.nothing_waits()
            self.anew()

    def test_a_folder_goes_beside_whatever_else_is_there(self):
        def full(path):
            path.mkdir()
            (path / "mine").write_bytes(b"mine")

        for prepare in (full, lambda path: path.write_bytes(b"mine"), lambda path: path.symlink_to("nowhere"), os.mkfifo,
                        lambda path: (full(self.workspace / "other"), path.symlink_to("other"))):  # fmt: skip
            prepare(self.workspace / "shop")
            before = self.there()
            self.copy(*self.folders(shop={"a": b"a"}))
            self.assertEqual(self.there(), {**before, "shop-desktop": None, "shop-desktop/a": b"a"})
            item = self.items()["shop"]
            self.assertEqual((item["status"], item["to"], item["why"]), ("placed", "shop-desktop", "taken"))
            self.works("take-back", MOVE)
            self.assertEqual(self.there(), before)
            self.anew()

    def test_a_folder_that_appears_in_the_last_moment_stays(self):
        real, seen = os.rename, []

        def late(source, target, **more):
            if str(target).endswith(("/shop", "/shop-desktop")) and len(seen) < 2:
                seen.append(target)
                Path(target).mkdir()
                (Path(target) / "mine").write_bytes(b"mine")
            return real(source, target, **more)

        self.kit.os.rename = late
        self.copy(*self.folders(shop={"a": b"a"}))
        self.assertEqual({path: data for path, data in self.there().items() if data},
                         {"shop/mine": b"mine", "shop-desktop/mine": b"mine", "shop-desktop-2/a": b"a"})  # fmt: skip
        self.assertEqual(self.items()["shop"]["to"], "shop-desktop-2")

    def test_a_link_that_appears_in_the_last_moment_is_not_followed(self):
        outside = self.root / "outside"
        outside.mkdir()
        real = os.rename

        def late(source, target, **more):
            if str(target).endswith("/shop") and not os.path.lexists(target):
                Path(target).symlink_to(outside)
            return real(source, target, **more)

        self.kit.os.rename = late
        self.copy(*self.folders(shop={"a": b"a"}))
        self.assertEqual(os.listdir(outside), [])
        self.assertEqual(self.items()["shop"]["to"], "shop-desktop")

    def test_if_no_name_is_free_it_is_told_and_the_rest_comes(self):
        for n in range(100):
            (self.workspace / self.kit.beside("shop", n)).write_bytes(b"")
        before = self.there()
        self.copy(*self.folders(shop={"a": b"a"}, docs={"b": b"b"}))
        self.assertEqual(self.there(), {**before, "docs": None, "docs/b": b"b"})
        item = self.items()["shop"]
        self.assertEqual((item["status"], item["why"], "to" in item), ("failed", "in-the-way", False))
        self.nothing_waits()

    def test_loose_files_only_come_where_nothing_is(self):
        files = [File(f"workspace/{name}", b"new") for name in ("free", "same", "other", "link", "folder", "CLAUDE.md")]
        (self.workspace / "same").write_bytes(b"new")
        (self.workspace / "other").write_bytes(b"old")
        (self.workspace / "link").symlink_to("same")
        (self.workspace / "folder").mkdir()
        before = self.there()
        answer = self.copy([*files, File("CLAUDE.md", b"new")])
        self.assertEqual(answer["counts"]["file"], {"placed": 2, "same": 1, "kept": 3})
        self.assertEqual(self.there(), {**before, "free": b"new", "CLAUDE.md": b"new"})
        self.assertEqual((self.workspace / "free").stat().st_nlink, 1)
        (self.workspace / "CLAUDE.md").write_bytes(b"worked")
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {**before, "CLAUDE.md": b"worked"})
        # Two things of one name, of which each says what became of it.
        items = self.works("state", MOVE, "items", 0)["items"]
        self.assertEqual([(one["kind"], one["back"]) for one in items if one["name"] == "CLAUDE.md"],
                         [("instructions", "removed"), ("file", "stayed")])  # fmt: skip


class Content(Test):
    def test_rights_and_times(self):
        soon = int(time.time()) + 10_000
        files = [
            File(f"{SHOP}/a", b"a"), File(f"{SHOP}/run", b"a", run=True), File(f"{SHOP}/key", b"a", private=True),
            File(f"{SHOP}/both", b"a", run=True, private=True), File(f"{SHOP}/soon", b"a", soon), File("workspace/loose", b"a"),
        ]  # fmt: skip
        self.copy(files, [archives.folder("shop", files)])
        modes = {"a": 0o644, "run": 0o755, "key": 0o600, "both": 0o700, "": 0o755, "../loose": 0o644}
        for name, mode in modes.items():
            self.assertEqual(stat.S_IMODE((self.workspace / "shop" / name).stat().st_mode), mode, name)
        self.assertEqual((self.workspace / "shop/a").stat().st_mtime, archives.TIME)
        self.assertLess((self.workspace / "shop/soon").stat().st_mtime, soon - 5000)

    def test_a_file_that_came_again_counts_and_one_that_is_gone_does_not(self):
        first = [File(f"{SHOP}/{name}", b"old") for name in "abcd"]
        second = [File(f"{SHOP}/a", b"new"), File(f"{SHOP}/b", b"new")]
        third = [File(f"{SHOP}/c", b"newer")]
        came = [second[0], third[0]]
        self.begin()
        wrong = [archives.folder("shop", first), archives.link("shop/old", "a")]
        for number, (files, more) in enumerate((
            (first, wrong), (second, [{"gone": "shop/d"}, {"gone": "shop/never"}, *wrong]),
            (third, [{"gone": "shop/b"}, archives.folder("shop", came)]),
        ), 1):  # fmt: skip
            self.unpack(archives.bundle(files, more, bundle=number), number)
        self.works("place", MOVE, 3)
        self.assertEqual(self.there(), {"shop": None, "shop/a": b"new", "shop/c": b"newer"})

    def test_links(self):
        files = [File(f"{SHOP}/{path}", b"x") for path in ("a", "deep/er/b")]
        good = {"to-a": "a", "deep/up": "../a", "deep/er/top": "../..", "dir": "deep/er", "over": "dir/../er/b", "chain": "to-a", "dots": "./deep//er/."}
        # Git would call them removed if they did not come, and nobody gets out over them.
        dead = {"nothing": "no", "through": "a/b", "round": "round", "round-1": "round-2", "round-2": "round-1", "over-nothing": "nothing"}
        links = [archives.link(f"shop/{path}", to) for path, to in {**good, **dead}.items()]
        self.copy(files, [archives.folder("shop", files, links=len(links)), *links])
        there = self.there()
        self.assertEqual({path[5:]: to[3:] for path, to in there.items() if isinstance(to, str)}, {**good, **dead})
        for path in good:
            self.assertTrue((self.workspace / "shop" / path).exists(), path)
        self.assertEqual(self.items()["shop"]["links"], len(good) + len(dead))

    def test_a_chain_of_links_ends_where_the_kernel_ends_it(self):
        files = [File(f"{SHOP}/a", b"x")]
        links = {f"l{n}": f"l{n + 1}" for n in range(1, 45)} | {"l45": "a"}
        self.copy(files, [archives.folder("shop", files, links=45), *(archives.link(f"shop/{path}", to) for path, to in links.items())])
        project = types.SimpleNamespace(links={f"shop/{path}": to for path, to in links.items()}, files={"shop": {"shop/a": 1}}, folders_of={"shop": {"shop"}})
        leads = self.kit.Project.follow_links(project)
        for path in links:
            # Linux counts links twice if it has to begin again, because something else has changed a folder.
            is_there = any((self.workspace / "shop" / path).exists() for _ in range(10))
            self.assertEqual(leads[f"shop/{path}"], "shop/a" if is_there else None, path)
        self.assertEqual(sum(to is None for to in leads.values()), 5)

    def test_links_lead_where_the_kernel_goes(self):
        """Any links, compared with what is on the disk."""
        chance = random.Random(8)
        for turn in range(300):
            above = self.root / f"links-{turn}"
            folders, files, links = {"shop", "shop/d", "shop/d/e"}, {"shop/a", "shop/d/b", "shop/d/e/c"}, {}
            for path in sorted(folders):
                (above / path).mkdir(parents=True, exist_ok=True)
            for path in files:
                (above / path).write_bytes(b"")
            for number in range(8):
                parts = [chance.choice(["a", "b", "d", "e", ".", "..", "", *(f"l{one}" for one in range(8))]) for _ in range(chance.randint(1, 4))]
                path, to = f"{chance.choice(sorted(folders))}/l{number}", "/".join(parts).lstrip("/") or "."
                links[path] = to
                (above / path).symlink_to(to)
            for path, to in links.items():
                one = types.SimpleNamespace(links=links, files={"shop": dict.fromkeys(files)}, folders_of={"shop": folders})
                try:
                    lead = self.kit.Project.follow_links(one)[path]
                except self.kit.Stop:
                    # Refused as a whole, since one of them leads out.
                    break
                there = above / path
                self.assertEqual(lead, os.path.relpath(os.path.realpath(there), above) if os.path.exists(there) else None, (links, path, to))

    def test_nobody_gets_out_behind_more_links_than_the_kernel_follows(self):
        files = [File(f"{SHOP}/a", b"x")]
        chain = {"l0": "l1/../../../OUT", **{f"l{n}": f"l{n + 1}" for n in range(1, 44)}, "l44": "a"}
        for links in (chain, {"round": "round/../../../OUT"}):
            self.bring(files, [archives.folder("shop", files, links=len(links)), *(archives.link(f"shop/{path}", to) for path, to in links.items())])
            self.fails("refused", "place", MOVE, 1)
            self.works("cancel", MOVE)
            self.anew()

    def test_links_that_would_take_for_ever_are_refused(self):
        self.kit.MOST_STEPS = 10_000
        links = [archives.link(f"shop/{n}", "/".join(["."] * 400) + "/a") for n in range(50)]
        files = [File(f"{SHOP}/a", b"")]
        self.bring(files, [archives.folder("shop", files, links=50), *links])
        self.fails("refused", "place", MOVE, 1)

    def test_what_can_run_something_is_told(self):
        paths = {
            ".claude/settings.json": "claude-settings", "a/.claude/settings.local.json": "claude-settings", ".mcp.json": "mcp",
            "b/.vscode/tasks.json": "vscode-tasks", ".envrc": "envrc", "mise.toml": "mise",
            "a/.mise.toml": "mise", "a/x.code-workspace": "code-workspace",
        }  # fmt: skip
        for path, word in paths.items():
            self.copy(*self.folders(shop={path: b"{}", "x.mcp.json": b"", ".vscode/other.json": b"", "HEAD": b"", "amise.toml": b""}))
            self.assertEqual(self.items()["shop"]["runs"], [word])
            self.anew()
        self.copy(*self.folders(shop={"x/HEAD": b"", "x/objects/a": b"", "x/refs/heads/a": b"", "objects/a": b"", "HEAD": b""}))
        self.assertEqual(self.items()["shop"]["runs"], ["bare-repository"])
        self.anew()
        head = b"---\nname: x\nhooks: {}\n---\n"
        for path, data, words in (
            (".claude/skills/a/SKILL.md", head, ["claude-skill"]), (".claude/skills/a/skill.MD", b"!`date`", ["claude-skill"]),
            (".claude/skills/a/other.md", head, []), (".claude/skills/a/SKILL.md", b"Water", []), ("x/.claude/agents/a/b.md", head, ["claude-agent"]),
            (".claude/agents/b.md", b"!`date`", []), (".claude/agents/b.txt", head, []), (".claude/commands/b.md", b"!`date`", ["claude-command"]),
            (".claude/commands/b.md", b"a" * ((1 << 20) + 1), ["claude-command"]), ("commands/b.md", head, []), ("skills/SKILL.md", head, []),
        ):  # fmt: skip
            self.assertEqual(self.runs({path: data}), words, path)
        self.assertEqual(self.runs({"b/x": head, "c": b""}, **{".claude": "a", "a/commands": "../b", "b/y.md": "x"}), ["claude-command"])
        self.assertEqual(self.runs({"b/x.md": head, "c/z": b""}, **{".claude/commands/d": "../../c", "c/e": "../b"}), ["claude-command"])
        files = [File("workspace/shop/.claude/skills/a/go", b"", run=True)]
        self.copy(files, [archives.folder("shop", files)])
        self.assertEqual(self.items()["shop"]["runs"], ["claude-skill"])
        self.anew()
        files = [File("workspace/.mcp.json", b"{}")]
        self.copy(files)
        self.assertEqual(self.items()[".mcp.json"]["runs"], ["mcp"])

    def test_what_has_changed_on_the_disk_meanwhile_is_not_placed(self):
        self.bring([*self.folders(shop={"a": b"a", "b": b"b"})[0], File("workspace/loose", b"c")], self.folders(shop={"a": b"a", "b": b"b"})[1])
        for number in (1, 2):
            (self.waiting / f"bundles/1/{number}").write_bytes(b"?")
        self.works("place", MOVE, 1)
        self.assertEqual(self.there(), {})
        self.assertEqual({item["why"] for item in self.items().values()}, {"damaged"})
        self.nothing_waits()


def fill(place):
    """A repository with a bit of everything."""
    git(place, "init", "-q", "-b", "main")
    for name in ("a", "b", "gone", "key.env", "run"):
        (place / name).write_text(f"{name}\n" * 20)
    (place / "run").chmod(0o755)
    (place / "dir").mkdir()
    (place / "dir/c").write_text("c\n")
    (place / "to-c").symlink_to("dir/c")
    (place / ".gitignore").write_text("ignored\n")
    git(place, "add", ".")
    git(place, "commit", "-q", "-m", "First")
    git(place, "tag", "-a", "v1", "-m", "One")
    git(place, "branch", "other")
    (place / "b").write_text("changed\n")
    git(place, "stash")
    (place / "a").write_text("changed\n")
    git(place, "commit", "-q", "-am", "Second")
    git(place, "gc", "-q")
    (place / "dir/c").write_text("staged\n")
    git(place, "add", "dir/c")
    (place / "b").write_text("not staged\n")
    (place / "gone").unlink()
    (place / "new file").write_text("new\n")
    (place / "ignored").write_text("ignored\n")
    git(place, "remote", "add", "origin", "https://git.example.com/shop.git")
    git(place, "config", "branch.main.remote", "origin")
    git(place, "config", "branch.main.merge", "refs/heads/main")


def looks(place):
    """What somebody sees in a repository."""
    return {
        what: desktop.asks(place, *what.split())
        for what in (
            "status --porcelain=v1 --branch --untracked-files=all", "log --all --oneline --decorate", "stash list", "stash show -p",
            "diff", "diff --cached", "reflog", "branch -vv", "remote -v", "for-each-ref", "ls-files -s",
        )
    }  # fmt: skip


class Desk(Test):
    """With folders on a desktop, and the app that looks at them."""

    def setUp(self):
        super().setUp()
        self.desktop = self.root / "desktop"
        (self.desktop / "shop").mkdir(parents=True)

    def take(self, **more):
        found = desktop.Desktop(archives, self.desktop, **more)
        return found.files, found.more

    def now(self, more):
        """The files as they are now, with what was said before."""
        files = desktop.Desktop(archives, self.desktop, says=False).files
        return files, [archives.folder(one["folder"], files, links=one["links"]) if "folder" in one else one for one in more]

    def arrives(self, *names, **more):
        """All of it, with nothing that differs."""
        files, said = self.take(**more)
        self.copy(files, said, bytes=1 << 24, workspace_bytes=1 << 23)
        for name in names:
            item = self.items()[name]
            self.assertEqual((item["status"], item.get("to"), item.get("differs")), ("placed", None, None), item)
        self.nothing_waits()

    def goes_back(self):
        """Also when somebody has only looked."""
        for path in self.workspace.rglob(".git"):
            subprocess.run(["git", "status"], cwd=path.parent, env=dict(desktop.ENVIRONMENT, GIT_OPTIONAL_LOCKS="1"), check=True, capture_output=True)
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), {})
        self.nothing_waits()

    def with_worktrees(self):
        shop = self.desktop / "shop"
        fill(shop)
        git(shop, "worktree", "add", "-q", str(self.desktop / "fix"), "-b", "fix")
        git(shop, "worktree", "add", "-q", str(shop / ".claude/worktrees/in"), "-b", "in")
        for place in (self.desktop / "fix", shop / ".claude/worktrees/in"):
            (place / "a").write_text("fixed\n")
            (place / "more").write_text("more\n")
        return shop

    def works_as_worktree(self, name, shop="shop"):
        there = self.workspace / name
        self.assertEqual(git(there, "status", "--porcelain"), " M a\n?? more\n")
        self.assertIn(str(there), git(self.workspace / shop, "worktree", "list"))
        self.assertEqual(git(self.workspace / shop, "worktree", "prune", "-v"), "")


@needs_git
class RealGit(Desk):
    def test_the_rest_of_a_repository_can_be_taken_back_again_with_its_index(self):
        """Git cannot read an index any more when half of the `.git` is gone. Then it has to be the
        one that was there when the first thing was removed."""
        fill(self.desktop / "shop")
        files, more = self.take()
        index, ends = self.workspace / "shop/.git/index", collections.Counter()
        # The folders in `.git` go first, and what lies directly in it after them.
        for step in range(1, 1_000, 3):
            for is_changed in (False, True):
                self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                real, seen = os.remove, [0]

                def cut(path, *, real=real, seen=seen, last=step, **others):
                    seen[0] += "/gone/" in str(path)
                    if seen[0] == last:
                        raise Cut
                    return real(path, **others)

                self.kit.os.remove = cut
                with contextlib.suppress(Cut):
                    self.call("take-back", MOVE)
                self.fresh()
                if seen[0] < step:
                    break
                self.works("cancel", MOVE)
                is_half = index.exists() and not (index.parent / "refs").exists()
                if is_changed and not is_half:
                    self.anew()
                    continue
                if is_changed:
                    index.write_bytes(index.read_bytes()[:-1] + b"?")
                before = self.there()
                answer = self.works("take-back", MOVE)
                with self.subTest(step, is_changed=is_changed):
                    stays = {path: data for path, data in before.items() if path.split("/")[0] == "shop"} if is_changed else {}
                    self.assertEqual((answer["back"]["stayed"], self.there()), (int(is_changed), stays))
                ends[is_half, is_changed] += 1
                self.anew()
            if seen[0] < step:
                break
        self.assertTrue(ends[True, False] and ends[True, True] and ends[False, False], ends)

    def test_a_worktree_can_go_after_its_repository_when_that_was_given_up_in_between(self):
        self.with_worktrees()
        self.arrives("shop", "fix")
        real = self.kit.finish_group

        def one(log, names):
            real(log, names[:1])
            raise Cut

        self.kit.finish_group = one
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.works("cancel", MOVE)
        kept = [name for name, item in self.items().items() if item.get("back") == "stayed"]
        self.assertTrue(kept)
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), {})

    def test_a_repository_comes_with_all_that_is_not_committed(self):
        fill(self.desktop / "shop")
        self.arrives("shop", left_out=["shop/ignored"])
        there, here = self.workspace / "shop", self.desktop / "shop"
        self.assertEqual(looks(there), looks(here))
        self.assertEqual(git(there, "fsck", "--strict"), "")
        item = self.items()["shop"]
        self.assertEqual((item["git"]["changed"], item["git"]["new"], item["git"]["stashes"], item["git"]["branches"]), (3, 1, 1, 2))
        # The index was rewritten, and nothing else.
        self.goes_back()

    def test_a_key_that_is_left_out_is_no_difference(self):
        fill(self.desktop / "shop")
        self.arrives("shop", left_out=["shop/ignored", "shop/key.env", "shop/new file"])
        self.assertIn(" D key.env", git(self.workspace / "shop", "status", "--porcelain"))
        self.assertEqual(self.items()["shop"]["git"]["new"], 0)

    def test_files_can_come_without_the_history(self):
        fill(self.desktop / "shop")
        self.arrives("shop", without_git=["shop"])
        self.assertFalse((self.workspace / "shop/.git").exists())
        self.assertEqual(self.items()["shop"]["repositories"], 0)
        self.goes_back()

    def test_other_kinds_of_repositories(self):
        def detached(place):
            fill(place)
            git(place, "stash", "-u")
            git(place, "checkout", "-q", "--detach", "HEAD~1")

        def new(place):
            git(place, "init", "-q", "-b", "main")
            (place / "a").write_text("a")

        def long_digits(place):
            git(place, "init", "-q", "-b", "main", "--object-format=sha256")
            (place / "a").write_text("a")
            git(place, "add", "a")
            git(place, "commit", "-q", "-m", "First")

        def shallow(place):
            fill(self.root / "origin")
            git(self.root, "clone", "-q", "--depth=1", f"file://{self.root}/origin", str(place))
            self.assertTrue((place / ".git/shallow").exists())

        def split(place):
            fill(place)
            git(place, "update-index", "--split-index")
            (place / "more").write_text("more")
            git(place, "add", "more", GIT_OPTIONAL_LOCKS="1")
            self.assertTrue(list((place / ".git").glob("sharedindex.*")))

        def windows(place):
            git(place, "init", "-q", "-b", "main")
            git(place, "config", "core.autocrlf", "true")
            git(place, "config", "core.filemode", "false")
            (place / "a").write_bytes(b"a\r\n")
            git(place, "add", "a")
            git(place, "commit", "-q", "-m", "First")
            (place / "a").chmod(0o755)

        (self.root / "origin").mkdir()
        for kind in (detached, new, long_digits, shallow, split, windows):
            self.anew()
            self.desktop = self.root / kind.__name__
            (self.desktop / "shop").mkdir(parents=True)
            with self.subTest(kind.__name__):
                kind(self.desktop / "shop")
                self.arrives("shop")
                if kind is not new:
                    self.assertEqual(git(self.workspace / "shop", "status", "--porcelain"), git(self.desktop / "shop", "status", "--porcelain"))
                self.goes_back()

    def with_submodule(self):
        lib, shop = self.root / "lib", self.desktop / "shop"
        lib.mkdir()
        fill(lib)
        git(lib, "stash", "-u")
        fill(shop)
        git(shop, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", "--name", "a/lib", str(lib), "vendor/lib")
        git(shop, "commit", "-q", "-m", "With a library")
        inner = shop / "vendor/lib"
        git(inner, "checkout", "-q", "-b", "mine")
        (inner / "a").write_text("mine\n")
        return shop

    def test_a_submodule_with_work_of_its_own(self):
        shop = self.with_submodule()
        files, more = self.take()
        more.append({"module": "a/lib", "of": "shop", "url": "https://git.example.com/lib.git"})
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        item = self.items()["shop"]
        self.assertEqual((item.get("to"), item.get("differs"), item["repositories"]), (None, None, 2))
        there = self.workspace / "shop"
        self.assertEqual(looks(there / "vendor/lib")["diff"], looks(shop / "vendor/lib")["diff"])
        for command in (["status", "--porcelain"], ["submodule", "status"]):
            self.assertEqual(git(there, *command), git(shop, *command), command)
        self.assertEqual(git(there, "config", "submodule.a/lib.url").strip(), "https://git.example.com/lib.git")
        self.goes_back()

    def test_a_submodule_that_was_not_fetched_does_not_look_removed(self):
        self.with_submodule()
        shop = self.desktop / "clone"
        git(self.desktop, "clone", "-q", str(self.desktop / "shop"), str(shop))
        git(shop, "worktree", "add", "-q", "--detach", "../side")
        self.assertEqual((git(shop, "status", "--porcelain"), list((shop / "vendor/lib").iterdir())), ("", []))
        self.arrives("clone", "side")
        for name in ("clone", "side"):
            there = self.workspace / name
            self.assertEqual(git(there, "status", "--porcelain"), "", name)
            (there / "a").write_text("again\n")
            git(there, "commit", "-q", "-a", "-m", "Only a file")
            self.assertEqual(git(there, "show", "--name-only", "--format="), "a\n", name)
        self.works("take-back", MOVE)
        self.assertTrue((self.workspace / "clone/vendor/lib").is_dir())

    def test_the_folder_of_a_submodule_goes_back_too(self):
        self.with_submodule()
        git(self.desktop, "clone", "-q", str(self.desktop / "shop"), str(self.desktop / "clone"))
        self.arrives("clone")
        self.assertTrue((self.workspace / "clone/vendor/lib").is_dir())
        self.goes_back()

    def test_a_submodule_with_an_odd_name_or_one_that_is_taken_gets_no_folder(self):
        fill(self.desktop / "shop")
        shop, one = self.desktop / "shop", git(self.desktop / "shop", "rev-parse", "HEAD").strip()
        (shop / "real").mkdir()
        (shop / "real/x").write_text("x")
        (shop / "file").write_text("a file")
        (shop / "to").symlink_to("real")
        for name in ("file", "file/in", "to", "to/in", "free/in", "a\nb", "x" * 300, ".triple-c/in"):
            # Each of them by itself, or git would take the others out for it.
            git(shop, "read-tree", "HEAD")
            git(shop, "update-index", "--add", "--cacheinfo", f"160000,{one},{name}")
            with self.subTest(name):
                self.arrives("shop")
                there = self.workspace / "shop"
                self.assertEqual((there / "file").read_text(), "a file")
                self.assertEqual(sorted(path.name for path in (there / "real").iterdir()), ["x"])
                self.assertEqual((there / "free/in").is_dir(), name == "free/in")
                self.assertFalse((there / "a\nb").exists())
            self.anew()

    def test_a_bare_repository_with_packed_refs_is_one_there_too(self):
        fill(self.desktop / "shop")
        for kind in ("--bare", "--mirror"):
            git(self.desktop, "clone", "-q", kind, "shop", f"store/{kind[2:]}.git")
        self.assertEqual(list((self.desktop / "store/bare.git/refs/heads").iterdir()), [])
        self.arrives("store")
        self.assertEqual(self.items()["store"]["runs"], ["bare-repository"])
        for name in ("store/bare.git", "store/mirror.git"):
            self.assertEqual(git(self.workspace / name, "log", "--all", "--oneline"), git(self.desktop / name, "log", "--all", "--oneline"))
        self.goes_back()

    def test_worktrees_inside_and_beside(self):
        shop = self.with_worktrees()
        self.arrives("shop", "fix")
        self.assertEqual(self.items()["shop"]["git"]["new"], 2)
        self.assertEqual(git(self.workspace / "shop", "status", "--porcelain"), git(shop, "status", "--porcelain"))
        self.works_as_worktree("fix")
        self.works_as_worktree("shop/.claude/worktrees/in")
        self.goes_back()

    def test_worktrees_find_each_other_whatever_name_they_get(self):
        self.with_worktrees()
        files, more = self.take()
        for taken in (["shop"], ["fix"], ["shop", "fix"]):
            with self.subTest(taken):
                for name in taken:
                    (self.workspace / name).mkdir()
                    (self.workspace / name / "mine").write_bytes(b"mine")
                before = self.there()
                self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                shop, fix = (name + "-desktop" * (name in taken) for name in ("shop", "fix"))
                self.assertEqual({one.get("to", name) for name, one in self.items().items()}, {shop, fix})
                self.works_as_worktree(fix, shop)
                self.works_as_worktree(f"{shop}/.claude/worktrees/in", shop)
                self.works("take-back", MOVE)
                self.assertEqual(self.there(), before)
                self.anew()

    def test_a_worktree_finds_its_repository_also_if_its_name_is_taken_in_the_last_moment(self):
        self.with_worktrees()
        real = os.rename

        def late(source, target, **more):
            if str(target).endswith(("/shop", "/fix")) and "/trees/" in str(source):
                Path(target).write_bytes(b"mine")
            return real(source, target, **more)

        self.kit.os.rename = late
        files, more = self.take()
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.works_as_worktree("fix-desktop", "shop-desktop")
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {"shop": b"mine", "fix": b"mine"})

    def test_a_worktree_does_not_come_without_its_repository(self):
        self.with_worktrees()
        files, more = self.take()
        self.bring(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        number = next(n for n, file in enumerate(files) if file.path == "workspace/shop/a")
        (self.waiting / f"bundles/1/{number}").write_bytes(b"?")
        self.works("place", MOVE, 1)
        self.assertEqual({name: (one["status"], one["why"]) for name, one in self.items().items()},
                         {"shop": ("failed", "damaged"), "fix": ("failed", "no-repository")})  # fmt: skip
        self.assertEqual(self.there(), {})

    def test_a_worktree_and_its_repository_go_together_or_stay(self):
        self.with_worktrees()
        files, more = self.take()

        def edit(name):
            (self.workspace / name / "a").write_text("worked\n")

        def move_away(name):
            (self.workspace / name).rename(self.workspace / "elsewhere")

        for change in (edit, move_away):
            for name in ("shop", "fix"):
                with self.subTest(change=change.__name__, name=name):
                    self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                    change(name)
                    before = self.there()
                    is_gone = change is move_away
                    self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 2 - is_gone})
                    self.assertEqual(self.items()[name]["back"], "gone" if is_gone else "stayed")
                    self.assertEqual(self.there(), before)
                    self.anew()

    def test_what_is_under_way_cannot_come(self):
        shop = self.desktop / "shop"
        fill(shop)
        git(shop, "stash", "-u")
        git(shop, "checkout", "-q", "other")
        (shop / "a").write_text("other\n")
        git(shop, "commit", "-q", "-am", "Other")
        with self.assertRaises(RuntimeError):
            git(shop, "rebase", "main")
        self.assertTrue((shop / ".git/rebase-merge").exists())
        files, more = self.take()
        for path in sorted((shop / ".git").rglob("*")):
            name = str(path.relative_to(self.desktop))
            if path.is_file() and ("rebase-merge" in name or name.endswith(("REBASE_HEAD", "MERGE_MSG", "AUTO_MERGE"))):
                self.begin()
                self.fails("refused", "unpack", MOVE, *self.send(archives.bundle([*files, File(f"workspace/{name}", b"x")], more)))
        # Without them it is a repository with a conflict in its index.
        self.unpack(archives.bundle(files, more))
        self.works("place", MOVE, 1)
        self.assertIsNone(self.items()["shop"]["git"]["branch"])

    def test_nothing_of_a_repository_runs(self):
        """Whatever the desktop's config said, and what can be said in files that come."""
        shop, ran = self.desktop / "shop", self.root / "ran"
        fill(shop)
        (shop / ".gitattributes").write_text("* filter=evil diff=evil merge=evil\n")
        (shop / ".gitmodules").write_text(f'[submodule "x"]\n\tpath = x\n\turl = y\n\tupdate = !touch {ran}\n')
        (shop / ".gitconfig").write_text(f"[core]\n\tfsmonitor = touch {ran}\n")
        for name in ("post-checkout", "post-index-change", "reference-transaction"):
            hook = shop / ".git/hooks" / name
            hook.parent.mkdir(exist_ok=True)
            hook.write_text(f"#!/bin/sh\ntouch {ran}\n")
            hook.chmod(0o755)
        for key in ("core.fsmonitor", "core.pager", "core.sshCommand", "filter.evil.clean", "diff.evil.textconv", "alias.st"):
            git(shop, "config", key, f"touch {ran}")
        files, more = self.take()
        with contextlib.suppress(FileNotFoundError):
            os.remove(ran)
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        there = self.workspace / "shop"
        self.assertEqual(git(there, "config", "--local", "--name-only", "--list").split(), [
            "core.repositoryformatversion", "core.filemode", "core.bare", "core.logallrefupdates",
            "remote.origin.url", "remote.origin.fetch", "branch.main.remote", "branch.main.merge",
        ])  # fmt: skip
        self.assertFalse((there / ".git/hooks").exists())
        for command in ("status", "diff", "log -p", "stash show -p"):
            subprocess.run(["git", *command.split()], cwd=there, env={"PATH": os.environ["PATH"], "HOME": str(self.root)}, check=True, capture_output=True)
        self.works("take-back", MOVE)
        self.assertFalse(ran.exists())

    def test_git_itself_reads_the_config_as_it_was_meant(self):
        files, more = self.folders(shop={"a": b"a"})
        files += archives.GIT[:0] + [archives.HEAD_FILE]
        name, branch = "été/x\"y'z#;$", 'fea"t/#1;x'
        urls = archives.good_addresses()
        more = [
            archives.folder("shop", files), archives.repository("shop", ignorecase=True, autocrlf="input", new=1),
            archives.remote(name, url=urls[0], push=urls[6], fetch=["+refs/heads/*:refs/remotes/x/*", "refs/tags/v1"]),
            *(archives.remote(f"r{n}", url=url) for n, url in enumerate(urls)), archives.follows(branch, remote=".", rebase=False),
            {"module": "li/b]", "of": "shop", "url": urls[1]},
        ]  # fmt: skip
        self.copy(files, more)
        self.assertNotIn("to", self.items()["shop"])
        there = self.workspace / "shop"
        for key, wanted in {
            "core.ignorecase": "true", "core.autocrlf": "input", f"remote.{name}.url": urls[0], f"remote.{name}.pushurl": urls[6],
            f"remote.{name}.fetch": "+refs/heads/*:refs/remotes/x/*\nrefs/tags/v1", f"branch.{branch}.remote": ".",
            f"branch.{branch}.merge": "refs/heads/main", f"branch.{branch}.rebase": "false", "submodule.li/b].url": urls[1],
            "submodule.li/b].active": "true", **{f"remote.r{n}.url": url for n, url in enumerate(urls)},
        }.items():  # fmt: skip
            self.assertEqual(git(there, "config", "--local", "--get-all", key), wanted + "\n", key)

    def test_large_files_of_lfs_are_no_difference(self):
        shop = self.desktop / "shop"
        git(shop, "init", "-q", "-b", "main")
        (shop / ".gitattributes").write_text("*.bin filter=lfs diff=lfs merge=lfs -text\n")
        digits = hashlib.sha256(b"large").hexdigest()
        (shop / "a.bin").write_text(f"version https://git-lfs.github.com/spec/v1\noid sha256:{digits}\nsize 5\n")
        (shop / "b").write_text("b")
        git(shop, "add", ".")
        git(shop, "commit", "-q", "-m", "First")
        (shop / "a.bin").write_text("large")
        (shop / "b").write_text("changed")
        store = shop / f".git/lfs/objects/{digits[:2]}/{digits[2:4]}/{digits}"
        store.parent.mkdir(parents=True)
        store.write_text("large")
        self.arrives("shop")
        self.assertEqual((self.items()["shop"]["filtered"], self.items()["shop"]["git"]["changed"]), (1, 1))
        self.assertEqual((self.workspace / store.relative_to(self.desktop)).read_text(), "large")
        self.goes_back()

    def test_what_differs_goes_beside_and_is_named(self):
        fill(self.desktop / "shop")
        files, more = self.take()
        said = next(one for one in more if "repository" in one)
        other = {"head": "a" * 40, "branch": "other", "branches": 7, "stashes": 0, "changed": 9, "new": 9}
        for word, value in other.items():
            with self.subTest(word):
                wrong = [{**said, word: value} if one is said else one for one in more]
                self.copy(files, wrong, bytes=1 << 24, workspace_bytes=1 << 23)
                item = self.items()["shop"]
                self.assertEqual((item["to"], item["why"]), ("shop-desktop", "differs"))
                self.assertEqual(item["differs"], [{"repository": "shop", "what": [word]}])
                self.assertEqual(sorted(name for name in self.there() if "/" not in name), ["shop-desktop"])
                self.anew()
        # An object that did not come, which none of the numbers shows.
        pack = [file for file in files if not file.path.endswith((".pack", ".idx"))]
        fold = [one if "folder" not in one else archives.folder("shop", pack, links=one["links"]) for one in more]
        self.copy(pack, fold, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual(self.items()["shop"]["to"], "shop-desktop")

    def test_a_missing_object_in_the_history_is_found(self):
        shop = self.desktop / "shop"
        git(shop, "init", "-q", "-b", "main")
        for text in ("old", "new"):
            (shop / "a").write_text(text)
            git(shop, "add", "a")
            git(shop, "commit", "-q", "-m", text)
        digits = git(shop, "rev-parse", "HEAD~1:a").strip()
        os.remove(shop / f".git/objects/{digits[:2]}/{digits[2:]}")
        self.copy(*self.take())
        self.assertEqual(self.items()["shop"]["differs"], [{"repository": "shop", "what": ["fsck"]}])

    def test_without_git_only_its_files_come(self):
        fill(self.desktop / "shop")
        real = subprocess.Popen

        def missing(command, **more):
            raise FileNotFoundError(command[0])

        def slow(command, **more):
            return real(["sleep", "60"], **more)

        for popen in (missing, slow):
            with self.subTest(popen.__name__):
                self.kit.GIT_SECONDS = 0.2
                self.kit.subprocess = types.SimpleNamespace(**{**vars(subprocess), "Popen": popen})
                started = time.monotonic()
                self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
                self.assertLess(time.monotonic() - started, 30)
                item = self.items()["shop"]
                self.assertEqual((item["to"], item["why"], item.get("differs")), ("shop-desktop", "differs", None))
                self.assertEqual(item["history"], {"repository": "shop", "why": "git" if popen is missing else "time"})
                there = self.workspace / "shop-desktop"
                self.assertEqual((there / "b").read_text(), "not staged\n")
                self.assertFalse((there / ".git").exists())
                self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
                self.assertEqual(self.there(), {})
                self.anew()


class TakeBack(Test):
    def setUp(self):
        super().setUp()
        self.files = [
            *(file for file in archives.what_came() if file.path.startswith(SHOP)), File(f"{SHOP}/deep/er/b", b"b"),
        ]  # fmt: skip
        self.more = [
            archives.folder("shop", self.files, links=1), archives.link("shop/to", "price.txt"),
            archives.repository("shop", ["main"], head=archives.HEAD, changed=1, new=3), archives.remote(),
        ]  # fmt: skip

    @needs_git
    def test_whatever_somebody_did_keeps_all_of_it(self):
        shop = self.workspace / "shop"

        def rewrite(path, data):
            there = (shop / path).stat()
            (shop / path).write_bytes(data)
            os.utime(shop / path, ns=(there.st_atime_ns, there.st_mtime_ns))

        def as_pipe():
            os.remove(shop / "price.txt")
            os.mkfifo(shop / "price.txt")

        def work(*command):
            return lambda: git(shop, *command, GIT_OPTIONAL_LOCKS="1")

        changes = {
            "a file is changed, with size and time as before": lambda: rewrite("price.txt", b"Papaya 5\n"),
            "a file is added": lambda: (shop / "deep/new").write_bytes(b""),
            "a file is removed": lambda: os.remove(shop / "price.txt"),
            "a folder is added": lambda: (shop / "logs").mkdir(),
            "a file can be run": lambda: (shop / "price.txt").chmod(0o755),
            "a file is for its owner alone": lambda: (shop / "price.txt").chmod(0o600),
            "a file cannot be written": lambda: (shop / "price.txt").chmod(0o444),
            "a folder is protected": lambda: (shop / "deep").chmod(0o555),
            "all of it is protected": lambda: shop.chmod(0o555),
            "all of it is for its owner alone": lambda: shop.chmod(0o700),
            "a link leads elsewhere": lambda: (os.remove(shop / "to"), (shop / "to").symlink_to("run.sh")),
            "a link is a file": lambda: (os.remove(shop / "to"), (shop / "to").write_bytes(b"Papaya 4\n")),
            "a file is a pipe": as_pipe,
            "something is staged": work("add", "price.txt"),
            "something is staged without a new object": work("rm", "-q", "--cached", "run.sh"),
            "a commit": work("commit", "-q", "--allow-empty", "-m", "Mine"),
            "a branch": work("branch", "mine"),
            "a setting": work("config", "user.name", "Me"),
            "a fetch that brought nothing": lambda: (shop / ".git/FETCH_HEAD").write_bytes(b""),
            "a worktree": work("worktree", "add", "-q", str(self.workspace / "mine")),
        }
        for name, change in changes.items():
            with self.subTest(name):
                self.copy(self.files, self.more)
                self.assertNotIn("to", self.items()["shop"])
                change()
                before = self.there()
                answer = self.works("take-back", MOVE)
                self.assertEqual(answer["back"], {"removed": 0, "stayed": 1})
                self.assertEqual((self.items()["shop"]["back"], self.items()["shop"]["back_why"]), ("stayed", "changed"))
                self.assertEqual(self.there(), before)
                self.nothing_waits()
                for path in (shop, shop / "deep"):
                    path.chmod(0o755)
                self.anew()

    @needs_git
    def test_a_file_that_nobody_may_read_keeps_all_of_it(self):
        self.copy(self.files, self.more)
        before, price = self.there(), self.workspace / "shop/price.txt"
        price.chmod(0)
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(stat.S_IMODE(price.stat().st_mode), 0)
        price.chmod(0o644)
        self.assertEqual(self.there(), before)

    def test_what_somebody_removed_or_gave_another_name_is_gone_and_not_removed(self):
        files, more = self.folders(shop={"a": b"a"}, docs={"b": b"b"})
        self.copy([*files, File("workspace/loose", b"c")], more)
        shutil.rmtree(self.workspace / "shop")
        (self.workspace / "docs").rename(self.workspace / "mine")
        os.remove(self.workspace / "loose")
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 0})
        self.assertEqual({name: item["back"] for name, item in self.items().items()}, {"shop": "gone", "docs": "gone", "loose": "gone"})
        self.assertEqual(self.there(), {"mine": None, "mine/b": b"b"})

    def test_a_change_at_the_very_moment_keeps_it(self):
        for when in ("before", "after"):
            with self.subTest(when):
                self.copy(*self.folders(shop={"a": b"a", "b": b"b"}))
                real = os.rename

                def late(source, target, **more):
                    if "/back/" in str(target):
                        if when == "before":
                            (Path(source) / "a").write_bytes(b"mine")
                        real(source, target, **more)
                        if when == "after":
                            (Path(target) / "new").write_bytes(b"mine")
                            # And somebody takes the name.
                            Path(source).write_bytes(b"other")
                        return None
                    return real(source, target, **more)

                self.kit.os.rename = late
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
                found = {path: data for path, data in self.there().items() if data}
                if when == "before":
                    self.assertEqual(found, {"shop/a": b"mine", "shop/b": b"b"})
                else:
                    self.assertEqual(found, {"shop": b"other", "shop-desktop/a": b"a", "shop-desktop/b": b"b", "shop-desktop/new": b"mine"})
                    self.assertEqual(self.items()["shop"]["to"], "shop-desktop")
                self.nothing_waits()
                self.anew()

    def test_what_cannot_be_put_back_is_never_cleared_away(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        real = os.rename

        def late(source, target, **more):
            if "/back/" in str(target):
                (Path(source) / "a").write_bytes(b"mine")
            if "/back/" in str(source):
                raise PermissionError(errno.EACCES, "denied")
            return real(source, target, **more)

        self.kit.os.rename = late
        self.fails("failed", "take-back", MOVE)
        # Not by whoever asks, nor if nobody knows of the move any more, nor by the next one.
        os.remove(self.claude / ".triple-c-moves" / MOVE / "state.json")
        for path in (self.waiting, self.claude / ".triple-c-moves" / MOVE):
            os.utime(path, (1, 1))
        self.fresh()
        self.kit.os.rename = late
        self.works("state")
        self.begin(OTHER_MOVE)
        self.works("cancel", OTHER_MOVE)
        self.assertEqual([path.read_bytes() for path in self.waiting.glob("back/*/a")], [b"mine"])
        self.assertEqual(self.items()["shop"]["to"], f".triple-c-moves/{MOVE}/back/0")

    def test_loose_files_that_were_changed_stay(self):
        self.copy([File(f"workspace/{name}", b"x") for name in "abcd"])
        (self.workspace / "a").write_bytes(b"y")
        (self.workspace / "b").chmod(0o755)
        os.remove(self.workspace / "c")
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 2})
        self.assertEqual(self.there(), {"a": b"y", "b": b"x"})

    def test_if_our_record_is_damaged_all_stays_and_is_counted(self):
        for damaged in ("folders", "folder-0"):
            with self.subTest(damaged):
                self.copy(*self.folders(shop={"a": b"a"}))
                path = self.claude / ".triple-c-moves" / MOVE / damaged
                path.write_bytes(path.read_bytes()[:40])
                back = self.works("take-back", MOVE)["back"]
                self.assertEqual(back, {"removed": 0, "stayed": 0, "unknown": 1} if damaged == "folders" else {"removed": 0, "stayed": 1})
                self.assertEqual(self.there(), {"shop": None, "shop/a": b"a"})
                self.anew()

    def test_if_only_the_end_of_our_record_is_lost_all_of_it_is_still_known(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        path = self.claude / ".triple-c-moves" / MOVE / "folders"
        *others, last = path.read_bytes().splitlines(keepends=True)
        self.assertEqual(json.loads(others[-1])[1]["step"], "moving")
        path.write_bytes(b"".join(others) + last[:9])
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 0})
        self.assertEqual(self.there(), {})

    def test_a_half_placed_move_can_be_taken_back(self):
        for count in range(3):
            with self.subTest(count):
                self.bring(*self.folders(a={"x": b"x"}, b={"x": b"x"}, c={"x": b"x"}))
                real, seen = self.kit.place_folder, []

                def full(*arguments):
                    if len(seen) == count:
                        raise OSError(errno.ENOSPC, "full")
                    seen.append(1)
                    return real(*arguments)

                self.kit.place_folder = full
                self.fails("no-room", "place", MOVE, 1)
                self.assertEqual(len([name for name in self.there() if "/" not in name]), count)
                self.fails("wrong-state", "cancel", MOVE)
                self.fresh()
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": count, "stayed": 0})
                self.assertEqual(self.there(), {})
                self.nothing_waits()
                self.anew()


class CutOff(Test):
    """Killed, or without power, at each change that the program makes."""

    def cut_at(self, step, after):
        seen = [0]

        def cuts(real, is_change=lambda *_: True):
            def change(*arguments, **more):
                if not is_change(*arguments):
                    return real(*arguments, **more)
                seen[0] += 1
                if seen[0] == step and after:
                    with contextlib.suppress(OSError):
                        real(*arguments, **more)
                if seen[0] >= step:
                    raise Cut
                return real(*arguments, **more)

            return change

        for name in CHANGES:
            real = getattr(os, name)
            is_change = (lambda path, flags, *_: flags & os.O_CREAT) if name == "open" else (lambda *_: True)
            setattr(self.kit.os, name, cuts(real, is_change))

        def some_of_it(path, *_, **__):
            seen[0] += 1
            if seen[0] >= step:
                if seen[0] == step:
                    for found in [one for one in Path(path).rglob("*") if one.is_file()][:: 1 if after else 2]:
                        found.unlink()
                raise Cut
            shutil.rmtree(path)

        self.kit.shutil.rmtree = some_of_it
        return seen

    def through(self, prepare, *command, check, damage=None):
        """Cuts `command` off at each change, and calls it again."""
        prepare()
        template = self.base
        steps = 0
        for after in (False, True):
            step = 0
            while True:
                step += 1
                self.base = self.root / "try"
                if self.base.exists():
                    shutil.rmtree(self.base)
                self.base.mkdir()
                for name in ("claude", "workspace"):
                    # With the hard links between what waits and what is placed.
                    subprocess.run(["cp", "-a", str(template / name), str(self.base / name)], check=True)
                self.fresh()
                seen = self.cut_at(step, after)
                try:
                    self.call(*command)
                except Cut:
                    pass
                else:
                    self.assertLess(seen[0], step)
                    break
                with self.subTest(step=step, after=after):
                    self.fresh()
                    if step % 2:
                        self.works("state")
                    self.whole_or_not()
                    self.works(*command)
                    check()
            steps += step
        self.assertGreater(steps, 10)

    def whole_or_not(self):
        """There is never a part of a folder, whatever happened."""
        there = self.there()
        for name, whole in self.wanted.items():
            found = {path for path in there if path.startswith(name + "/")}
            if found:
                self.assertEqual(found, whole)

    def ready(self):
        """With a repository, a worktree in another folder, two folders whose name is taken, also
        that of the worktree, a loose file, and a conversation."""
        first = archives.first_bundle()
        files = [file for file in archives.what_came() if "/docs/" not in file.path]
        ref = f"{SHOP}/.git/worktrees/one"
        index = next(file for file in archives.GIT if file.path.endswith("/index"))
        files += [
            File(f"{ref}/HEAD", b"ref: refs/heads/one\n"), File(f"{ref}/index", index.data),
            File(f"{SHOP}/.git/refs/heads/one", archives.HEAD.encode() + b"\n"), File("workspace/tree/run.sh", archives.CONTENT["run.sh"]),
            File("workspace/docs/a", b"a"),
        ]  # fmt: skip
        more = [
            *(archives.folder(name, files, links=int(name == "shop")) for name in ("tree", "shop", "docs")),
            archives.link("shop/latest.sh", "bin/new.sh"),
            archives.repository("shop", ["main", "one"], head=archives.HEAD, changed=1, new=2),
            archives.repository("tree", kind="worktree", of="shop", name="one", heads=["main", "one"], head=archives.HEAD, branch="one", changed=1),
        ]  # fmt: skip
        self.assertEqual(first[0].path, files[0].path)
        for name in ("docs", "tree"):
            (self.workspace / name).mkdir()
            (self.workspace / name / "mine").write_bytes(b"mine")
        self.bring(files, more)

    BEFORE = {"docs": None, "docs/mine": b"mine", "tree": None, "tree/mine": b"mine"}

    @needs_git
    def test_while_it_places_and_takes_back(self):
        self.wanted = {}
        self.ready()
        shutil.copytree(self.base, self.root / "trial", symlinks=True)
        real = self.base
        self.base = self.root / "trial"
        self.fresh()
        self.works("place", MOVE, 1)
        there = self.there()
        self.wanted = {
            name: {path for path in there if path.startswith(name + "/")} for name in ("shop", "tree-desktop", "docs-desktop")
        }  # fmt: skip
        placed = self.root / "trial"
        self.base = real
        self.fresh()

        def check():
            found = self.there()
            self.assertEqual(set(found), set(there))
            text = str(self.workspace)
            self.assertEqual(found["tree-desktop/.git"].decode(), f"gitdir: {text}/shop/.git/worktrees/one\n")
            self.assertEqual(found["shop/.git/worktrees/one/gitdir"].decode(), f"{text}/tree-desktop/.git\n")
            self.assertEqual(self.items()["shop"].get("differs"), None)
            self.assertEqual(self.items()["docs"]["to"], "docs-desktop")
            state = self.works("state", MOVE)
            self.assertEqual((state["state"], state["failed"], state["counts"]["folder"]), ("done", None, {"placed": 3}))
            self.nothing_waits()
            self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
            self.assertEqual(self.there(), self.BEFORE)

        self.through(lambda: None, "place", MOVE, 1, check=check)

        def is_back():
            self.assertEqual(self.there(), self.BEFORE)
            back = self.works("state", MOVE)["back"]
            self.assertEqual((back["stayed"], "unknown" in back), (0, False))
            self.nothing_waits()

        # The paths in it are those of where it was placed, so it has to be placed there again.
        self.base = placed

        def moved():
            for path, text in (("tree-desktop/.git", "shop/.git/worktrees/one"), ("shop/.git/worktrees/one/gitdir", "tree-desktop/.git")):
                self.assertIn(text, (self.workspace / path).read_text())

        self.fresh()
        moved()
        self.through_in_place(["take-back", MOVE], ["take-back", MOVE], check=is_back)

        def is_ended():
            if self.call("cancel", MOVE).get("error") == "wrong-state":
                # It had not begun.
                self.assertEqual(self.works("state", MOVE)["state"], "done")
                return
            answer = self.works("state", MOVE)
            self.assertEqual(answer["state"], "taken-back")
            self.nothing_waits()
            found = self.there()
            # What is there is as it was, and it can be looked at once more.
            self.assertEqual({path: found[path] for path in self.BEFORE}, self.BEFORE)
            self.assertEqual("unknown" in answer["back"], False)
            self.works("take-back", MOVE)
            self.assertEqual({path: data for path, data in self.there().items() if path in self.BEFORE}, self.BEFORE)
            self.begin(OTHER_MOVE)
            self.works("cancel", OTHER_MOVE)

        self.through_in_place(["take-back", MOVE], ["state"], check=is_ended)

    def through_in_place(self, command, again, check):
        """As `through`, but always at the same path, which is written in ties."""
        kept = self.root / "kept"
        if not kept.exists():
            subprocess.run(["cp", "-a", str(self.base), str(kept)], check=True)
        for after in (False, True):
            step = 0
            while True:
                step += 1
                shutil.rmtree(self.base)
                subprocess.run(["cp", "-a", str(kept), str(self.base)], check=True)
                self.fresh()
                seen = self.cut_at(step, after)
                try:
                    self.call(*command)
                except Cut:
                    pass
                else:
                    self.assertLess(seen[0], step)
                    break
                with self.subTest(command=command[0], step=step, after=after):
                    self.fresh()
                    if step % 2:
                        self.works("state")
                    self.whole_or_not()
                    self.works(*again)
                    check()
            self.assertGreater(step, 10)

    @needs_git
    def test_half_of_it_can_be_taken_back_wherever_it_ended(self):
        self.wanted = {}
        self.ready()
        kept = self.root / "kept"
        self.base = self.root / "one"
        self.base.mkdir()
        for name in ("claude", "workspace"):
            shutil.move(self.root / name, self.base / name)
        subprocess.run(["cp", "-a", str(self.base), str(kept)], check=True)
        step = 0
        while True:
            step += 1
            shutil.rmtree(self.base)
            subprocess.run(["cp", "-a", str(kept), str(self.base)], check=True)
            self.fresh()
            self.cut_at(step, step % 2 == 0)
            try:
                self.call("place", MOVE, 1)
            except Cut:
                pass
            else:
                break
            with self.subTest(step):
                self.fresh()
                if self.works("state", MOVE)["state"] == "sending":
                    self.works("cancel", MOVE)
                else:
                    back = self.works("take-back", MOVE)["back"]
                    self.assertEqual((back["stayed"], back.get("unknown")), (0, None), back)
                self.assertEqual(self.there(), self.BEFORE)
                self.assertEqual(test_move.files(self.claude), {})
                self.nothing_waits()
        self.assertGreater(step, 40)

    def test_while_it_begins_unpacks_and_is_cancelled(self):
        self.wanted = {}
        self.through(lambda: None, "begin", MOVE, self.plan(), check=lambda: self.unpack(archives.bundle(archives.ONE)))
        self.base = self.root
        self.fresh()
        data = archives.bundle(archives.first_bundle())

        def check():
            self.assertEqual(self.works("state", MOVE)["unpacked"]["bundles"], 1)
            self.assertEqual((os.listdir(self.pieces), os.listdir(self.waiting / "bundles")), ([], ["1"]))
            self.assertEqual(self.there(), {})
            self.unpack(archives.bundle(archives.second_bundle(), archives.second_more(), bundle=2), 2)
            self.works("place", MOVE, 2)
            self.assertEqual(self.items()["docs"]["status"], "placed")

        self.begin()
        self.through(lambda: self.send(data), "unpack", MOVE, 1, len(data), hashlib.sha256(data).hexdigest(), check=check)
        self.base = self.root
        self.fresh()
        self.unpack(data)

        def cancelled():
            self.assertEqual(self.works("state", MOVE)["state"], "cancelled")
            self.nothing_waits()

        self.through(lambda: None, "cancel", MOVE, check=cancelled)


class NoRoom(Test):
    def fake(self, home, workspace, files=10**9, is_one=False):
        """Two disks with so much room, or one."""
        Disk = collections.namedtuple("Disk", "f_bavail f_frsize f_files f_favail")
        self.kit.os.statvfs = lambda path: Disk(workspace if "workspace" in str(path) else home, 1, 10**9, files)
        real = os.stat
        if not is_one:
            self.kit.os.stat = lambda path, **more: (
                types.SimpleNamespace(st_dev=7) if path == self.kit.WORKSPACE else real(path, **more)
            )  # fmt: skip

    def test_both_places_are_asked_for_room(self):
        self.kit.LEAST_FREE = 256 << 20
        plan = self.plan(files=1100, bytes=5000 << 20, workspace_files=1000, workspace_bytes=4000 << 20, largest=300 << 20)
        there = 4400 * 2**20 + 1000 * 4096 + 256 * 2**20 + 300 * 2**20
        here = 1100 * 2**20 + 100 * 4096 + 256 * 2**20
        for home, workspace, is_one, wanted in (
            (here, there - 1, False, ("workspace", there)), (here - 1, there, False, ("home", here)), (here, there, False, None),
            (1 << 60, there + here - (256 << 20) - 1, True, ("workspace", there + here - (256 << 20))),
            (1 << 60, there + here - (256 << 20), True, None),
        ):  # fmt: skip
            with self.subTest(home=home, workspace=workspace):
                self.anew()
                self.kit.LEAST_FREE = 256 << 20
                self.fake(home, workspace, is_one=is_one)
                if wanted:
                    answer = self.fails("no-room", "begin", MOVE, plan)
                    self.assertEqual((answer["disk"], answer["needed"]), wanted)
                    self.assertFalse((self.workspace / ".triple-c-moves").exists())
                else:
                    self.works("begin", MOVE, plan)

    def test_without_room_for_more_files_it_does_not_begin(self):
        self.fake(1 << 60, 1 << 60, files=1500)
        self.assertEqual(self.fails("no-room", "begin", MOVE, self.plan())["disk"], "workspace")

    def test_each_bundle_asks_again(self):
        self.begin()
        for home, workspace, disk in ((1 << 60, 1 << 20, "workspace"), (1 << 20, 1 << 60, "home")):
            self.fresh()
            self.fake(home, workspace)
            sent = self.send(archives.bundle(archives.first_bundle()))
            self.assertEqual(self.fails("no-room", "unpack", MOVE, *sent)["disk"], disk)
            # Whoever comes later hears the disk, and when it was.
            failed = self.works("state", MOVE)["failed"]
            self.assertEqual(failed["disk"], disk)
            self.assertAlmostEqual(failed["at"], time.time(), delta=600)
            self.assertEqual(self.there(), {})
        self.fresh()
        self.works("unpack", MOVE, *sent)

    @needs_git
    def test_a_full_disk_at_any_change_and_later_it_goes_on(self):
        """With no room, or no more files, which says the same."""
        ready = CutOff.ready
        for name in ("mkdir", "write", "open", "symlink", "rename", "link"):
            step = 0
            while True:
                step += 1
                ready(self)
                real, seen = getattr(os, name), [0]

                def full(*arguments, **more):
                    if name != "open" or arguments[1] & os.O_CREAT:
                        seen[0] += 1
                        if seen[0] >= step:
                            raise OSError(errno.ENOSPC, "No space left on device")
                    return real(*arguments, **more)

                setattr(self.kit.os, name, full)
                answer = self.call("place", MOVE, 1)
                setattr(self.kit.os, name, real)
                with self.subTest(name=name, step=step):
                    if not answer["ok"]:
                        self.assertEqual(answer["error"], "no-room")
                        for folder in ("shop", "tree-desktop"):
                            if (self.workspace / folder).exists():
                                self.assertTrue((self.workspace / folder / "run.sh").exists())
                        self.fresh()
                        self.works("place", MOVE, 1)
                    self.assertEqual(self.works("state", MOVE)["counts"]["folder"], {"placed": 3})
                    self.assertEqual(self.items()["shop"].get("differs"), None)
                self.anew()
                if answer["ok"]:
                    break
            self.assertGreater(step, 1, name)


@needs_git
class Hostile(Desk):
    """What a bundle can bring that git reads without asking."""

    def with_index(self, place, *entries):
        """The index as git would never write it: its own entries and these."""
        there = [
            (path, int(about.split()[0], 8), about.split()[1], 0, 0)
            for about, path in (line.split("\t") for line in git(place, "ls-files", "-z", "--stage").split("\0") if line)
        ]
        (place / "evil").write_text("#!/bin/sh\ntouch RAN\n")
        digits = git(place, "hash-object", "-w", "evil").strip()
        os.remove(place / "evil")
        folder = Path(git(place, "rev-parse", "--absolute-git-dir").strip())
        (folder / "index").write_bytes(archives.index_file([*there, *((path, mode, digits, 0, 0x8000) for path, mode in entries)]))

    def shop_with(self, *entries):
        shop = self.desktop / "shop"
        git(shop, "init", "-q", "-b", "main")
        (shop / "a").write_text("a\n")
        git(shop, "add", "a")
        git(shop, "commit", "-q", "-m", "First")
        files, more = self.take()
        self.with_index(shop, *entries)
        # As the sender says it: nothing is changed.
        return self.now(more)

    def test_a_repository_whose_index_leads_into_git_comes_without_its_history(self):
        bad = {
            ".git/hooks/post-checkout": 0o100755, ".git/config": 0o100644, "../PWNED": 0o100644, "/PWNED": 0o100644, "x/../../PWNED": 0o100644,
            ".GIT/config": 0o100644, "git~1/config": 0o100644, "x/.git/config": 0o100644, "x//y": 0o100644, "./x": 0o100644,
            ".gitmodules": 0o120000, ".git": 0o160000, "odd": 0o100664,
        }  # fmt: skip
        for path, mode in bad.items():
            with self.subTest(path):
                self.desktop = self.root / f"desktop-{len(list(self.root.iterdir()))}"
                (self.desktop / "shop").mkdir(parents=True)
                files, more = self.shop_with((path, mode))
                self.copy(files, more)
                item = self.items()["shop"]
                self.assertEqual(item.get("history"), {"repository": "shop", "why": "index"})
                self.assertEqual((item["to"], item["why"], item["files"], item["repositories"]), ("shop-desktop", "differs", 1, 0))
                self.assertEqual(self.there(), {"shop-desktop": None, "shop-desktop/a": b"a\n"})
                self.works("take-back", MOVE)
                self.assertEqual(self.there(), {})
                self.anew()

    def test_it_comes_without_its_history_also_if_it_was_killed_meanwhile(self):
        files, more = self.shop_with((".git/hooks/post-checkout", 0o100755))
        for when in ("noted", "dropped", "built", "back"):
            with self.subTest(when):
                self.bring(files, more)
                note, drop, save = self.kit.Record.note, self.kit.drop, self.kit.save_manifest

                def noted(log, name, item, note=note, when=when):
                    note(log, name, item)
                    if item["step"] == "plain" and when in ("noted", "back"):
                        raise Cut

                def dropped(path, drop=drop, when=when):
                    drop(path)
                    if str(path).endswith("/.git") and when == "dropped":
                        raise Cut

                def saved(*arguments, save=save, when=when):
                    if when == "built":
                        raise Cut
                    save(*arguments)

                self.kit.Record.note, self.kit.drop, self.kit.save_manifest = noted, dropped, saved
                with self.assertRaises(Cut):
                    self.call("place", MOVE, 1)
                self.fresh()
                if when != "back":
                    self.works("place", MOVE, 1)
                    self.assertEqual(self.items()["shop"]["history"], {"repository": "shop", "why": "index"})
                    self.assertEqual(self.there(), {"shop-desktop": None, "shop-desktop/a": b"a\n"})
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": int(when != "back"), "stayed": 0})
                self.assertEqual(self.there(), {})
                self.anew()

    def test_no_memory_for_one_question_is_no_other_answer(self):
        fill(self.desktop / "shop")
        real = subprocess.Popen

        def full(command, **more):
            if "rev-parse" in command:
                command = ["sh", "-c", "echo 'fatal: Out of memory, malloc failed' >&2; exit 128"]
            return real(command, **more)

        self.kit.subprocess = types.SimpleNamespace(**{**vars(subprocess), "Popen": full})
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual(self.items()["shop"]["differs"], [{"repository": "shop", "what": ["memory"]}])

    def test_the_names_in_an_index_that_git_itself_takes_are_taken(self):
        shop = self.desktop / "shop"
        git(shop, "init", "-q", "-b", "main")
        for name in (b"new\nline", b"\xff\xfe", b".gitignore", b".github", b"git~2x", b"..x", b"x.git"):
            Path(os.fsdecode(os.fsencode(shop) + b"/" + name)).write_bytes(b"a")
        git(shop, "add", ".")
        git(shop, "commit", "-q", "-m", "First")
        # Names that cannot come as files count as changed.
        files, more = self.take(left_out=[os.fsdecode(b"shop/\xff\xfe"), "shop/new\nline"])
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertNotIn("history", self.items()["shop"])

    def test_an_index_that_git_cannot_read_does_not_come(self):
        fill(self.desktop / "shop")
        (self.desktop / "shop/.git/more").write_bytes(b"")
        files, more = self.take()
        files = [File(file.path, b"DIRC" + bytes(60), file.time) if file.path.endswith("/.git/index") else file for file in files]
        more = [archives.folder("shop", files, links=one["links"]) if "folder" in one else one for one in more]
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual(self.items()["shop"]["history"], {"repository": "shop", "why": "git"})
        self.assertFalse((self.workspace / "shop-desktop/.git").exists())

    def test_the_index_of_a_worktree_elsewhere_is_looked_at_too(self):
        shop = self.with_worktrees()
        files, more = self.take()
        self.with_index(self.desktop / "fix", (".git/hooks/post-checkout", 0o100755))
        self.assertTrue((shop / ".git/worktrees/fix/index").exists())
        self.copy(*self.now(more), bytes=1 << 24, workspace_bytes=1 << 23)
        items = self.items()
        self.assertEqual(items["shop"]["history"], {"repository": "fix", "why": "index"})
        self.assertEqual(items["fix"]["history"], {"repository": "fix", "why": "no-repository"})
        self.assertEqual([path for path in self.there() if path.endswith("/.git")], [])
        self.assertEqual((self.workspace / "fix-desktop/a").read_text(), "fixed\n")
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), {})

    def test_git_has_no_more_memory_than_it_is_given(self):
        shop = self.desktop / "shop"
        git(shop, "init", "-q", "-b", "main")
        (shop / "a").write_text("a\n")
        git(shop, "add", "a")
        tree = git(shop, "write-tree").strip()
        text = b"tree " + tree.encode() + b"\nauthor A <a@example.invalid> 1 +0000\ncommitter A <a@example.invalid> 1 +0000\n\n" + b"x" * (96 << 20)
        (self.root / "commit").write_bytes(text)
        head = git(shop, "hash-object", "-t", "commit", "-w", str(self.root / "commit")).strip()
        git(shop, "update-ref", "refs/heads/main", head)
        files, more = self.take()
        self.kit.GIT_MEMORY = 48 << 20
        self.copy(files, more, bytes=1 << 28, workspace_bytes=1 << 28, largest=1 << 28)
        item = self.items()["shop"]
        self.assertEqual((item["to"], item["differs"]), ("shop-desktop", [{"repository": "shop", "what": ["memory"]}]))

    def with_slow_git(self, files, more, share):
        """Each question takes this part of all the time there is. What was asked."""
        clock, real, asked = [0], subprocess.Popen, []

        def slow(command, **more):
            clock[0] += self.kit.GIT_SECONDS * share
            asked.append(command)
            # An answer that is there already is taken, however late it is. So there is none.
            return real(["sleep", "60"] if share > 1 else command, **more)

        self.kit.subprocess = types.SimpleNamespace(**{**vars(subprocess), "Popen": slow})
        self.kit.time = types.SimpleNamespace(**{**vars(time), "monotonic": lambda: time.monotonic() + clock[0]})
        if files:
            self.bring(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        return asked

    def three(self, above=""):
        for name in ("one", "two", "three"):
            (self.desktop / above / name).mkdir()
            fill(self.desktop / above / name)
        if not above:
            (self.desktop / "shop").rmdir()
        return self.take()

    def test_if_the_time_for_git_is_over_the_next_call_goes_on(self):
        self.goes_on(*self.three())

    def test_it_also_goes_on_inside_of_a_folder(self):
        self.goes_on(*self.three("shop"))

    def goes_on(self, files, more):
        calls = steps = 0
        # Looking at the index takes one question, and all else less than ten.
        asked = self.with_slow_git(files, more, 1 / 12)
        while calls < 10:
            calls += 1
            asked.clear()
            answer = self.call("place", MOVE, 1)
            self.assertLessEqual(len(asked), 12)
            if answer["ok"]:
                break
            self.assertEqual((answer["error"], answer["why"]), ("failed", "time"))
            state = self.works("state", MOVE)
            self.assertEqual((state["state"], state["failed"]["why"]), ("placing", "time"))
            # Nothing was decided about the one that it was at.
            self.assertEqual([item for item in self.items().values() if "history" in item or "differs" in item], [])
            self.assertGreater(state["steps"], steps)
            steps = state["steps"]
            self.fresh()
            asked = self.with_slow_git(None, None, 1 / 12)
        self.assertTrue(answer["ok"])
        self.assertGreater(calls, 1)
        for name, item in self.items().items():
            self.assertEqual((item["status"], item.get("to"), item.get("history"), item.get("differs")), ("placed", None, None, None), name)

    def test_only_a_repository_that_takes_all_the_time_alone_is_given_up(self):
        files, more = self.three()
        self.with_slow_git(files, more, 2)
        for _ in range(6):
            answer = self.call("place", MOVE, 1)
            if answer["ok"]:
                break
            self.fresh()
            self.with_slow_git(None, None, 2)
        self.assertTrue(answer["ok"])
        for name, item in self.items().items():
            self.assertEqual((item["to"], item["history"]), (f"{name}-desktop", {"repository": name, "why": "time"}))

    def test_what_we_do_ourselves_takes_nothing_of_the_time_for_git(self):
        fill(self.desktop / "shop")
        files, more = self.take()
        clock, real = [0], self.kit.build

        def slow(*arguments):
            clock[0] += 10 * self.kit.GIT_SECONDS
            return real(*arguments)

        self.kit.build = slow
        self.kit.time = types.SimpleNamespace(**{**vars(time), "monotonic": lambda: time.monotonic() + clock[0]})
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertNotIn("history", self.items()["shop"])

    def test_nor_does_one_in_the_packed_refs(self):
        shop = self.desktop / "shop"
        fill(shop)
        good = git(shop, "rev-parse", "HEAD:a").strip()
        (shop / "evil").write_text("evil\n")
        evil = git(shop, "hash-object", "-w", "evil").strip()
        os.remove(shop / "evil")
        git(shop, "replace", good, evil)
        git(shop, "pack-refs", "--all")
        self.assertIn(f" refs/replace/{good}", (shop / ".git/packed-refs").read_text())
        files, more = self.take()
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual(self.items()["shop"]["history"], {"repository": "shop", "why": "replace"})
        self.assertFalse((self.workspace / "shop-desktop/.git").exists())

    def test_a_ref_is_found_at_every_place_of_the_packed_refs(self):
        path, ref = self.root / "packed-refs", b"a" * 40 + b" refs/replace/" + b"b" * 40 + b"\n"
        for before in range(self.kit.CHUNK - 60, self.kit.CHUNK + 5):
            path.write_bytes(b"#" * before + b"\n" + ref)
            self.assertTrue(self.kit.replaces(str(path)), before)
        # Git takes any space there, and this is only the name of a branch.
        path.write_bytes(ref.replace(b" ", b"\t"))
        self.assertTrue(self.kit.replaces(str(path)))
        path.write_bytes(ref.replace(b" ", b" refs/heads/"))
        self.assertFalse(self.kit.replaces(str(path)))

    def test_git_is_always_told_to_show_the_objects_themselves(self):
        fill(self.desktop / "shop")
        real, seen = subprocess.Popen, set()

        def started(command, env, **more):
            seen.add(env.get("GIT_NO_REPLACE_OBJECTS"))
            return real(command, env=env, **more)

        self.kit.subprocess = types.SimpleNamespace(**{**vars(subprocess), "Popen": started})
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        self.works("take-back", MOVE)
        self.assertEqual(seen, {"1"})
        self.assertIn("GIT_NO_REPLACE_OBJECTS=1", FORMAT.read_text())

    def test_a_branch_whose_name_cannot_come_is_left_out_and_nothing_differs(self):
        """As the document says it: without its file, its line, and its part of the sum."""
        shop = self.desktop / "shop"
        fill(shop)
        git(shop, "update-ref", "refs/heads/fix/-x", "HEAD")
        files, more = self.take()
        lines = git(shop, "for-each-ref", "--format=%(objectname) %(refname)", "refs/heads").splitlines(keepends=True)
        good = [line for line in lines if "/-x" not in line]
        self.assertEqual(len(good), len(lines) - 1)
        files = [file for file in files if not file.path.endswith("/-x")]
        said = {"branches": len(good), "branches_sha256": hashlib.sha256("".join(good).encode()).hexdigest()}
        more = [archives.folder("shop", files, links=one["links"]) if "folder" in one else {**one, **said} if "repository" in one else one for one in more]
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual((self.items()["shop"].get("differs"), self.items()["shop"].get("to")), (None, None))

    def test_another_object_in_the_place_of_one_does_not_come(self):
        self.begin()
        file = File(f"{SHOP}/.git/refs/replace/{'a' * 40}", b"b" * 40)
        self.fails("refused", "unpack", MOVE, *self.send(archives.bundle([file])))


class Workspace(Test):
    """The folder of all folders is never a repository, whatever comes and whatever is there."""

    PARTS = {"objects": {"a": b""}, "refs": {"a": b""}}

    def test_nothing_that_makes_it_a_repository_comes(self):
        for name in ("HEAD", "head", "Head", "commondir", "COMMONDIR"):
            with self.subTest(name):
                self.begin()
                self.fails("refused", "unpack", MOVE, *self.send(archives.bundle([File(f"workspace/{name}", b"")])))
                self.anew()

    def test_what_somebody_began_there_is_not_completed(self):
        (self.workspace / "HEAD").write_bytes(b"ref: refs/heads/main\n")
        files, more = self.folders(**self.PARTS, docs={"a": b"a"})
        loose = [File("workspace/config", b"[core]\n"), File("workspace/read-me", b"x")]
        self.assertEqual(self.works("look", json.dumps(["objects", "docs"]))["places"], [1, 0])
        self.copy([*files, *loose], more)
        items = self.items()
        self.assertEqual({name: item.get("to") for name, item in items.items() if item["kind"] == "folder"},
                         {"objects": "objects-desktop", "refs": "refs-desktop", "docs": None})  # fmt: skip
        self.assertEqual((items["config"]["status"], items["config"]["why"], items["read-me"]["status"]), ("kept", "repository", "placed"))
        self.assertFalse((self.workspace / "config").exists())
        if HAS_GIT:
            done = subprocess.run(["git", "rev-parse"], cwd=self.workspace, env=dict(desktop.ENVIRONMENT, GIT_CEILING_DIRECTORIES=str(self.base)),
                                  capture_output=True, check=False)  # fmt: skip
            self.assertNotEqual(done.returncode, 0)

    def test_a_folder_of_links_to_each_other_is_looked_through_once(self):
        links = {f".claude/skills/{n}": f"../../d/{n}" for n in range(300)}
        links.update({f"d/{n}/{m}": f"../{m}" for n in range(300) for m in range(n, min(n + 9, 300)) if m != n})
        self.assertEqual(self.runs({f"d/{n}/SKILL.md": b"!`date`" if n == 299 else b"x" for n in range(300)}, **links), ["claude-skill"])

    def test_what_runs_is_found_behind_links_too(self):
        repository = {"x/HEAD": b"", "x/config": b"", "y/a": b""}
        found = {
            "objects over a link": self.runs({**repository, "x/refs/a": b""}, **{"x/objects": "../y"}),
            "both over links": self.runs(repository, **{"x/objects": "../y", "x/refs": "../y"}),
            "HEAD over a link": self.runs({"h": b"", "x/objects/a": b"", "x/refs/a": b""}, **{"x/HEAD": "../h"}),
            "commondir": self.runs({"x/HEAD": b"", "x/commondir": b"../y", "y/config": b""}),
            "commondir over a link": self.runs({"x/HEAD": b"", "c": b"../y"}, **{"x/commondir": "../c"}),
            "objects as a file": self.runs({"x/HEAD": b"", "x/objects": b"", "x/refs": b""}),
        }
        self.assertEqual(found, dict.fromkeys(found, ["bare-repository"]))
        for link, to, file, word in (
            (".claude", "cfg", "cfg/settings.json", "claude-settings"), (".claude", "cfg", "cfg/settings.local.json", "claude-settings"),
            ("a/.vscode", "../v", "v/tasks.json", "vscode-tasks"),
        ):  # fmt: skip
            self.assertEqual(self.runs({file: b"{}", "a/b": b""}, **{link: to}), [word])
        self.assertEqual(self.runs({"cfg/b": b""}, **{".claude": "cfg", "l2": ".claude"}), [])
        self.assertEqual(self.runs({"cfg/settings.json": b""}, **{".claude": "not-there/../cfg"}), [])
        self.assertEqual(self.runs({"x/HEAD": b"", "x/objects/a": b""}), [])
        self.assertEqual(self.runs({"x/HEAD": b"", "x/objects/a": b"", "x/packed-refs": b""}), ["bare-repository"])
        self.assertEqual(self.runs({"x/HEAD": b"", "x/packed-refs": b""}), [])
        self.assertEqual(self.runs({"x/HEAD": b"", "x/refs/a": b""}), [])
        self.assertEqual(self.runs({"other": b"{}"}, **{".mcp.json": "other"}), ["mcp"])


class Counted(Test):
    """Whatever a list holds was announced, and has room."""

    def bundles(self, files, more, /, **plan):
        self.begin(**plan)
        return self.call("unpack", MOVE, *self.send(archives.bundle(files, more)))

    def test_links_and_all_other_lines_count(self):
        links = [archives.link(f"shop/l{n}", "a") for n in range(20)]
        answer = self.bundles([File("workspace/shop/a", b"a")], links, files=20, workspace_files=20)
        self.assertEqual(answer.get("error"), "too-much")
        self.anew()
        answer = self.bundles([File("workspace/shop/a", b"a")], links, workspace_files=20)
        self.assertEqual(answer.get("error"), "too-much")
        self.anew()
        gone = [{"gone": f"workspace/shop/{n}"} for n in range(20)]
        self.assertEqual(self.bundles([], gone, files=10, workspace_files=10).get("error"), "too-much")
        self.anew()
        self.assertEqual(self.bundles([], gone, files=20, workspace_files=20).get("error"), None)

    def test_the_bytes_for_the_workspace_count(self):
        files = [File("workspace/shop/a", b"a" * 100)]
        self.assertEqual(self.bundles(files, [], workspace_bytes=99).get("error"), "too-much")
        self.anew()
        self.assertIsNone(self.bundles(files, [], workspace_bytes=100).get("error"))

    def test_they_count_with_the_files_for_the_home_folder(self):
        home = [file for file in archives.first_bundle() if file.path.startswith("projects/")][:1]
        self.assertEqual(len(home), 1)
        links = [archives.link(f"shop/l{n}", "a") for n in range(2)]
        self.assertEqual(self.bundles(home, links, files=2, workspace_files=2).get("error"), "too-much")
        self.anew()
        self.assertIsNone(self.bundles(home, links[:1], files=3, workspace_files=3).get("error"))
        data = archives.bundle(home, links, bundle=2)
        self.assertEqual(self.call("unpack", MOVE, *self.send(data, 2)).get("error"), "too-much")

    def test_all_bundles_count_together(self):
        self.begin(files=3, workspace_files=3)
        for number, word in ((1, None), (2, "too-much")):
            data = archives.bundle([File(f"workspace/shop/{number}-{n}", b"") for n in range(2)], bundle=number)
            self.assertEqual(self.call("unpack", MOVE, *self.send(data, number)).get("error"), word)

    def test_a_few_long_paths_do_not_make_folders_without_end(self):
        self.kit.MOST_INSIDE = 1000
        links = [archives.link(f"shop/{n}/" + "d/" * 480 + "l", "x") for n in range(3)]
        self.bring([], [archives.folder("shop", links=3), *links])
        self.fails("refused", "place", MOVE, 1)
        self.assertEqual(self.there(), {})

    def test_folders_and_links_need_room_too(self):
        real, free = self.kit.free, [1 << 40]
        self.kit.free = lambda path=None: free[0] if str(path).startswith(str(self.workspace)) else real(path)
        links = [archives.link(f"shop/{n}/" + "d/" * 200 + "l", "x") for n in range(3)]
        self.bring([], [archives.folder("shop", links=3), *links])
        free[0] = self.kit.LEAST_FREE + (100 << 10)
        self.fails("no-room", "place", MOVE, 1)
        self.assertEqual(self.works("state", MOVE)["state"], "sending")
        free[0] = 1 << 40
        self.works("place", MOVE, 1)


@needs_git
class Named(Desk):
    """No difference is hidden, and nothing is called one that is none."""

    def test_a_link_that_leads_to_nothing_is_no_difference(self):
        shop = self.desktop / "shop"
        fill(shop)
        (shop / "latest").symlink_to("build/out")
        git(shop, "add", "latest")
        git(shop, "commit", "-q", "-m", "A link")
        self.arrives("shop")
        self.assertEqual(os.readlink(self.workspace / "shop/latest"), "build/out")
        self.goes_back()

    def test_all_that_differ_are_counted(self):
        for number in range(7):
            place = self.desktop / f"shop/r{number}"
            place.mkdir()
            fill(place)
        files, more = self.take()
        more = [{**one, "changed": 99} if "repository" in one else one for one in more]
        self.copy(files, more, bytes=1 << 25, workspace_bytes=1 << 24, files=2000, workspace_files=2000)
        item = self.items()["shop"]
        self.assertEqual((len(item["differs"]), item["differs_more"]), (5, 2))

    def test_as_many_branches_and_stashes_are_not_the_same_ones(self):
        shop = self.desktop / "shop"
        fill(shop)
        _, more = self.take()

        def other_stash():
            git(shop, "stash", "drop", "-q")
            git(shop, "stash", "-q")
            git(shop, "stash", "apply", "-q", "--index")

        def other_branch():
            git(shop, "branch", "-f", "other", "main")

        for change, word in ((other_stash, "stashes"), (other_branch, "branches")):
            with self.subTest(word):
                change()
                self.copy(*self.now(more), bytes=1 << 24, workspace_bytes=1 << 23)
                self.assertIn(word, self.items()["shop"]["differs"][0]["what"])
                self.anew()

    def cut_after(self, name, when):
        """Killed just before a folder has its name, just after, or just after that was noted."""
        real, note = os.rename, self.kit.Record.note

        def rename(source, target, **more):
            is_it = "/trees/" in str(source) and str(target).endswith("/" + name)
            if is_it and when == "before":
                raise Cut
            real(source, target, **more)
            if is_it and when == "after":
                raise Cut

        def noted(log, one, item):
            note(log, one, item)
            if item["step"] == "ended" and item.get("to", one) == name and when == "noted":
                raise Cut

        self.kit.os.rename, self.kit.Record.note = rename, noted

    def test_a_worktree_that_went_beside_is_found_also_after_a_kill(self):
        self.with_worktrees()
        files, more = self.take()
        for when in ("before", "after", "noted"):
            with self.subTest(when):
                (self.workspace / "fix").mkdir()
                (self.workspace / "fix/mine").write_bytes(b"mine")
                self.bring(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                self.cut_after("fix-desktop", when)
                with self.assertRaises(Cut):
                    self.call("place", MOVE, 1)
                self.fresh()
                self.works("place", MOVE, 1)
                self.assertEqual([item.get("differs") for item in self.items().values()], [None, None])
                self.works_as_worktree("fix-desktop")
                # What git does by itself one day.
                git(self.workspace / "shop", "worktree", "prune", "--expire=now")
                self.works_as_worktree("fix-desktop")
                self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
                self.assertEqual(self.there(), {"fix": None, "fix/mine": b"mine"})
                self.anew()

    def test_a_tie_that_somebody_changed_is_named_and_not_overwritten(self):
        self.with_worktrees()
        files, more = self.take()
        (self.workspace / "fix").mkdir()
        (self.workspace / "fix/mine").write_bytes(b"mine")
        self.bring(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.cut_after("fix-desktop", "noted")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        tie = self.workspace / "shop/.git/worktrees/fix/gitdir"
        tie.write_text("/elsewhere/.git\n")
        self.fresh()
        self.works("place", MOVE, 1)
        self.assertEqual(tie.read_text(), "/elsewhere/.git\n")
        self.assertEqual(self.items()["shop"]["differs"], [{"repository": "fix", "what": ["tie"]}])

    def test_what_was_cleared_away_before_it_had_its_name_is_not_called_placed(self):
        self.bring(*self.folders(shop={"a": b"a"}))
        self.cut_after("shop", "before")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        shutil.rmtree(self.workspace / ".triple-c-moves")
        self.fresh()
        self.call("place", MOVE, 1)
        item = self.items()["shop"]
        self.assertEqual((item["status"], item["why"]), ("failed", "lost"))

    def test_a_folder_of_somebody_else_is_not_taken_for_ours_after_a_kill(self):
        self.bring(*self.folders(shop={"a": b"a"}))
        self.cut_after("shop", "before")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        (self.workspace / "shop").mkdir()
        (self.workspace / "shop/mine").write_bytes(b"mine")
        self.fresh()
        self.works("place", MOVE, 1)
        self.assertEqual(self.items()["shop"]["to"], "shop-desktop")
        self.assertEqual({path for path in self.there() if "/" in path}, {"shop/mine", "shop-desktop/a"})

    def test_progress_can_be_seen(self):
        self.bring(*self.folders(a={"x": b"x"}, b={"x": b"x"}))
        self.assertNotIn("steps", self.works("state", MOVE))
        steps = []
        for name in ("a", "b"):
            self.cut_after(name, "before")
            with self.assertRaises(Cut):
                self.call("place", MOVE, 1)
            self.fresh()
            steps.append(self.works("state", MOVE)["steps"])
        steps += [self.works(what, MOVE, *more)["steps"] for what, more in (("place", [1]), ("take-back", []))]
        # Also if nothing is left to do, or it is ended.
        steps += [self.works("take-back", MOVE)["steps"] for _ in range(2)]
        self.assertEqual(steps, sorted(set(steps)))

    def test_a_take_back_that_is_ended_can_be_told_from_the_one_before(self):
        self.copy(*self.folders(a={"x": b"x"}))
        (self.workspace / "a/new").write_bytes(b"new")
        before = self.works("take-back", MOVE)["steps"]

        def cut(_):
            raise Cut

        self.kit.Files.take_back = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.assertGreater(self.works("cancel", MOVE)["steps"], before)

    def test_a_damaged_line_does_not_hide_those_behind_it(self):
        self.bring(*self.folders(a={"x": b"x"}, b={"x": b"x"}, c={"x": b"x"}))
        self.cut_after("c", "before")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        path = self.claude / ".triple-c-moves" / MOVE / "folders"
        lines = path.read_bytes().splitlines(keepends=True)
        self.assertEqual(json.loads(lines[1])[1]["step"], "ended")
        lines[1] = b"?" + lines[1][1:]
        path.write_bytes(b"".join(lines))
        self.fresh()
        self.works("place", MOVE, 1)
        items = self.items()
        self.assertEqual({name: item["status"] for name, item in items.items()}["c"], "placed")
        self.assertEqual({name: item["status"] for name, item in items.items()}["b"], "placed")


class Kept(Desk):
    """Take back may refuse. It never loses anything."""

    def helper(self, code, *arguments, **more):
        """Another program, which has said that it is ready."""
        running = subprocess.Popen([sys.executable, "-I", "-c", code + "\nprint('ready', flush=True)\nimport sys; sys.stdin.read()", *map(str, arguments)],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, **more)  # fmt: skip
        self.addCleanup(running.wait)
        self.addCleanup(running.stdout.close)
        self.addCleanup(running.stdin.close)
        self.assertEqual(running.stdout.readline(), b"ready\n")
        return running

    def end(self, running):
        running.communicate()

    def test_what_somebody_uses_stays(self):
        uses = {
            "the current folder": (lambda shop: self.helper("", cwd=shop / "deep")),
            "the folder itself": (lambda shop: self.helper("", cwd=shop)),
            "an open file": (lambda shop: self.helper("import sys; file = open(sys.argv[1])", shop / "a")),
            "a file in memory": (lambda shop: self.helper(
                # Python's own keeps the file open.
                "import ctypes, os, sys\nfile = os.open(sys.argv[1], os.O_RDWR)\nlibrary = ctypes.CDLL(None)\nlibrary.mmap.restype = ctypes.c_void_p\n"
                "assert library.mmap(None, ctypes.c_size_t(1), 3, 1, file, ctypes.c_long(0)) != ctypes.c_void_p(-1).value\nos.close(file)", shop / "a")),
        }  # fmt: skip
        real, moved = os.rename, []

        def seen(source, target, **more):
            moved.append(str(target))
            return real(source, target, **more)

        for name, use in uses.items():
            with self.subTest(name):
                self.copy(*self.folders(shop={"a": b"a", "deep/b": b"b"}))
                before = self.there()
                running = use(self.workspace / "shop")
                moved.clear()
                self.kit.os.rename = seen
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
                self.assertEqual((self.items()["shop"]["back"], self.items()["shop"]["back_why"]), ("stayed", "in-use"))
                self.assertEqual(self.there(), before)
                # Whoever is in there notices nothing of it.
                self.assertEqual([path for path in moved if "/back/" in path], [])
                self.nothing_waits()
                self.end(running)
                # Whoever asks again gets another look.
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 2, "stayed": 0})
                self.assertEqual(self.there(), {})
                self.anew()

    def test_a_loose_file_that_somebody_uses_stays(self):
        self.copy([File("workspace/a", b"a"), File("workspace/b", b"b")])
        running = self.helper("import sys; file = open(sys.argv[1], 'a')", self.workspace / "a")
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 1})
        self.assertEqual((self.there(), self.items()["a"]["back_why"]), ({"a": b"a"}, "in-use"))
        self.end(running)
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {})

    def test_who_comes_while_it_was_moved_away_is_seen(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        real, came = os.rename, []

        def late(source, target, **more):
            real(source, target, **more)
            if "/back/" in str(target):
                came.append(self.helper("", cwd=target))

        self.kit.os.rename = late
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual((self.there(), self.items()["shop"]["back_why"]), ({"shop": None, "shop/a": b"a"}, "in-use"))
        self.end(came[0])

    def test_what_is_written_while_it_removes_goes_back_to_where_people_see_it(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b", "c": b"c", "deep/d": b"d", "other/e": b"e"}))
        real, away, began = os.rename, self.waiting / "back/0", []

        def late(source, target, **more):
            if "/gone/" in str(target) and not began:
                began.append(1)
                # Somebody who is not to be seen from here.
                (away / "new").write_bytes(b"new")
                (away / "b").write_bytes(b"B")
                (away / "deep").chmod(0o700)
                (away / "other/new").mkdir()
            return real(source, target, **more)

        self.kit.os.rename = late
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        item = self.items()["shop"]
        self.assertEqual((item["back"], item["back_why"], item["left"]), ("stayed", "left", 2))
        there = {path: data for path, data in self.there().items() if data}
        self.assertEqual(there, {"shop/new": b"new", "shop/b": b"B"})
        self.assertTrue((self.workspace / "shop/other/new").is_dir())
        self.assertTrue((self.workspace / "shop/deep").is_dir())
        self.nothing_waits()

    def test_a_file_that_somebody_opens_while_it_is_looked_at_is_kept(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        real, held = self.kit.sum_of, []

        def looks(file, *more):
            found = real(file, *more)
            for slot in self.waiting.glob("gone/*"):
                # It would wait for us, and the system tells us so with a signal.
                with self.assertRaises(BlockingIOError):
                    held.append(os.open(slot, os.O_WRONLY | os.O_NONBLOCK))
                held.append(slot)
            return found

        self.kit.sum_of = looks
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual((len(held), self.there()), (1, {"shop": None, "shop/a": b"a"}))

    def test_a_file_whose_place_is_gone_goes_to_the_top(self):
        self.copy(*self.folders(shop={"a": b"a", "deep/d": b"d"}))
        real = os.rename

        def late(source, target, **more):
            real(source, target, **more)
            if str(target).endswith("/gone/0-3"):
                Path(target).write_bytes(b"D")
                os.rmdir(self.waiting / "back/0/deep")

        self.kit.os.rename = late
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        self.assertEqual((self.there(), self.items()["shop"]["left"]), ({"shop": None, "shop/d": b"D"}, 1))
        self.nothing_waits()

    def test_what_stayed_of_a_half_copy_is_still_counted_right_the_second_time(self):
        self.bring(*self.folders(a={"x": b"x"}, b={"x": b"x"}, c={"x": b"x"}))
        note = self.kit.Record.note

        def noted(log, name, item):
            note(log, name, item)
            if item["step"] == "ended":
                raise Cut

        self.kit.Record.note = noted
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        self.fresh()
        (self.workspace / "a/x").write_bytes(b"mine")
        for _ in range(3):
            self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(self.there(), {"a": None, "a/x": b"mine"})

    def test_a_file_that_changes_while_it_is_removed_is_kept(self):
        for change in ("written over", "a new one of its name", "both", "opened"):
            with self.subTest(change):
                self.copy(*self.folders(shop={"a": b"a"}))
                real, came = os.rename, []

                def late(source, target, change=change, real=real, came=came, **more):
                    if "/gone/" in str(target) and not came:
                        path = self.waiting / "back/0/a"
                        if change == "opened":
                            came.append(self.helper("import sys; file = open(sys.argv[1], 'r+')", path))
                        else:
                            came.append(None)
                        if change in ("written over", "both"):
                            path.write_bytes(b"A")
                        real(source, target, **more)
                        if change in ("a new one of its name", "both"):
                            path.write_bytes(b"new")
                        return None
                    return real(source, target, **more)

                self.kit.os.rename = late
                self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
                wanted = {"written over": {"shop/a": b"A"}, "a new one of its name": {"shop/a": b"new"}, "opened": {"shop/a": b"a"},
                          "both": {"shop/a": b"new", "shop/a-2": b"A"}}[change]  # fmt: skip
                self.assertEqual(self.there(), {"shop": None, **wanted})
                if came[0]:
                    self.end(came[0])
                self.anew()

    def test_what_cannot_be_removed_comes_back_and_nobody_is_blocked(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b"}))
        real, once = os.remove, set()

        def denied(path, **more):
            if "/gone/" in str(path) and path not in once:
                once.add(path)
                raise PermissionError(errno.EACCES, "denied")
            return real(path, **more)

        self.kit.os.remove = denied
        self.works("take-back", MOVE)
        there = {data for data in self.there().values() if data}
        self.assertEqual(there, {b"a", b"b"})
        # Another copy is possible.
        self.begin(OTHER_MOVE)
        self.works("cancel", OTHER_MOVE)
        self.fresh()
        self.assertEqual(self.works("state", MOVE)["state"], "taken-back")

    def test_a_take_back_that_cannot_go_on_is_ended_by_cancel(self):
        self.copy(*self.folders(shop={"a": b"a"}, docs={"b": b"b"}))
        real = os.rename

        def denied(source, target, **more):
            if "/back/" in str(target):
                (Path(source) / "a").write_bytes(b"mine")
            if "/back/" in str(source):
                raise PermissionError(errno.EACCES, "denied")
            return real(source, target, **more)

        self.kit.os.rename = denied
        self.fails("failed", "take-back", MOVE)
        self.fails("other-move", "begin", OTHER_MOVE, self.plan())
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
        item = self.items()["shop"]
        self.assertEqual((item["back"], item["back_why"], item["why"]), ("stayed", "given-up", "in-the-way"))
        self.assertEqual(set(self.items()), {"shop", "docs"})
        self.assertEqual((self.workspace / item["to"] / "a").read_bytes(), b"mine")
        self.assertEqual((self.workspace / "docs/b").read_bytes(), b"b")
        # Everything else goes on, and it is still there.
        self.begin(OTHER_MOVE)
        self.works("cancel", OTHER_MOVE)
        self.assertEqual((self.workspace / item["to"] / "a").read_bytes(), b"mine")

    def test_cancel_puts_everything_back_when_it_can(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b"}))
        real = os.rename

        def cut(source, target, **more):
            real(source, target, **more)
            if "/gone/" in str(target):
                raise Cut

        self.kit.os.rename = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
        self.assertEqual({data for data in self.there().values() if data}, {b"a", b"b"})
        self.nothing_waits()

    def test_cancel_says_what_was_removed_already_and_where_the_rest_is(self):
        for is_possible in (True, False):
            with self.subTest(is_possible):
                files, more = self.folders(shop={"a": b"a", "b": b"b", "c": b"c"})
                self.copy([*files, File("workspace/loose", b"l")], more)
                real, count = os.rename, []

                def cut(source, target, real=real, count=count, **more):
                    if "/gone/" in str(target) and "loose" not in str(target):
                        count.append(1)
                        if len(count) == 2:
                            real(source, target, **more)
                            raise Cut
                    return real(source, target, **more)

                def refuses(real):
                    def change(source, target, **more):
                        if "/gone/" in str(source):
                            raise PermissionError(errno.EACCES, "denied")
                        return real(source, target, **more)

                    return change

                self.kit.os.rename = cut
                with self.assertRaises(Cut):
                    self.call("take-back", MOVE)
                self.fresh()
                if not is_possible:
                    self.kit.os.link, self.kit.os.rename = refuses(os.link), refuses(os.rename)
                self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
                item = self.items()["shop"]
                # The loose one was removed, and one of the three.
                self.assertEqual((item["back"], item["back_why"], item["left"]), ("stayed", "given-up", 1 + is_possible))
                self.assertEqual(item.get("rest"), None if is_possible else f".triple-c-moves/{MOVE}/gone")
                self.assertEqual(set(self.items()), {"loose", "shop"})
                if not is_possible:
                    self.assertEqual(len(list((self.workspace / item["rest"]).iterdir())), 1)
                self.assertEqual(len([path for path in self.there() if path.startswith("shop/")]), 1 + is_possible)
                self.begin(OTHER_MOVE)
                self.works("cancel", OTHER_MOVE)
                self.anew()

    @needs_git
    def test_the_rest_of_what_was_given_up_can_be_taken_back_again(self):
        """Ended after each single thing that it removes. What is missing then is our own doing, but
        what somebody has changed or made since still keeps the rest."""
        files = [*(file for file in archives.what_came() if file.path.startswith(SHOP)), File(f"{SHOP}/deep/er/b", b"b")]
        more = [
            archives.folder("shop", files, links=1), archives.link("shop/to", "price.txt"),
            archives.repository("shop", ["main"], head=archives.HEAD, changed=1, new=3), archives.remote(),
        ]  # fmt: skip
        other = File("workspace/other/a", b"a")

        def nothing():
            pass

        def adds():
            (self.workspace / "shop/new").write_bytes(b"new")

        def changes():
            there = sorted((self.workspace / "shop").rglob("*"))
            one = next((path for path in there if path.is_file() and not path.is_symlink()), self.workspace / "shop/new")
            one.touch()
            one.chmod(0o600)
            one.write_bytes(b"mine")

        ends, step = collections.Counter(), 0
        while True:
            step += 1
            for somebody in (nothing, adds, changes):
                self.copy([*files, other], [*more, archives.folder("other", [other])])
                real, seen = os.remove, [0]

                def cut(path, *, real=real, seen=seen, last=step, **others):
                    if "/gone/" in str(path):
                        seen[0] += 1
                        if seen[0] == last:
                            raise Cut
                    return real(path, **others)

                self.kit.os.remove = cut
                try:
                    self.call("take-back", MOVE)
                except Cut:
                    is_cut = True
                else:
                    is_cut = False
                self.fresh()
                if not is_cut:
                    break
                with self.subTest(step, somebody=somebody.__name__):
                    self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
                    if not (self.workspace / "shop").exists():
                        self.anew()
                        continue
                    somebody()
                    before = self.there()
                    answer = self.works("take-back", MOVE)
                    item = self.items()["shop"]
                    if somebody is nothing:
                        self.assertEqual((answer["back"]["stayed"], item["back"], self.there()), (0, "removed", {}))
                    else:
                        self.assertEqual((item["back"], item["back_why"]), ("stayed", "changed"))
                        mine = {path: data for path, data in before.items() if path.startswith("shop")}
                        self.assertEqual(self.there(), mine)
                        self.assertEqual(item["left"], sum(data is not None for data in mine.values()))
                    ends[somebody.__name__] += 1
                    self.nothing_waits()
                self.anew()
            if not is_cut:
                break
        self.assertGreater(min(ends[one.__name__] for one in (nothing, adds, changes)), 10, ends)

    def test_what_somebody_removed_is_a_change_each_time(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b"}))
        os.remove(self.workspace / "shop/a")
        for _ in range(3):
            self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
            self.assertEqual(self.items()["shop"]["back_why"], "changed")
            self.assertEqual(self.there(), {"shop": None, "shop/b": b"b"})
        # Given up before anything was removed, it is the same.
        real = self.kit.take_group
        self.kit.take_group = lambda *_: exec("raise Cut", {"Cut": Cut})
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.kit.take_group = real
        self.fresh()
        self.works("cancel", MOVE)
        self.assertEqual(self.items()["shop"]["back_why"], "given-up")
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        self.assertEqual(self.there(), {"shop": None, "shop/b": b"b"})

    def test_what_was_given_up_twice_can_be_taken_back_again(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b", "c": b"c"}))
        real = self.kit.os.remove

        def cut(path, **more):
            real(path, **more)
            if "/gone/" in str(path):
                raise Cut

        def power_fails(*_):
            raise Cut

        for name, fails in (("remove", cut), (None, power_fails)):
            if name:
                self.kit.os.remove = fails
            else:
                # Before it has decided anything.
                self.kit.take_group = fails
            with self.assertRaises(Cut):
                self.call("take-back", MOVE)
            self.fresh()
            self.works("cancel", MOVE)
            item = self.items()["shop"]
            self.assertEqual((item["back_why"], item["left"], item["removed"]), ("given-up", 2, 1))
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), {})

    def test_the_rest_is_not_lost_if_the_next_take_back_ends_at_its_very_start(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b", "c": b"c"}))
        real, ends = self.kit.os.remove, []

        def cut(path, **more):
            real(path, **more)
            if "/gone/" in str(path):
                raise Cut

        self.kit.os.remove = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.works("cancel", MOVE)
        # It has noted what can go back, but not yet that it is at it.
        for _ in range(2):
            become = self.kit.Move.become

            def ended(move, state, **more):
                if state == "taking-back":
                    ends.append(state)
                    raise Cut
                return become(move, state, **more)

            self.kit.Move.become = ended
            with self.assertRaises(Cut):
                self.call("take-back", MOVE)
            self.fresh()
        self.assertEqual(len(ends), 2)
        self.assertEqual(self.works("state", MOVE)["state"], "taken-back")
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), {})

    def test_what_lies_in_two_places_is_never_said_to_be_gone(self):
        """One file could not go back into its folder when it was given up."""
        self.copy(*self.folders(shop={"a": b"a", "b": b"b", "c": b"c"}))
        real, count = os.rename, []

        def cut(source, target, **more):
            real(source, target, **more)
            if "/gone/" in str(target):
                count.append(1)
                if len(count) == 2:
                    raise Cut

        def refuses(real):
            def change(source, target, **more):
                if "/gone/" in str(source):
                    raise PermissionError(errno.EACCES, "denied")
                return real(source, target, **more)

            return change

        self.kit.os.rename = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.kit.os.link, self.kit.os.rename = refuses(os.link), refuses(os.rename)
        self.works("cancel", MOVE)
        self.assertIn("rest", self.items()["shop"])
        self.fresh()
        before = sorted(data for data in self.there().values() if data)
        answer = self.works("take-back", MOVE)
        after = sorted(data for data in self.there().values() if data)
        self.assertEqual(answer["back"]["stayed"] > 0, bool(after), (before, after, self.items()))

    def test_a_loose_file_that_cannot_go_back_is_not_said_to_be_there(self):
        self.copy([File("workspace/a", b"a"), File("workspace/b", b"b")])
        real = os.rename

        def late(source, target, **more):
            if str(target).endswith("/gone/loose-a"):
                (self.workspace / "a").write_bytes(b"mine")
            if "/gone/" in str(source):
                raise PermissionError(errno.EACCES, "denied")
            return real(source, target, **more)

        def denied(*_, **__):
            raise PermissionError(errno.EACCES, "denied")

        self.kit.os.rename, self.kit.os.link = late, denied
        self.fails("failed", "take-back", MOVE)
        self.fresh()
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 1})
        self.assertEqual(self.there(), {"a": b"mine"})

    @needs_git
    def test_an_index_that_leads_elsewhere_by_now_is_a_change(self):
        fill(self.desktop / "shop")
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        (self.workspace / "shop/.git/index").write_bytes(archives.index_file([("../a", 0o100644, "a" * 40, 0, 0)]))
        self.works("take-back", MOVE)
        self.assertEqual((self.items()["shop"]["back"], self.items()["shop"]["back_why"]), ("stayed", "changed"))

    @needs_git
    def test_of_two_that_belong_together_one_can_be_removed_and_one_be_left(self):
        self.with_worktrees()
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        real, new = os.rename, self.waiting / "back/0/new"

        def late(source, target, **more):
            if "/gone/" in str(target) and new.parent.exists():
                new.write_bytes(b"new")
            return real(source, target, **more)

        self.kit.os.rename = late
        for _ in range(2):
            self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
            self.assertEqual(sorted(item["back"] for item in self.items().values()), ["removed", "stayed"])
            self.fresh()
        self.assertEqual([data for data in self.there().values() if data], [b"new"])

    def test_cancel_knows_a_folder_that_had_just_got_its_name(self):
        self.bring(*self.folders(shop={"a": b"a"}))
        Named.cut_after(self, "shop", "after")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        self.fresh()

        def cut(_):
            raise Cut

        self.kit.settle_all = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        self.assertEqual(self.works("cancel", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(self.items()["shop"]["back"], "stayed")

    @needs_git
    def test_an_index_that_changes_at_the_last_moment_stays(self):
        fill(self.desktop / "shop")
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        real, index = self.kit.touched, self.waiting / "back/0/.git/index"

        def late(*arguments):
            found = real(*arguments)
            index.write_bytes(b"mine")
            return found

        self.kit.touched = late
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        self.assertEqual((self.workspace / "shop/.git/index").read_bytes(), b"mine")

    def test_cancel_ends_no_move_of_format_1_that_is_taken_back(self):
        self.works("begin", MOVE, test_move.Test.plan(self))
        data = test_move.archives.bundle(test_move.archives.first_bundle())
        test_move.Test.send(self, data)
        folder = self.claude / ".triple-c-moves" / MOVE
        for piece in self.waiting.glob("pieces/*"):
            piece.rename(folder / "pieces" / piece.name)
        self.works("unpack", MOVE, 1, len(data), hashlib.sha256(data).hexdigest())
        self.works("place", MOVE, 1)
        state = folder / "state.json"
        said = json.loads(state.read_text())
        state.write_text(json.dumps({**said, "state": "taking-back"}))
        self.fails("wrong-state", "cancel", MOVE)

    @needs_git
    def test_what_somebody_borrows_from_stays(self):
        fill(self.desktop / "shop")
        files, more = self.take()

        def shared():
            git(self.workspace, "clone", "-q", "-s", str(self.workspace / "shop"), str(self.workspace / "mine"))

        def shared_at_home():
            git(self.workspace, "clone", "-q", "-s", str(self.workspace / "shop"), str(self.claude.parent / "mine"))

        def tied():
            (self.workspace / "mine").mkdir()
            (self.workspace / "mine/.git").write_text(f"gitdir: {self.workspace}/shop/.git\n")

        def over_a_link():
            (self.workspace / "mine/.git").mkdir(parents=True)
            (self.workspace / "mine/.git/objects").symlink_to(self.workspace / "shop/.git/objects")

        for borrow in (shared, shared_at_home, tied, over_a_link):
            with self.subTest(borrow.__name__):
                self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                borrow()
                before = self.there()
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
                self.assertEqual((self.items()["shop"]["back_why"], self.there()), ("borrowed", before))
                for path in (self.workspace / "mine", self.claude.parent / "mine"):
                    if path.exists():
                        shutil.rmtree(path)
                self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
                self.assertEqual(self.there(), {})
                self.anew()

    @needs_git
    def test_if_there_is_too_much_to_look_at_it_stays(self):
        fill(self.desktop / "shop")
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        self.kit.WALK_SECONDS = -1
        self.works("take-back", MOVE)
        self.assertEqual((self.items()["shop"]["back"], self.items()["shop"]["back_why"]), ("stayed", "unsure"))


    def in_time(self, *command):
        """An answer, and not a call that waits for ever."""

        def too_long(*_):
            raise Cut("it hangs")

        before = signal.signal(signal.SIGALRM, too_long)
        signal.alarm(60)
        try:
            return self.works(*command)
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, before)

    @needs_git
    def test_nothing_odd_that_lies_around_stops_the_look_for_borrowers(self):
        fill(self.desktop / "shop")
        files, more = self.take()

        def alternates(name, data):
            path = self.workspace / name / "objects/info/alternates"
            path.parent.mkdir(parents=True)
            path.write_bytes(data)

        def odd():
            alternates("nul", b"/a\0b\n\0\n")
            alternates("long", b"/" + b"x" * 5000 + b"\n" + b"/x" * 20_000)
            alternates("signs", b"\xff\xfe\n\n#\n\"\n")
            (self.workspace / "folder/objects/info/alternates").mkdir(parents=True)
            (self.workspace / "pipe/objects/info").mkdir(parents=True)
            os.mkfifo(self.workspace / "pipe/objects/info/alternates")
            os.mkfifo(self.workspace / "pipe/.git")
            (self.workspace / "nul/.git").write_bytes(b"gitdir: a\0b\n")
            (self.workspace / "long/.git").symlink_to(".git")
            (self.workspace / "links").mkdir()
            for number in range(1500):
                (self.workspace / f"links/{number}").symlink_to(str(number + 1))
            (self.workspace / "links/objects").symlink_to("0")
            with socket.socket(socket.AF_UNIX) as one:
                one.bind(str(self.workspace / ".git"))

        odd()
        before = self.there()
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.assertEqual(self.in_time("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(self.there(), before)
        # Nor does a file with more lines than anybody can look at, but then nobody can tell.
        self.anew()
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        self.kit.MOST_LENDERS = 1000
        alternates("lines", b"/a\n" * 2000)
        self.in_time("take-back", MOVE)
        self.assertEqual(self.items()["shop"]["back_why"], "unsure")
        # One that is real is still found beside all of these, whatever signs are in its name.
        self.anew()
        self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
        odd()
        alternates("mine", b"/a\0b\n/dev/null\n" + os.fsencode(self.workspace / "shop/.git/objects") + b"\n")
        self.in_time("take-back", MOVE)
        self.assertEqual(self.items()["shop"]["back_why"], "borrowed")

    @needs_git
    def test_a_borrower_below_a_folder_with_an_odd_name_is_found(self):
        name = "sh\u2028op\x0b"
        (self.workspace / name).mkdir()
        fill(self.desktop / "shop")
        self.copy(*self.take(), bytes=1 << 24, workspace_bytes=1 << 23)
        (self.workspace / name / "link").symlink_to("../shop")
        path = self.workspace / "mine/objects/info/alternates"
        path.parent.mkdir(parents=True)
        path.write_text(f"{self.workspace}/{name}/link/.git/objects\n")
        self.works("take-back", MOVE)
        self.assertEqual(self.items()["shop"]["back_why"], "borrowed")

    @needs_git
    def test_borrowers_are_looked_for_once_also_if_that_takes_too_long(self):
        for name in ("one", "two", "three"):
            (self.desktop / name).mkdir()
            fill(self.desktop / name)
        self.desktop.joinpath("shop").rmdir()
        files, more = self.take()
        for takes in (61, 0):
            with self.subTest(takes):
                self.copy(files, more, bytes=1 << 24, workspace_bytes=1 << 23)
                walks, clock, real = [], [0], os.scandir

                def looks(path, walks=walks, clock=clock, real=real, takes=takes):
                    clock[0] += takes
                    walks.append(path)
                    return real(path)

                self.kit.os.scandir = looks
                self.kit.time = types.SimpleNamespace(**{**vars(time), "monotonic": lambda clock=clock: time.monotonic() + clock[0]})
                self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 3 if takes else 0)
                self.assertEqual({item.get("back_why") for item in self.items().values()}, {"unsure" if takes else None})
                self.assertEqual(walks.count(str(self.claude.parent)), 1)
                self.anew()

    def test_a_disk_that_tells_nobody_who_has_a_file_open_still_lets_it_be_removed(self):
        self.copy(*self.folders(shop={"a": b"a", "b": b"b"}))

        def refuses(file, what, *more):
            if what == fcntl.F_SETLEASE:
                raise BlockingIOError(errno.EAGAIN, "no")
            return fcntl.fcntl(file, what, *more)

        self.kit.fcntl = types.SimpleNamespace(**{**vars(fcntl), "fcntl": refuses})
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 2, "stayed": 0})
        self.assertEqual(self.there(), {})
        self.nothing_waits()

    def test_if_it_cannot_be_seen_what_the_disk_tells_an_open_file_is_kept(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        real = os.open

        def full(path, *more, **others):
            if str(path).endswith("/lease"):
                raise OSError(errno.ENOSPC, "full")
            return real(path, *more, **others)

        def refuses(file, what, *more):
            if what == fcntl.F_SETLEASE:
                raise BlockingIOError(errno.EAGAIN, "somebody has it")
            return fcntl.fcntl(file, what, *more)

        self.kit.os.open = full
        self.kit.fcntl = types.SimpleNamespace(**{**vars(fcntl), "fcntl": refuses})
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        self.assertEqual(self.there(), {"shop": None, "shop/a": b"a"})

    def test_two_kills_leave_no_second_copy_of_a_file(self):
        for loose in (False, True):
            with self.subTest(loose=loose):
                if loose:
                    self.copy([File("workspace/a", b"a")])
                else:
                    self.copy(*self.folders(shop={"a": b"a"}))
                rename, remove = os.rename, os.remove

                def out(source, target, rename=rename, **more):
                    rename(source, target, **more)
                    if "/gone/" in str(target):
                        raise Cut

                def named_twice(path, remove=remove, **more):
                    if "/gone/" in str(path):
                        raise Cut
                    return remove(path, **more)

                self.kit.os.rename = out
                with self.assertRaises(Cut):
                    self.call("take-back", MOVE)
                self.fresh()
                self.kit.os.remove = named_twice
                with self.assertRaises(Cut):
                    self.call("take-back", MOVE)
                self.fresh()
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 0})
                self.assertEqual(self.there(), {})
                self.nothing_waits()
                self.anew()


class Damaged(Test):
    """A record of ours that is cut off or wrong blocks nobody, and hides nothing."""

    FILES = {"a": b"a", "b": b"b", "c": b"c", "deep/d": b"d"}

    def cut_off(self, loose=False):
        """Killed while a file is out of its place, in a folder where somebody has written."""
        files, more = self.folders(shop=self.FILES, docs={"e": b"e"})
        self.copy([*files, File("workspace/note", b"note")], more)
        real, count = os.rename, []

        def cut(source, target, **more):
            real(source, target, **more)
            if "/gone/loose" in str(target) and loose:
                Path(target).write_bytes(b"new")
                raise Cut
            if "/gone/0-" in str(target):
                count.append(1)
                if len(count) == 2:
                    (self.waiting / "back/0/new").write_bytes(b"new")
                    Path(target).write_bytes(b"B")
                    raise Cut

        self.kit.os.rename = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        found = {path.read_bytes() for one in ("back", "gone") for path in (self.waiting / one).rglob("*") if path.is_file()}
        self.assertTrue(found)
        return found

    def damages(self, data):
        """The same file damaged in each of these ways, and what that is called."""
        yield "empty", b""
        yield "half", data[: len(data) // 2]
        yield "other", bytes(range(256))
        yield "no list", b"[]\n{}\n1\n"
        lines = data.splitlines(keepends=True) if data[:2] != b"\x1f\x8b" else []
        for number, line in enumerate(lines):
            for name, new in (
                ("away", b""), ("garbled", b"?" + line[1:]), ("cut", line[: len(line) // 2] + b"\n"),
                # Still a line as it has to be, but with other words in it.
                ("another number", re.sub(rb"[0-9](?=[,}])", lambda one: b"%d" % ((int(one[0]) + 1) % 10), line)),
                ("another step", line.replace(b"ended", b"stayed").replace(b"removing", b"ended").replace(b"taking-back", b"done")),
                ("another name", line.replace(b"shop", b"shoq")),
            ):  # fmt: skip
                if new != line:
                    yield f"line {number} {name}", b"".join([*lines[:number], new, *lines[number + 1 :]])
        for at in range(0, len(data), max(1, len(data) // 12)):
            yield f"byte {at}", data[:at] + bytes([data[at] ^ 1]) + data[at + 1 :]

    def every_damage(self, records, *ways, hidden, check):
        kept = self.root / "kept"
        kept.mkdir()
        subprocess.run(["cp", "-a", str(self.root / "claude"), str(self.root / "workspace"), str(kept)], check=True)
        for record in records:
            path = f"claude/.triple-c-moves/{MOVE}/{record}"
            for name, data in (("gone", None), *self.damages((kept / path).read_bytes())):
                for way in ways:
                    with self.subTest(record=record, damage=name, way=way):
                        self.base = self.root / "try"
                        if self.base.exists():
                            shutil.rmtree(self.base)
                        self.base.mkdir()
                        subprocess.run(["cp", "-a", *map(str, kept.iterdir()), str(self.base)], check=True)
                        self.fresh()
                        if data is None:
                            (self.base / path).unlink()
                        else:
                            (self.base / path).write_bytes(data)
                        for command in way:
                            self.fresh()
                            answer = self.call(*command)
                            if answer["ok"] and command[0] != "state":
                                break
                        check(hidden, command[0])

    def ends_well(self, hidden, how):
        """Everything that was hidden is where people see it, and named, and nobody is blocked. Only
        what is still as it was placed may be removed."""
        hidden = hidden if how == "cancel" else hidden & {b"new", b"B"}
        self.fresh()
        self.begin(OTHER_MOVE)
        self.works("cancel", OTHER_MOVE)
        self.assertEqual([one for name in ("back", "gone") for one in (self.waiting / name).glob("*")], [])
        there = {path: data for path, data in self.there().items() if data}
        self.assertLessEqual(hidden, set(there.values()))
        named = {item.get("to", name) for name, item in self.items().items()}
        for path, data in there.items():
            if data in hidden:
                self.assertIn(path.split("/")[0], named)

    WAYS = (("cancel", MOVE),), (("take-back", MOVE), ("cancel", MOVE))

    def test_whatever_is_damaged_what_was_moved_away_comes_back_and_is_named(self):
        hidden = self.cut_off()
        records = ("state.json", "folders", "folder-0", "folder-1", "log")
        self.every_damage(records, *self.WAYS, hidden=hidden, check=self.ends_well)

    def test_a_loose_file_that_was_moved_away_too(self):
        hidden = self.cut_off(loose=True)
        self.every_damage(("state.json", "folders"), *self.WAYS, hidden=hidden, check=self.ends_well)

    def test_without_a_state_already_a_question_brings_it_back(self):
        hidden = self.cut_off()
        path = self.claude / ".triple-c-moves" / MOVE / "state.json"
        path.write_bytes(path.read_bytes()[:-5])
        self.fresh()
        self.works("state")
        self.assertLessEqual(hidden, {data for data in self.there().values() if data})
        self.assertEqual(self.works("state", MOVE)["state"], "taken-back")
        self.assertEqual((self.items()["shop"]["back"], self.items()["shop"]["left"]), ("stayed", len(hidden)))
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")

    def test_what_nobody_knows_any_more_goes_into_a_folder_of_its_own(self):
        hidden = self.cut_off()
        (self.workspace / "left-over").mkdir()
        for name in ("folders", "folder-0"):
            (self.claude / ".triple-c-moves" / MOVE / name).write_bytes(b"?\n")
        self.fresh()
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        item = self.items()["left-over-2"]
        self.assertEqual((item["back"], item["back_why"], item["why"], item["left"]), ("stayed", "given-up", "unknown", len(hidden)))
        found = {data for path, data in self.there().items() if data and path.startswith("left-over-2/")}
        self.assertEqual(found, hidden)
        self.nothing_waits()
        # And again: it is only told.
        unknown = self.works("state", MOVE)["back"]["unknown"]
        self.fresh()
        self.assertEqual(self.works("take-back", MOVE)["back"]["unknown"], unknown)
        self.assertEqual({data for path, data in self.there().items() if data and path.startswith("left-over-2/")}, hidden)

    def test_what_nobody_knows_is_counted_the_same_the_second_time(self):
        self.cut_off()
        (self.workspace / "docs/e").write_bytes(b"mine")
        path = self.claude / ".triple-c-moves" / MOVE / "folders"
        lines = path.read_bytes().splitlines(keepends=True)
        path.write_bytes(b"".join(b"?\n" if b'"shop"' in line else line for line in lines))
        for _ in range(2):
            self.fresh()
            # `docs`, and the folder for what was in `shop`.
            self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 2, "unknown": 1})

    def test_what_it_was_called_is_not_guessed_if_the_list_is_damaged(self):
        self.cut_off()
        path = self.claude / ".triple-c-moves" / MOVE / "folder-0"
        path.write_bytes(path.read_bytes()[: path.stat().st_size // 2])
        self.fresh()
        self.works("take-back", MOVE)
        there = {name[5:]: data for name, data in self.there().items() if data and name.startswith("shop/")}
        self.assertEqual({name for name in there if name.startswith("left-over-")}, {name for name in there if name not in {*self.FILES, "new"}})
        self.assertEqual(len([name for name in there if name.startswith("left-over-")]), 1)
        self.assertEqual({there[name] for name in self.FILES if name in there} & {b"new"}, set())
        self.assertEqual((self.items()["shop"]["back_why"], self.items()["shop"]["left"]), ("left", len(there)))
        self.assertEqual(self.items()["shop"]["removed"], 0)

    def test_if_the_last_line_is_damaged_a_file_still_goes_back_to_its_place(self):
        self.cut_off()
        path = self.claude / ".triple-c-moves" / MOVE / "folders"
        *others, last = path.read_bytes().splitlines(keepends=True)
        self.assertEqual(json.loads(last)[1]["step"], "removing")
        path.write_bytes(b"".join(others) + b"?" + last[1:])
        self.fresh()
        self.works("take-back", MOVE)
        there = {name: data for name, data in self.there().items() if data}
        self.assertEqual(there, {"shop/a": b"B", "shop/b": b"b", "shop/c": b"c", "shop/new": b"new"})
        self.assertEqual(self.items()["shop"]["back_why"], "changed")

    @needs_git
    def test_a_repository_whose_list_is_damaged_comes_back_too(self):
        desk = self.root / "desktop"
        (desk / "shop").mkdir(parents=True)
        fill(desk / "shop")
        found = desktop.Desktop(archives, desk)
        self.copy(found.files, found.more, bytes=1 << 24, workspace_bytes=1 << 23)
        real = os.rename

        def cut(source, target, **more):
            real(source, target, **more)
            if "/gone/" in str(target):
                raise Cut

        self.kit.os.rename = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        path = self.claude / ".triple-c-moves" / MOVE / "folder-0"
        path.write_bytes(path.read_bytes()[: path.stat().st_size // 2])
        self.fresh()
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
        self.assertEqual((self.workspace / "shop/a").read_bytes(), (desk / "shop/a").read_bytes())

    def test_a_list_counts_only_if_all_of_it_is_right(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        path = self.claude / ".triple-c-moves" / MOVE / "folder-0"
        data, move = path.read_bytes(), self.kit.Move(MOVE)
        self.assertEqual(set(self.kit.read_manifest(move, 0)), {"shop", "shop/a"})
        # Its text is as it was, but not its sum.
        path.write_bytes(data[:-8] + bytes([data[-8] ^ 1]) + data[-7:])
        self.assertIsNone(self.kit.read_manifest(move, 0))
        path.write_bytes(b"")
        self.assertIsNone(self.kit.read_manifest(move, 0))

    def test_cancel_finds_what_a_move_without_a_state_has_hidden(self):
        hidden = self.cut_off()
        os.remove(self.claude / ".triple-c-moves" / MOVE / "state.json")
        self.fresh()
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
        self.ends_well(hidden, "cancel")
        self.fails("no-move", "cancel", MOVE[:-1] + "3")

    def test_if_that_goes_wrong_too_another_move_can_begin(self):
        self.cut_off()
        os.remove(self.claude / ".triple-c-moves" / MOVE / "state.json")
        self.fresh()

        def fails(_):
            raise KeyError

        self.kit.Files.give_up = staticmethod(fails)
        self.begin(OTHER_MOVE)
        self.assertTrue(list((self.waiting / "back").iterdir()))

    def test_cancel_ends_it_also_if_the_record_cannot_be_read(self):
        hidden = self.cut_off()
        path = self.claude / ".triple-c-moves" / MOVE / "folders"
        path.unlink()
        path.mkdir()
        self.fresh()
        self.fails("failed", "take-back", MOVE)
        self.fresh()
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
        self.assertLessEqual(hidden, {data for name, data in self.there().items() if name.startswith("left-over/")})
        self.begin(OTHER_MOVE)

    def test_a_list_that_makes_no_sense_does_not_end_the_take_back(self):
        self.bring(*self.folders(shop=self.FILES))
        Named.cut_after(self, "shop", "noted")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        self.fresh()

        def odd(*_):
            raise KeyError

        self.kit.Project = odd
        self.assertEqual(self.works("take-back", MOVE)["back"]["removed"], 4)
        self.assertEqual(self.there(), {})

    def test_what_cannot_be_moved_is_named_where_it_lies(self):
        hidden = self.cut_off()
        (self.claude / ".triple-c-moves" / MOVE / "folders").write_bytes(b"?\n")
        self.fresh()
        self.kit.move_folder = lambda *_: self.kit.os.rename("/nowhere", "/nowhere")
        self.works("cancel", MOVE)
        self.assertEqual((self.items()["left-over"]["left"], self.items()["left-over"]["rest"]), (len(hidden), f".triple-c-moves/{MOVE}"))
        self.assertNotIn("left-over", self.there())
        self.begin(OTHER_MOVE)
        self.works("cancel", OTHER_MOVE)

    def test_what_could_not_be_moved_is_tried_again(self):
        hidden = self.cut_off()
        (self.claude / ".triple-c-moves" / MOVE / "folders").write_bytes(b"?\n")
        self.fresh()
        self.kit.move_folder = lambda *_: self.kit.os.rename("/nowhere", "/nowhere")
        self.assertEqual(self.works("cancel", MOVE)["back"]["stayed"], 1)
        record = self.claude / ".triple-c-moves" / MOVE / "folders"
        size = record.stat().st_size
        self.works("cancel", MOVE)
        self.assertEqual(record.stat().st_size, size)
        kept = self.root / "kept"
        kept.mkdir()
        subprocess.run(["cp", "-a", str(self.root / "claude"), str(self.root / "workspace"), str(kept)], check=True)
        for verb in ("cancel", "take-back", "state", "begin"):
            with self.subTest(verb):
                self.base = self.root / verb
                self.base.mkdir()
                subprocess.run(["cp", "-a", *map(str, kept.iterdir()), str(self.base)], check=True)
                self.fresh()
                if verb == "begin":
                    self.begin(OTHER_MOVE)
                else:
                    self.works(verb, *[MOVE] * (verb != "state"))
                self.assertEqual(self.works("state", MOVE)["back"]["stayed"], 1)
                items = self.items()
                self.assertEqual(list(items), ["left-over"])
                self.assertEqual(items["left-over"]["left"], len(hidden))
                self.assertNotIn("rest", items["left-over"])
                self.assertEqual({data for name, data in self.there().items() if data and name.startswith("left-over/")}, hidden)

    def test_if_only_a_part_could_be_moved_the_rest_gets_another_name(self):
        hidden = self.cut_off()
        (self.claude / ".triple-c-moves" / MOVE / "folders").write_bytes(b"?\n")
        self.fresh()
        move_folder, count = self.kit.move_folder, []

        def once(*paths):
            count.append(1)
            if len(count) > 1:
                raise PermissionError
            move_folder(*paths)

        self.kit.move_folder = once
        self.works("cancel", MOVE)
        self.assertEqual(self.items()["left-over"]["left"], len(hidden))
        self.fresh()
        self.assertEqual(self.works("cancel", MOVE)["back"]["stayed"], 2)
        items = self.items()
        self.assertEqual(set(items), {"left-over", "left-over-2"})
        self.assertEqual(sum(item["left"] for item in items.values()), len(hidden))
        self.assertEqual([item for item in items.values() if "rest" in item], [])
        self.nothing_waits()

    def test_what_is_hidden_is_found_also_if_the_record_forgets_it_after_the_end(self):
        hidden = self.cut_off()
        folder = self.claude / ".triple-c-moves" / MOVE
        (folder / "folders").write_bytes(b"?\n")
        self.fresh()
        self.kit.move_folder = lambda *_: self.kit.os.rename("/nowhere", "/nowhere")
        self.works("cancel", MOVE)
        (folder / "folders").write_bytes(b"?\n")
        self.fresh()
        self.begin(OTHER_MOVE)
        self.assertEqual({data for name, data in self.there().items() if data and name.startswith("left-over/")}, hidden)
        self.assertEqual(self.works("state", MOVE)["back"]["stayed"], 2)

    def test_a_folder_that_somebody_makes_meanwhile_is_not_used(self):
        hidden = self.cut_off()
        (self.claude / ".triple-c-moves" / MOVE / "folders").write_bytes(b"?\n")
        self.fresh()
        mine, real = self.root / "mine", os.mkdir
        mine.mkdir()

        def late(path, *more, **others):
            if str(path).endswith("/left-over"):
                os.symlink(mine, path)
            return real(path, *more, **others)

        self.kit.os.mkdir = late
        self.works("cancel", MOVE)
        self.assertEqual(content(mine), {})
        self.assertEqual(self.items()["left-over-2"]["left"], len(hidden))

    def test_a_link_in_the_place_of_the_folder_of_a_move_is_not_followed(self):
        private = self.root / "private"
        for one in ("back/work", "gone", "pieces"):
            (private / one).mkdir(parents=True)
        for one in ("back/work/thesis", "gone/x", "pieces/y"):
            (private / one).write_bytes(b"mine")
        os.utime(private, (1, 1))
        before = content(private)
        self.waiting.parent.mkdir()
        self.waiting.symlink_to(private)
        os.utime(self.waiting, (1, 1), follow_symlinks=False)
        self.works("state")
        self.begin(OTHER_MOVE)
        self.assertEqual(content(private), before)
        self.assertNotIn("left-over", self.there())

    def test_nothing_that_was_damaged_while_it_placed_blocks_the_next_one(self):
        (self.workspace / "docs").mkdir()
        (self.workspace / "docs/mine").write_bytes(b"mine")
        files, more = self.folders(shop=self.FILES, docs={"e": b"e"})
        self.bring([*files, File("workspace/note", b"note")], more)
        Named.cut_after(self, "shop", "noted")
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)

        def check(*_):
            self.fresh()
            self.begin(OTHER_MOVE)
            self.works("cancel", OTHER_MOVE)
            self.assertEqual((self.workspace / "docs/mine").read_bytes(), b"mine")
            # What has its place has all of it, or is gone.
            shop = {path[5:]: data for path, data in self.there().items() if data and path.startswith("shop/")}
            self.assertIn(shop, ({}, self.FILES))

        way = (("place", MOVE, 1), ("take-back", MOVE), ("cancel", MOVE))
        records = ("state.json", "folders", "folder-0", "bundles/1/list", "bundles/1/lines", "log")
        self.every_damage(records, way, way[1:], hidden=None, check=check)

    def test_an_older_program_can_still_cancel_what_has_a_sum(self):
        self.begin()
        path = self.claude / ".triple-c-moves" / MOVE / "state.json"
        self.assertIn("sum", json.loads(path.read_text()))
        with_sum = json.loads(path.read_text())
        path.write_text(json.dumps({**with_sum, "state": "cancelled"}))
        self.fresh()
        self.assertEqual(self.works("state", MOVE)["state"], "cancelled")
        for other in ({**with_sum, "files": 7}, {key: value for key, value in with_sum.items() if key != "sum"}):
            path.write_text(json.dumps(other))
            self.fresh()
            self.fails("no-move", "state", MOVE)

    def test_a_way_out_that_meets_an_error_goes_on(self):
        files, more = self.folders(shop=self.FILES, docs={"e": b"e"})
        self.copy(files, more)
        real = os.rename

        def cut(source, target, **more):
            real(source, target, **more)
            if "/back/" in str(target):
                raise Cut

        self.kit.os.rename = cut
        with self.assertRaises(Cut):
            self.call("take-back", MOVE)
        self.fresh()
        let_go = self.kit.Files.let_go

        def fails(log, name, item):
            if name == "shop":
                raise KeyError(name)
            return let_go(log, name, item)

        self.kit.Files.let_go = staticmethod(fails)
        self.assertEqual(self.works("cancel", MOVE)["state"], "taken-back")
        items = self.items()
        self.assertEqual((items["shop"]["back"], items["shop"]["back_why"], items["shop"]["rest"]), ("stayed", "given-up", f".triple-c-moves/{MOVE}"))
        self.assertEqual((self.workspace / "docs/e").read_bytes(), b"e")


class SmallDisk(Test):
    """On a real disk of 64 MiB, which others fill."""

    def setUp(self):
        test_move.SmallDisk.may_fill(self)
        super().setUp()

    def fill(self, path, but):
        test_move.SmallDisk.fill(self, path, but)

    def test_it_is_full_while_it_unpacks_and_while_it_places(self):
        self.kit.LEAST_FREE = -(1 << 40)
        files = [File(f"{SHOP}/{n}", os.urandom(1 << 10) * 1024) for n in range(20)]
        self.begin(bytes=30 << 20, workspace_bytes=30 << 20)
        sent = self.send(archives.bundle(files, [archives.folder("shop", files)]), length=1 << 19)
        filler = self.root / "filler"
        self.fill(filler, 5 << 20)
        self.fails("no-room", "unpack", MOVE, *sent)
        os.remove(filler)
        self.works("unpack", MOVE, *sent)
        self.fill(filler, 0)
        self.fails("no-room", "place", MOVE, 1)
        self.assertEqual({name for name in self.there() if name.startswith("shop")}, set())
        self.assertEqual(self.works("state", MOVE)["failed"]["error"], "no-room")
        os.remove(filler)
        self.works("place", MOVE, 1)
        self.assertEqual(sum(data is not None for data in self.there().values()), 20)
        # And back again without any room.
        self.fill(filler, 0)
        self.works("take-back", MOVE)
        self.assertEqual(self.there(), {})


if __name__ == "__main__":
    sys.exit(test_move.run(dict(globals()), Path(__file__).read_text(), sys.argv[1:]))
