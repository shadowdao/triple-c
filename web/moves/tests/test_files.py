"""Tests of format 2, in which the files of a project come too: `triple-c-files` behind
`triple-c-move`, on directories that stand for ~/.claude and /workspace.

  python3 -I web/moves/tests/test_files.py           all but what needs a small disk
  ... --small-disk DIRECTORY                         only that, on a disk of 64 MiB

What needs git is left out without it. It runs with any Python from 3.9 on: run.sh does that.
"""

import ast
import base64
import collections
import contextlib
import errno
import gzip
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import shutil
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
SMALL_DISK = None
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
        test_move.SMALL_DISK = SMALL_DISK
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

    def bring(self, files, more=(), move=MOVE, **plan):
        """A move of one bundle, up to where it can be placed."""
        self.begin(move, **plan)
        self.unpack(archives.bundle(files, more, move=move), move=move)

    def copy(self, files, more=(), move=MOVE, **plan):
        self.bring(files, more, move, **plan)
        return self.works("place", move, 1)

    def folders(self, **folders):
        """Plain folders with these files, as a copy: `shop={"a": b"a"}`."""
        files = [File(f"workspace/{name}/{path}", data) for name, those in folders.items() for path, data in those.items()]
        return files, [archives.folder(name, files) for name in folders]

    def there(self):
        return content(self.workspace)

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
            self.assertEqual(there[path], file.data, path)
        self.assertEqual(there[f"{name}/latest.sh"], "-> bin/new.sh")
        self.assertNotIn(f"{name}/draft.txt", there)
        self.assertNotIn("docs/nothing", there)
        self.assertEqual((items["docs"]["links"], items["docs"]["links_left"]), (0, 1))
        self.assertEqual(there[f"{name}/.git/config"].decode(), CONFIG)
        if HAS_GIT:
            found = {"head": archives.HEAD, "branch": "main", "branches": 1, "stashes": 0, "changed": 1, "new": 2}
            self.assertEqual(items["shop"]["git"], found)
            self.assertNotIn("differs", items["shop"])
        else:
            self.assertEqual(items["shop"]["differs"], [{"repository": "shop", "what": ["git"]}])
        self.nothing_waits()
        self.works("take-back", MOVE)
        # Nobody can tell whether the index is the same.
        self.assertEqual(self.there() == {}, bool(HAS_GIT))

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
        for word in (*(word for word, _ in kit.RUNS), "bare-repository", "look", *kit.Files.answer()):
            self.assertIn(f"`{word}", text, word)
        self.assertIn(f"{kit.MOST_FOLDERS:,} folders", text)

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
            plan = self.plan(format=3)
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
        self.assertEqual(self.fails("other-format", "begin", MOVE, self.plan())["formats"], [1])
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
        left = {"nothing": "no", "through": "a/b", "round": "round", "round-1": "round-2", "round-2": "round-1", "over-nothing": "nothing"}
        links = [archives.link(f"shop/{path}", to) for path, to in {**good, **left}.items()]
        self.copy(files, [archives.folder("shop", files, links=len(links)), *links])
        there = self.there()
        self.assertEqual({path[5:]: to[3:] for path, to in there.items() if isinstance(to, str)}, good)
        for path in good:
            self.assertTrue((self.workspace / "shop" / path).exists(), path)
        item = self.items()["shop"]
        self.assertEqual((item["links"], item["links_left"]), (len(good), len(left)))

    def test_links_that_would_take_for_ever_are_refused(self):
        self.kit.MOST_STEPS = 10_000
        links = [archives.link(f"shop/{n}", "/".join(["."] * 400) + "/a") for n in range(50)]
        files = [File(f"{SHOP}/a", b"")]
        self.bring(files, [archives.folder("shop", files, links=50), *links])
        self.fails("refused", "place", MOVE, 1)

    def test_what_can_run_something_is_told(self):
        paths = {
            ".claude/settings.json": "claude-settings", "a/.claude/settings.local.json": "claude-settings", ".mcp.json": "mcp",
            "b/.vscode/tasks.json": "vscode-tasks", ".envrc": "envrc",
        }  # fmt: skip
        for path, word in paths.items():
            self.copy(*self.folders(shop={path: b"{}", "x.mcp.json": b"", ".vscode/other.json": b"", "HEAD": b""}))
            self.assertEqual(self.items()["shop"]["runs"], [word])
            self.anew()
        self.copy(*self.folders(shop={"x/HEAD": b"", "x/objects/a": b"", "x/refs/heads/a": b"", "objects/a": b"", "HEAD": b""}))
        self.assertEqual(self.items()["shop"]["runs"], ["bare-repository"])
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


@needs_git
class RealGit(Test):
    def setUp(self):
        super().setUp()
        self.desktop = self.root / "desktop"
        (self.desktop / "shop").mkdir(parents=True)

    def take(self, **more):
        found = desktop.Desktop(archives, self.desktop, **more)
        return found.files, found.more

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
                    self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 2})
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

    def test_without_git_it_goes_beside(self):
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
                self.assertEqual((item["to"], item["differs"]), ("shop-desktop", [{"repository": "shop", "what": ["git"]}]))
                # Then nobody can tell what is in its index.
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
                self.anew()


class TakeBack(Test):
    def setUp(self):
        super().setUp()
        self.files = [
            *(file for file in archives.what_came() if file.path.startswith(SHOP)), File(f"{SHOP}/deep/er/b", b"b"),
        ]  # fmt: skip
        self.more = [
            archives.folder("shop", self.files, links=1), archives.link("shop/to", "price.txt"),
            archives.repository("shop", head=archives.HEAD, branches=1, changed=1, new=3), archives.remote(),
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
            "a file has other rights": lambda: (shop / "price.txt").chmod(0o755),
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
                self.assertEqual(self.items()["shop"]["back"], "stayed")
                self.assertEqual(self.there(), before)
                self.nothing_waits()
                self.anew()

    def test_a_folder_that_somebody_removed_is_gone(self):
        self.copy(*self.folders(shop={"a": b"a"}))
        shutil.rmtree(self.workspace / "shop")
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 0})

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
        self.works("state")
        self.begin()
        self.works("cancel", MOVE)
        self.assertEqual([path.read_bytes() for path in self.waiting.glob("back/*/a")], [b"mine"])

    def test_loose_files_that_were_changed_stay(self):
        self.copy([File(f"workspace/{name}", b"x") for name in "abcd"])
        (self.workspace / "a").write_bytes(b"y")
        (self.workspace / "b").chmod(0o755)
        os.remove(self.workspace / "c")
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 2, "stayed": 2})
        self.assertEqual(self.there(), {"a": b"y", "b": b"x"})

    def test_if_our_record_is_damaged_all_stays_and_is_counted(self):
        for damaged in ("folders", "folder-0"):
            with self.subTest(damaged):
                self.copy(*self.folders(shop={"a": b"a"}))
                path = self.claude / ".triple-c-moves" / MOVE / damaged
                path.write_bytes(path.read_bytes()[: path.stat().st_size // 2])
                back = self.works("take-back", MOVE)["back"]
                self.assertEqual(back, {"removed": 0, "stayed": 0, "unknown": 1} if damaged == "folders" else {"removed": 0, "stayed": 1})
                self.assertEqual(self.there(), {"shop": None, "shop/a": b"a"})
                self.anew()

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
        """With a repository, a worktree in another folder, a folder whose name is taken, a loose
        file, and a conversation."""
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
            archives.repository("shop", head=archives.HEAD, branches=2, changed=1, new=2),
            archives.repository("tree", kind="worktree", of="shop", name="one", head=archives.HEAD, branch="one", branches=2, changed=1),
        ]  # fmt: skip
        self.assertEqual(first[0].path, files[0].path)
        (self.workspace / "docs").mkdir()
        (self.workspace / "docs/mine").write_bytes(b"mine")
        self.bring(files, more)

    WANTED = {"docs/mine": b"mine", "docs-desktop/a": b"a"}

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
            name: {path for path in there if path.startswith(name + "/")} for name in ("shop", "tree", "docs-desktop")
        }  # fmt: skip
        placed = self.root / "trial"
        self.base = real
        self.fresh()

        def check():
            found = self.there()
            self.assertEqual(set(found), set(there))
            text = str(self.workspace)
            self.assertEqual(found["tree/.git"].decode(), f"gitdir: {text}/shop/.git/worktrees/one\n")
            self.assertEqual(found["shop/.git/worktrees/one/gitdir"].decode(), f"{text}/tree/.git\n")
            self.assertEqual(self.items()["shop"].get("differs"), None)
            self.assertEqual(self.items()["docs"]["to"], "docs-desktop")
            state = self.works("state", MOVE)
            self.assertEqual((state["state"], state["failed"], state["counts"]["folder"]), ("done", None, {"placed": 3}))
            self.nothing_waits()
            self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
            self.assertEqual(self.there(), {"docs": None, "docs/mine": b"mine"})

        self.through(lambda: None, "place", MOVE, 1, check=check)

        def is_back():
            self.assertEqual(self.there(), {"docs": None, "docs/mine": b"mine"})
            back = self.works("state", MOVE)["back"]
            self.assertEqual((back["stayed"], "unknown" in back), (0, False))
            self.nothing_waits()

        # The paths in it are those of where it was placed, so it has to be placed there again.
        self.base = placed

        def moved():
            for path, text in (("tree/.git", "shop/.git/worktrees/one"), ("shop/.git/worktrees/one/gitdir", "tree/.git")):
                self.assertIn(text, (self.workspace / path).read_text())

        self.fresh()
        moved()
        self.through_in_place("take-back", MOVE, check=is_back)

    def through_in_place(self, *command, check):
        """As `through`, but always at the same path, which is written in ties."""
        kept = self.root / "kept"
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
                    self.works(*command)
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
                self.assertEqual(self.there(), {"docs": None, "docs/mine": b"mine"})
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
                    self.assertEqual((answer["at"], answer["needed"]), wanted)
                    self.assertFalse((self.workspace / ".triple-c-moves").exists())
                else:
                    self.works("begin", MOVE, plan)

    def test_without_room_for_more_files_it_does_not_begin(self):
        self.fake(1 << 60, 1 << 60, files=1500)
        self.assertEqual(self.fails("no-room", "begin", MOVE, self.plan())["at"], "workspace")

    def test_each_bundle_asks_again(self):
        self.begin()
        for home, workspace, at in ((1 << 60, 1 << 20, "workspace"), (1 << 20, 1 << 60, "home")):
            self.fresh()
            self.fake(home, workspace)
            sent = self.send(archives.bundle(archives.first_bundle()))
            self.assertEqual(self.fails("no-room", "unpack", MOVE, *sent)["at"], at)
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
                        for folder in ("shop", "tree"):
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


class SmallDisk(Test):
    """On a real disk of 64 MiB, which others fill."""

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
    wanted = [Format, OldAndNew, Calls, Names, Content, RealGit, TakeBack, CutOff, NoRoom]
    if sys.argv[1:2] == ["--small-disk"]:
        SMALL_DISK, wanted = sys.argv[2], [SmallDisk]
        del sys.argv[1:3]
    if len(sys.argv) > 1:
        unittest.main()
    tests = unittest.TestSuite(unittest.defaultTestLoader.loadTestsFromTestCase(one) for one in wanted)
    sys.exit(not unittest.TextTestRunner(verbosity=1).run(tests).wasSuccessful())
