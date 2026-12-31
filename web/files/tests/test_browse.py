"""Tests of the program that looks into the folders of a system, on a tree of real folders.

  python3 -I web/files/tests/test_browse.py

It runs with any Python from 3.9 on: run.sh does that. Some of it needs a user who is not root,
for whom nothing is forbidden; run as root, it says so and fails.
"""

import hashlib
import importlib.machinery
import itertools
import importlib.util
import io
import json
import os
import random
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
import unittest.mock
import zipfile
from pathlib import Path

PROGRAM = Path(__file__).resolve().parents[2] / "server/src/files/triple-c-browse"
STARTER = 'import os; exec(compile(os.environ.pop("BROWSE"), "triple-c-browse", "exec"))'
# What the service takes of an answer.
MOST_ANSWER = 60 << 10

# This call never ends if it is about `a` or an open file, and what waits for it keeps all that it has open even when it is killed:
# another process has the same, out of reach of whoever ends the program. That stands for a disk
# that waits in the kernel (sshfs). It cannot show that the kernel ends no such process: that
# needs such a disk, and so rights that a test has not. After half a minute it lets go.
STUCK = """
def _stuck(what, *_, _real=os.%s, **named):
    if type(what) is bytes and what != b"a":
        return _real(what, **named)
    if os.fork() == 0:
        os.setsid()
        __import__("time").sleep(30)
        os._exit(0)
    __import__("time").sleep(600)
os.%s = _stuck
"""

sys.dont_write_bytecode = True

# As in the program.
BLOCK = 32 << 10
NOTHING = bytes(32)


def wraps_in(lines):
    return "".join(f"    {line}\n" for line in lines.splitlines())


def load():
    loader = importlib.machinery.SourceFileLoader("browse", str(PROGRAM))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader("browse", loader))
    loader.exec_module(module)
    return module


def digits(path):
    return os.fsencode(path).hex()


def name_of(row):
    return bytes.fromhex(row["hex"]) if "hex" in row else row["name"].encode()


def content(root):
    """Everything below it, with what is in it: to see that nothing was touched."""
    found = {}
    for folder, folders, files in os.walk(os.fsencode(root)):
        for name in folders + files:
            path = os.path.join(folder, name)
            if os.path.islink(path):
                found[path] = ("link", os.readlink(path))
            elif os.path.isdir(path):
                found[path] = ("folder",)
            elif os.path.isfile(path):
                found[path] = ("file", Path(os.fsdecode(path)).read_bytes())
            else:
                found[path] = ("other",)
    return found


class Test(unittest.TestCase):
    def setUp(self):
        self.root = Path(os.path.realpath(tempfile.mkdtemp()))
        self.addCleanup(self.tear_down)
        self.work, self.outside = self.root / "workspace", self.root / "outside"
        self.home = self.root / "home"
        for folder in (self.work, self.outside, self.home):
            folder.mkdir()
        self.places = tuple(os.fsencode(one) for one in (self.work, self.home))
        self.kit = load()
        self.kit.PLACES = self.places

    def tear_down(self):
        for folder, folders, _ in os.walk(os.fsencode(self.root)):
            for path in (os.path.join(folder, name) for name in folders):
                if not os.path.islink(path):
                    os.chmod(path, 0o700)
        shutil.rmtree(self.root)

    def run_it(self, *arguments):
        """As the service calls it: a process of its own."""
        text = PROGRAM.read_text()
        there = 'PLACES = (b"/workspace", b"/home/claude", b"/tmp")'
        self.assertIn(there, text)
        env = {"BROWSE": text.replace(there, f"PLACES = {self.places!r}"), "PATH": "/usr/bin:/bin"}
        command = [sys.executable, "-I", "-c", STARTER, *map(str, arguments)]
        done = subprocess.run(command, env=env, capture_output=True, timeout=60, stdin=subprocess.DEVNULL)
        self.assertEqual(done.stderr, b"")
        self.assertEqual(done.stdout.count(b"\n"), 1)
        self.assertLess(len(done.stdout), MOST_ANSWER)
        answer = json.loads(done.stdout)
        self.assertEqual(answer["ok"], done.returncode == 0)
        return answer

    def started(self, *arguments, before=(), change=lambda text: text):
        """The same, with somebody at both ends of it."""
        text = PROGRAM.read_text().replace('PLACES = (', f"PLACES = ({self.places[0]!r}, ")
        env = {"BROWSE": change(text), "PATH": "/usr/bin:/bin"}
        command = [*before, sys.executable, "-I", "-c", STARTER, *map(str, arguments)]
        pipes = {name: subprocess.PIPE for name in ("stdin", "stdout")}
        program = subprocess.Popen(command, env=env, bufsize=0, **pipes)
        self.addCleanup(program.stdin.close)
        self.addCleanup(program.stdout.close)
        self.addCleanup(program.wait, 60)
        self.addCleanup(program.kill)
        return program

    def stuck_at(self, call, *arguments, **named):
        def change(text):
            self.assertIn("import stat\n", text)
            return text.replace("import stat\n", "import stat\n" + STUCK % (call, call))

        return self.started(*arguments, change=change, **named)

    def works(self, *arguments):
        answer = self.run_it(*arguments)
        self.assertTrue(answer["ok"], answer)
        return answer

    def refuses(self, word, *arguments):
        before = content(self.root)
        self.assertEqual(self.run_it(*arguments), {"ok": False, "error": word})
        self.assertEqual(content(self.root), before)

    def list(self, folder, start=0):
        return self.works("list", digits(folder), start)

    def rows(self, folder):
        return {name_of(row): row for row in self.list(folder)["rows"]}

    def rename(self, folder, name, new):
        return ("rename", digits(folder), digits(name), digits(new))

    def make(self, folder, name):
        return ("make-folder", digits(folder), digits(name))


class Listing(Test):
    def test_folders_come_first_and_each_says_what_it_is(self):
        (self.work / "a.txt").write_text("four")
        (self.work / "B.txt").write_text("")
        (self.work / "z").mkdir()
        (self.work / "Src").mkdir()
        os.utime(self.work / "a.txt", (1_700_000_000, 1_700_000_000))
        os.utime(self.work / "B.txt", (-5, -5))
        answer = self.list(self.work)
        self.assertEqual([row["name"] for row in answer["rows"]], ["Src", "z", "a.txt", "B.txt"])
        rows = {row["name"]: row for row in answer["rows"]}
        self.assertEqual(rows["a.txt"], {"name": "a.txt", "kind": "file", "size": 4, "at": 1_700_000_000})
        self.assertEqual((rows["B.txt"]["size"], rows["B.txt"]["at"]), (0, -5))
        self.assertEqual(rows["z"]["kind"], "folder")
        self.assertNotIn("size", rows["z"])
        self.assertEqual(bytes.fromhex(answer["path"]), os.fsencode(self.work))
        self.assertEqual((answer["next"], answer["are_all"]), (None, True))

    def test_any_name_comes_as_it_is(self):
        names = [
            b"a\nb", b"\x1b[2J", "a\u202egpj.exe".encode(), "Obst \U0001f34e".encode(), b"\xff\xfe", b"caf\xe9",
            b"-rf", b"$(id)", b'"\\', b" ", b"%2e%2e", b"<b>", "e\u0301".encode(), "\u00e9".encode(), b"x" * 255,
        ]  # fmt: skip
        for name in names:
            Path(os.fsdecode(os.fsencode(self.work) + b"/" + name)).write_text("x")
        self.assertEqual(sorted(self.rows(self.work)), sorted(names))
        # And can be named again.
        for number, name in enumerate(names):
            self.works(*self.rename(self.work, name, f"n{number}"))
        self.assertEqual(sorted(self.rows(self.work)), sorted(f"n{number}".encode() for number in range(len(names))))

    def test_a_folder_with_an_odd_name_can_be_entered(self):
        for name in (b"a\nb", b"\xff", b"x (deleted)", b"-"):
            folder = os.fsencode(self.work) + b"/" + name
            os.mkdir(folder)
            os.mkdir(folder + b"/in")
            answer = self.list(folder)
            self.assertEqual(bytes.fromhex(answer["path"]), folder)
            self.assertEqual([row["name"] for row in answer["rows"]], ["in"])

    def test_a_link_says_where_it_leads(self):
        (self.outside / "file").write_text("secret")
        for name, target in {
            "folder": self.outside, "file": self.outside / "file", "null": "/dev/null", "broken": "no\nwhere",
            "self": "self", "here": ".", "odd": b"\xff" * 2_000,
        }.items():  # fmt: skip
            os.symlink(os.fsencode(target), os.fsencode(self.work / name))
        rows = {row["name"]: row for row in self.list(self.work)["rows"]}
        self.assertTrue(all(row["kind"] == "link" and "size" not in row for row in rows.values()))
        leads = {name: row.get("leads") for name, row in rows.items()}
        self.assertEqual(leads, {
            "folder": "folder", "file": "file", "null": "other", "broken": None, "self": None, "here": "folder", "odd": None,
        })  # fmt: skip
        self.assertEqual(rows["folder"]["to"], str(self.outside))
        self.assertEqual(rows["broken"]["to"], "no\nwhere")
        self.assertEqual(rows["odd"]["to"], "\ufffd" * 1_024)

    def test_links_are_followed_and_the_real_place_is_said(self):
        (self.outside / "in").mkdir()
        os.symlink(self.outside, self.work / "out")
        os.symlink("..", self.work / "up")
        answer = self.list(self.work / "out")
        self.assertEqual(bytes.fromhex(answer["path"]), os.fsencode(self.outside))
        # As the kernel understands it: above the target, and not above the link.
        answer = self.list(f"{self.work}/out/in/../..")
        self.assertEqual(bytes.fromhex(answer["path"]), os.fsencode(self.root))
        # However often somebody goes round.
        answer = self.list(f"{self.work}/up/workspace/up/workspace")
        self.assertEqual(bytes.fromhex(answer["path"]), os.fsencode(self.work))

    def test_what_is_no_folder_is_not_opened(self):
        (self.work / "file").write_text("x")
        os.mkfifo(self.work / "pipe")
        os.symlink("pipe", self.work / "to-pipe")
        with socket.socket(socket.AF_UNIX) as there:
            there.bind(str(self.work / "s"))
        # Nobody ever writes into it: whoever opened it would wait for good.
        for name in ("file", "pipe", "to-pipe", "s", "pipe/x"):
            self.refuses("no-folder", "list", digits(self.work / name), 0)
        self.refuses("no-folder", "list", digits("/dev/zero"), 0)
        rows = {row["name"]: row["kind"] for row in self.list(self.work)["rows"]}
        self.assertEqual(rows, {"file": "file", "pipe": "other", "s": "other", "to-pipe": "link"})

    def test_what_cannot_be_opened_says_why(self):
        os.symlink("b", self.work / "a")
        os.symlink("a", self.work / "b")
        self.refuses("circle", "list", digits(self.work / "a"), 0)
        self.refuses("gone", "list", digits(self.work / "none"), 0)
        self.refuses("too-long", "list", digits("/" + "x" * 256), 0)
        self.refuses("too-long", "list", digits("/." * 2_100), 0)

    def test_a_folder_that_was_deleted_is_gone(self):
        (self.work / "x").mkdir()
        real = self.kit.os.open

        def then_delete(path, *more, **named):
            descriptor = real(path, *more, **named)
            os.rmdir(self.work / "x")
            return descriptor

        self.kit.os = types.SimpleNamespace(**{**vars(os), "open": then_delete})
        with self.assertRaisesRegex(self.kit.Stop, "gone"):
            self.kit.listed(os.fsencode(self.work / "x"), 0)

    def test_a_folder_that_the_kernel_cannot_place_is_not_used(self):
        self.kit.os = types.SimpleNamespace(**{**vars(os), "readlink": lambda _: b"(unreachable)" + self.places[0]})
        for does in (lambda: self.kit.listed(self.places[0], 0), lambda: self.kit.make_folder(self.places[0], b"new")):
            with self.assertRaisesRegex(self.kit.Stop, "gone"):
                does()

    def test_a_folder_that_only_other_programs_see_there_is_not_used(self):
        """As through `/proc/PID/root` of a program with mounts of its own."""
        (self.outside / "file").touch()
        outside = os.fsencode(self.outside)
        self.kit.os = types.SimpleNamespace(**{**vars(os), "readlink": lambda _: self.places[0]})
        for does in (
            lambda: self.kit.listed(outside, 0),
            lambda: self.kit.make_folder(outside, b"new"),
            lambda: self.kit.rename(outside, b"file", b"new"),
        ):
            with self.assertRaisesRegex(self.kit.Stop, "gone"):
                does()
        self.assertEqual(os.listdir(self.outside), ["file"])

    def test_what_may_not_be_read_is_not(self):
        for name, mode in {"closed": 0o000, "names": 0o400, "through": 0o100}.items():
            (self.work / name).mkdir()
            (self.work / name / "in").mkdir()
            os.chmod(self.work / name, mode)
        self.refuses_now("not-allowed", "closed", "through", "closed/in")
        # The names can be read, and nothing else.
        self.assertEqual(self.list(self.work / "names")["rows"], [{"name": "in", "kind": "unknown"}])
        self.assertEqual(self.list(self.work / "through/in")["rows"], [])

    def refuses_now(self, word, *names):
        for name in names:
            answer = self.run_it("list", digits(self.work / name), 0)
            self.assertEqual(answer, {"ok": False, "error": word}, name)

    def test_it_says_whether_something_can_be_changed_there(self):
        os.symlink(self.outside, self.work / "out")
        os.symlink(self.work, self.outside / "in")
        (self.work / "read-only").mkdir()
        os.chmod(self.work / "read-only", 0o500)
        (self.root / "workspace-2").mkdir()
        for folder, can in {
            self.work: True, self.home: True, self.outside / "in": True, self.outside: False, self.work / "out": False,
            self.work / "read-only": False, self.root: False, self.root / "workspace-2": False,
        }.items():  # fmt: skip
            self.assertEqual(self.list(folder)["can_change"], can, folder)

    def walk(self, folder):
        rows, start, answers = [], 0, 0
        while start is not None:
            answer = self.list(folder, start)
            rows += answer["rows"]
            answers += 1
            self.assertLessEqual(len(answer["rows"]), 500)
            self.assertTrue(answer["next"] is None or answer["next"] > start)
            start = answer["next"]
        return rows, answers, answer

    def test_a_large_folder_comes_in_parts_and_nothing_is_left_out(self):
        names = [f"{number:05}" for number in range(1_201)]
        for name in random.Random(39).sample(names, len(names)):
            (self.work / name).touch()
        rows, answers, last = self.walk(self.work)
        self.assertEqual([row["name"] for row in rows], names)
        self.assertEqual((answers, last["are_all"]), (3, True))
        self.assertEqual(self.list(self.work, 5_000)["rows"], [])

    def test_long_and_odd_names_come_in_smaller_parts(self):
        # Each of these characters takes six in JSON, and each byte that is no text two digits.
        names = [b"\x01" * 250 + b"%03d" % number for number in range(150)]
        names += [b"\xff" * 250 + b"%03d" % number for number in range(150)]
        for name in names:
            os.symlink(b"\x01" * 2_000, os.fsencode(self.work) + b"/" + name)
        rows, answers, _ = self.walk(self.work)
        self.assertEqual(sorted(map(name_of, rows)), sorted(names))
        self.assertGreater(answers, 10)

    def test_the_longest_path_fits_into_an_answer(self):
        folder = os.fsencode(self.work)
        descriptor = os.open(folder, os.O_RDONLY)
        while len(folder) + 251 < 4_096:
            os.mkdir(b"\x01" * 250, dir_fd=descriptor)
            inner = os.open(b"\x01" * 250, os.O_RDONLY, dir_fd=descriptor)
            os.close(descriptor)
            folder, descriptor = folder + b"/" + b"\x01" * 250, inner
        for number in range(200):
            os.symlink(b"\x01" * 1_024, b"%d" % number, dir_fd=descriptor)
        os.close(descriptor)
        self.assertEqual(bytes.fromhex(self.list(folder)["path"]), folder)

    def test_of_more_than_20_000_entries_the_first_are_shown(self):
        descriptor = os.open(self.work, os.O_RDONLY)
        for number in range(20_000):
            os.close(os.open(f"{number}", os.O_CREAT | os.O_WRONLY, dir_fd=descriptor))
        answer = self.list(self.work, 19_990)
        self.assertEqual((len(answer["rows"]), answer["next"], answer["are_all"]), (10, None, True))
        os.close(os.open("one more", os.O_CREAT | os.O_WRONLY, dir_fd=descriptor))
        os.close(descriptor)
        answer = self.list(self.work, 19_990)
        self.assertEqual((len(answer["rows"]), answer["next"], answer["are_all"]), (10, None, False))

    def test_what_goes_meanwhile_is_left_out(self):
        for name in "abc":
            (self.work / name).touch()
        real = os.stat

        def without_b(path, **named):
            if path == b"b":
                raise FileNotFoundError
            return real(path, **named)

        self.kit.os = types.SimpleNamespace(**{**vars(os), "stat": without_b})
        answer = self.kit.listed(os.fsencode(self.work), 0)
        self.assertEqual([row["name"] for row in answer["rows"]], ["a", "c"])
        self.assertIsNone(answer["next"])

    def stuck(self, *stuck):
        """Looking at these takes until the test is over, whether as links or as what they are."""
        real, over = os.stat, threading.Event()
        self.addCleanup(over.set)

        def stat(path, **named):
            if (path, named.get("follow_symlinks", True)) in stuck:
                over.wait(60)
            return real(path, **named)

        self.kit.os = types.SimpleNamespace(**{**vars(os), "stat": stat})

    def test_an_entry_that_does_not_answer_is_shown_by_its_name(self):
        for name in "abd":
            (self.work / name).touch()
        (self.work / "c").symlink_to("a")
        self.stuck((b"b", False), (b"c", True))
        rows = self.kit.listed(os.fsencode(self.work), 0)["rows"]
        self.assertEqual([row["name"] for row in rows], ["a", "b", "c", "d"])
        self.assertEqual(rows[1], {"name": "b", "kind": "unknown"})
        self.assertEqual((rows[2]["kind"], rows[2]["to"], "leads" in rows[2]), ("link", "a", False))
        self.assertEqual([rows[0]["kind"], rows[3]["kind"]], ["file", "file"])

    def test_what_an_entry_says_too_late_changes_nothing(self):
        (self.work / "a").touch()
        over = threading.Event()

        def stat(path, **named):
            over.wait(60)
            return os.stat(path, **named)

        self.kit.os = types.SimpleNamespace(**{**vars(os), "stat": stat})
        folder = os.open(self.work, os.O_RDONLY)
        self.addCleanup(os.close, folder)
        before = threading.active_count()
        (row,) = self.kit.rows_of(folder, ["a"])
        over.set()
        late = time.monotonic() + 1
        while time.monotonic() < late:
            self.assertEqual(row, {"name": "a", "kind": "unknown"})
        self.assertEqual(threading.active_count(), before + 1)

    def test_many_entries_that_do_not_answer_take_no_longer_than_a_few_seconds(self):
        names = [f"{number:02}" for number in range(40)]
        for name in names:
            (self.work / name).touch()
        self.stuck(*((name.encode(), False) for name in names))
        begun = time.monotonic()
        rows = self.kit.listed(os.fsencode(self.work), 0)["rows"]
        self.assertLess(time.monotonic() - begun, 8)
        self.assertEqual(rows, [{"name": name, "kind": "unknown"} for name in names])

    def test_the_list_arrives_although_what_looks_can_never_be_ended(self):
        (self.work / "a").touch()
        begun = time.monotonic()
        with self.stuck_at("stat", "list", digits(self.work), "0") as program:
            said = program.stdout.read()
            self.assertEqual(program.wait(15), 0)
        self.assertLess(time.monotonic() - begun, 15)
        self.assertEqual(json.loads(said)["rows"], [{"name": "a", "kind": "unknown"}])

    def test_nothing_is_held_if_the_folder_itself_never_answers(self):
        begun = time.monotonic()
        with self.stuck_at("scandir", "list", digits(self.work), "0", before=("timeout", "-k", "1", "2")) as program:
            self.assertEqual(program.stdout.read(), b"")
            self.assertEqual(program.wait(15), 124)
        self.assertLess(time.monotonic() - begun, 15)

    def test_the_version_is_another_once_something_came_or_went(self):
        (self.work / "a").touch()
        os.utime(self.work, (1, 1))
        first = self.list(self.work)["version"]
        self.assertEqual(self.list(self.work)["version"], first)
        (self.work / "b").touch()
        self.assertNotEqual(self.list(self.work)["version"], first)


class Changing(Test):
    def test_something_gets_another_name(self):
        (self.work / "file").write_text("x")
        (self.work / "folder").mkdir()
        (self.work / "folder/in").write_text("y")
        os.symlink(self.outside, self.work / "link")
        os.mkfifo(self.work / "pipe")
        for name in ("file", "folder", "link", "pipe"):
            self.assertEqual(self.works(*self.rename(self.work, name, name + " 2")), {"ok": True})
        self.assertEqual(sorted(os.listdir(self.work)), ["file 2", "folder 2", "link 2", "pipe 2"])
        self.assertEqual((self.work / "folder 2/in").read_text(), "y")
        # The link itself, and not what it leads to.
        self.assertEqual(os.readlink(self.work / "link 2"), str(self.outside))

    def test_a_folder_is_made(self):
        self.assertEqual(self.works(*self.make(self.work, "new")), {"ok": True})
        self.assertEqual(os.stat(self.work / "new").st_mode & 0o7777, 0o755)
        self.works(*self.make(self.work / "new", b"\xff"))
        self.assertEqual(os.listdir(os.fsencode(self.work / "new")), [b"\xff"])

    def test_nothing_is_replaced(self):
        (self.work / "mine").write_text("mine")
        (self.work / "file").write_text("theirs")
        (self.work / "empty").mkdir()
        os.symlink("nowhere", self.work / "broken")
        os.symlink("file", self.work / "link")
        (self.work / "my folder").mkdir()
        for name in ("file", "empty", "broken", "link", "mine"):
            self.refuses("exists", *self.rename(self.work, "mine", name))
            self.refuses("exists", *self.make(self.work, name))
        # The kernel would do this one by itself.
        self.refuses("exists", *self.rename(self.work, "my folder", "empty"))

    def test_a_disk_that_could_replace_something_is_not_used(self):
        for error, word in {"EINVAL": "cannot-here", "ENOSYS": "cannot-here"}.items():
            import ctypes
            import errno

            def fails(*_, error=error):
                ctypes.set_errno(getattr(errno, error))
                return -1

            library = ctypes.CDLL
            ctypes.CDLL = lambda *_, **__: types.SimpleNamespace(renameat2=fails)
            try:
                with self.assertRaisesRegex(self.kit.Stop, word):
                    self.kit.rename(os.fsencode(self.work), b"a", b"b")
            finally:
                ctypes.CDLL = library

    def test_nothing_changes_outside_of_the_places(self):
        (self.outside / "file").write_text("x")
        (self.root / "workspace-2").mkdir()
        (self.root / "workspace-2/file").write_text("x")
        os.symlink(self.outside, self.work / "out")
        os.symlink("..", self.work / "up")
        os.symlink("/proc/self/cwd", self.work / "cwd")
        for folder in (
            self.outside, self.work / "out", self.work / "up/outside", f"{self.work}/../outside", self.root / "workspace-2",
            f"/proc/self/root{self.outside}",
        ):  # fmt: skip
            self.refuses("outside", *self.rename(folder, "file", "other"))
            self.refuses("outside", *self.make(folder, "new"))
        # Nor the places themselves.
        self.refuses("outside", *self.rename(self.root, "workspace", "other"))
        self.refuses("outside", *self.make("/", "new"))

    def test_a_link_that_leads_in_can_be_used(self):
        (self.work / "a").mkdir()
        os.symlink(self.work / "a", self.outside / "in")
        self.works(*self.make(self.outside / "in", "new"))
        self.works(*self.rename(f"{self.work}/../workspace/a/.", "new", "newer"))
        self.assertEqual(os.listdir(self.work / "a"), ["newer"])

    def test_no_name_leads_out_of_the_folder(self):
        (self.outside / "file").write_text("x")
        (self.work / "a").mkdir()
        (self.work / "file").write_text("x")
        for name in ("", ".", "..", "../outside/file", "/", "a/b", str(self.outside / "file"), b"a\0b", b"\0"):
            self.refuses("usage", *self.rename(self.work, name, "new"))
            self.refuses("usage", *self.rename(self.work, "file", name))
            self.refuses("usage", *self.make(self.work, name))

    def test_what_may_not_be_written_is_not(self):
        folder = self.work / "read-only"
        folder.mkdir()
        (folder / "file").write_text("x")
        os.chmod(folder, 0o500)
        closed = self.work / "closed"
        (closed / "in").mkdir(parents=True)
        os.chmod(closed, 0o000)
        for arguments in (self.rename(folder, "file", "new"), self.make(folder, "new"), self.make(closed / "in", "new")):
            self.refuses("not-allowed", *arguments)
        os.chmod(folder, 0o300)
        # To write there it need not be readable.
        self.works(*self.rename(folder, "file", "new"))
        self.works(*self.make(folder, "newer"))

    def test_what_is_not_there_says_so(self):
        (self.work / "file").write_text("x")
        self.refuses("gone", *self.rename(self.work, "none", "new"))
        self.refuses("gone", *self.make(self.work / "none", "new"))
        self.refuses("no-folder", *self.make(self.work / "file", "new"))
        self.refuses("too-long", *self.make(self.work, "x" * 256))

    def test_a_link_exchanged_at_any_step_leads_nowhere_else(self):
        """Before each call of the system in turn, the folder becomes a link that leads out."""
        for verb in ("rename", "make_folder", "list"):
            at, is_past = 0, False
            outcomes = set()
            while not is_past:
                outcome, is_past = self.exchanged(verb, at)
                outcomes.add(outcome)
                at += 1
            self.assertGreater(at, 3, verb)
            # All happened: too late to matter, early enough to be refused or seen, and just between.
            self.assertEqual(outcomes, {"done", "gone", "seen" if verb == "list" else "outside"})

    def exchanged(self, verb, at):
        import ctypes

        root = Path(tempfile.mkdtemp(dir=self.root))
        work, outside = root / "workspace", root / "outside"
        for folder in (work, work / "a", outside):
            folder.mkdir()
        (work / "a/file").write_text("mine")
        (outside / "file").write_text("theirs")
        kit = load()
        kit.PLACES = (os.fsencode(work),)
        steps = [0]

        def step():
            if steps[0] == at:
                os.rename(work / "a", work / "aside")
                os.symlink(outside, work / "a")
            steps[0] += 1

        def watched(real):
            def call(*arguments, **named):
                step()
                return real(*arguments, **named)

            return call

        calls = ("open", "readlink", "fstat", "mkdir", "stat", "scandir", "access")
        kit.os = types.SimpleNamespace(**{**vars(os), **{name: watched(getattr(os, name)) for name in calls}})
        library = ctypes.CDLL
        ctypes.CDLL = lambda *a, **b: types.SimpleNamespace(renameat2=watched(library(None, use_errno=True).renameat2))
        folder = os.fsencode(work / "a")
        try:
            if verb == "rename":
                kit.rename(folder, b"file", b"new")
            elif verb == "make_folder":
                kit.make_folder(folder, b"new")
            else:
                answer = kit.listed(folder, 0)
        except kit.Stop as stop:
            outcome = stop.word
        else:
            outcome = "done"
            if verb == "list":
                # Whichever of the two it was, all of it is of that one.
                place = bytes.fromhex(answer["path"])
                is_out = place == os.fsencode(outside)
                self.assertEqual(answer["rows"][0]["size"], len("theirs" if is_out else "mine"))
                self.assertEqual(answer["can_change"], not is_out)
                outcome = "seen" if is_out else "done"
        finally:
            ctypes.CDLL = library
        self.assertEqual({name: (outside / name).read_text() for name in os.listdir(outside)}, {"file": "theirs"})
        mine = work / ("a" if steps[0] <= at else "aside")
        if outcome == "done" and verb != "list":
            self.assertIn("new", os.listdir(mine))
        else:
            self.assertEqual(os.listdir(mine), ["file"])
        return outcome, steps[0] <= at


class Sending(Test):
    def setUp(self):
        super().setUp()
        self.file = self.work / "file"
        self.content = random.Random(1).randbytes(300_000)
        self.file.write_bytes(self.content)

    def refuses_to_send(self, word, *arguments):
        """Not `refuses`, which gives it no input: then nobody listens."""
        program = self.started("send", *arguments)
        self.assertEqual(json.loads(program.stdout.read()), {"ok": False, "error": word})
        self.assertEqual(program.wait(10), 1)

    def look(self):
        found = self.works("look", digits(self.file))
        return found["version"], found["size"]

    def send(self, start=0, end=None, **named):
        version, size = self.look()
        end = size if end is None else end
        return self.started("send", digits(self.file), version, size, start, end, **named)

    def begun(self, **named):
        program = self.send(**named)
        self.assertEqual(program.stdout.readline(), b'{"ok":true}\n')
        return program

    def read(self, program, count):
        found = b""
        while len(found) < count and (more := program.stdout.read(count - len(found))):
            found += more
        return found

    def ends(self, program, within=2):
        """Soon, and then nothing of it is left that holds its output."""
        begun = time.monotonic()
        program.wait(within + 10)
        while program.stdout.read(1 << 16):
            pass
        self.assertLess(time.monotonic() - begun, within)

    def test_a_file_comes_as_it_is(self):
        program = self.begun()
        program.stdin.write(b"100000\n200")
        found = self.read(program, 100_000)
        program.stdin.write(b"000\n")
        self.assertEqual(found + self.read(program, 1 << 20), self.content)
        self.assertEqual(program.wait(10), 0)

    def test_a_part_comes_alone(self):
        program = self.begun(start=70_001, end=270_002)
        program.stdin.write(b"1000000\n")
        self.assertEqual(self.read(program, 1 << 20), self.content[70_001:270_002])
        self.assertEqual(program.wait(10), 0)

    def test_no_more_comes_than_was_granted(self):
        program = self.begun()
        program.stdin.write(b"1000\n")
        self.assertEqual(self.read(program, 1000), self.content[:1000])
        self.assertEqual(select.select([program.stdout], [], [], 0.5)[0], [])
        program.stdin.write(b"5\n")
        self.assertEqual(self.read(program, 5), self.content[1000:1005])

    def test_it_ends_soon_once_nobody_listens(self):
        for granted, taken in ((0, 0), (100, 100), (300_000, 0)):
            with self.subTest(granted=granted, taken=taken):
                program = self.begun()
                program.stdin.write(b"%d\n" % granted)
                self.read(program, taken)
                program.stdin.close()
                begun = time.monotonic()
                program.wait(20)
                self.assertLess(time.monotonic() - begun, 2)
                self.ends(program)

    def test_it_ends_if_nobody_wants_anything_for_long(self):
        program = self.begun(change=lambda text: text.replace("GRANT_PATIENCE = 150", "GRANT_PATIENCE = 1"))
        self.ends(program, 10)

    def test_it_ends_although_what_reads_can_never_be_ended(self):
        with self.stuck_at("pread", "send", digits(self.file), *self.look(), 0, 300_000) as program:
            self.assertEqual(program.stdout.readline(), b'{"ok":true}\n')
            program.stdin.write(b"1000\n")
            self.assertEqual(select.select([program.stdout], [], [], 1)[0], [])
            program.stdin.close()
            self.ends(program)

    def test_what_makes_no_sense_ends_it(self):
        for said in (b"x\n", b"-\n", b"1" * 40):
            program = self.begun()
            program.stdin.write(said)
            self.ends(program, 10)

    def test_a_file_that_changes_meanwhile_breaks_off(self):
        def grows():
            with self.file.open("ab") as file:
                file.write(b"more")

        def is_exchanged():
            (self.work / "new").write_bytes(b"x" * 300_000)
            os.replace(self.work / "new", self.file)

        def is_written_and_looks_old():
            self.file.write_bytes(b"x" * 300_000)
            os.utime(self.file, (1, 1))

        for change in (
            None,
            grows,
            lambda: os.truncate(self.file, 100_000),
            lambda: self.file.write_bytes(b"x" * 300_000),
            is_written_and_looks_old,
            is_exchanged,
        ):
            self.file.write_bytes(self.content)
            os.utime(self.file, (1, 1))
            program = self.begun()
            program.stdin.write(b"1000\n")
            found = self.read(program, 1000)
            if change:
                change()
            program.stdin.write(b"299000\n")
            found += self.read(program, 1 << 20)
            self.assertEqual(found, self.content[: len(found)])
            self.assertEqual(len(found) == 300_000, not change)
            program.wait(10)

    def test_another_file_is_not_sent(self):
        version, size = self.look()
        for wrong in ((version, size + 1), ("1-1", size)):
            self.refuses_to_send("changed", digits(self.file), *wrong, 0, 1)
        self.refuses_to_send("usage", digits(self.file), version, size, 0, size + 1)
        self.refuses_to_send("usage", digits(self.file), version, size, 2, 1)
        # Whoever writes to it can set its time, as builds do that always give the same.
        about = self.file.stat()
        self.file.write_bytes(b"x" * size)
        os.utime(self.file, ns=(about.st_atime_ns, about.st_mtime_ns))
        self.refuses_to_send("changed", digits(self.file), version, size, 0, 1)

    def test_only_ordinary_files_are_opened(self):
        os.mkfifo(self.work / "pipe")
        with socket.socket(socket.AF_UNIX) as one:
            os.chdir(self.work)
            one.bind("socket")
        (self.work / "folder").mkdir()
        (self.work / "to-pipe").symlink_to("pipe")
        (self.work / "nowhere").symlink_to("missing")
        for name, word in {
            "pipe": "no-file",
            "socket": "no-file",
            "folder": "no-file",
            "to-pipe": "no-file",
            "/dev/zero": "no-file",
            "/dev/tty": "no-file",
            "/proc/self/status": "no-file",
            "missing": "gone",
            "nowhere": "gone",
            "file/x": "no-folder",
        }.items():
            path = digits(self.work / name)
            self.refuses(word, "look", path)
            self.refuses_to_send("changed" if name.startswith("/proc") else word, path, "1-1", 0, 0, 0)

    def test_a_file_that_may_not_be_read_is_not(self):
        self.file.chmod(0o200)
        self.assertEqual(self.run_it("look", digits(self.file)), {"ok": False, "error": "not-allowed"})

    def test_an_empty_file_and_a_link_to_one_are_files(self):
        self.file.write_bytes(b"")
        (self.work / "link").symlink_to("file")
        self.assertEqual(self.works("look", digits(self.work / "link")), {"ok": True, "version": self.look()[0], "size": 0})

    def test_a_file_exchanged_before_it_is_opened_changes_nothing(self):
        """What was looked at is what is opened, and never a pipe that has its name by then."""
        real = os.open

        def exchanged(path, how, **named):
            descriptor = real(path, how, **named)
            if how & os.O_PATH:
                os.rename(self.file, self.work / "aside")
                os.mkfifo(self.file)
            return descriptor

        self.kit.os = types.SimpleNamespace(**{**vars(os), "open": exchanged})
        self.assertEqual(self.kit.look(os.fsencode(self.file))["size"], 300_000)


def summed(content, start=NOTHING):
    """As a page does it."""
    for at in range(0, len(content), BLOCK):
        start = hashlib.sha256(start + content[at : at + BLOCK]).digest()
    return start


class Uploading(Test):
    def setUp(self):
        super().setUp()
        self.file = self.work / "file"
        self.content = random.Random(2).randbytes(5 * BLOCK + 77)
        self.waits = self.work / ".triple-c-uploads"
        self.free()

    def free(self, enough=True):
        """As if the disk had as much room as is needed, whatever it really has."""
        self.rooms = "(1 << 50)" if enough else "(LEAST_FREE + 99_999)"

    def changed(self, text):
        self.assertIn("about.f_bavail * about.f_frsize", text)
        text = text.replace("about.f_bavail * about.f_frsize", self.rooms)
        # And only there, not in the real /tmp.
        text, count = re.subn("^PLACES = .*$", lambda _: f"PLACES = {self.places!r}", text, flags=re.M)
        self.assertEqual(count, 1)
        return text

    def ask(self, verb, *arguments, given=b"", change=lambda text: text):
        program = self.started(verb, *arguments, change=lambda text: change(self.changed(text)))
        try:
            program.stdin.write(given)
        except BrokenPipeError:
            pass
        said = program.stdout.read()
        self.code = program.wait(20)
        # Not only at the end of the test: some ask hundreds of times.
        program.stdin.close()
        program.stdout.close()
        return json.loads(said) if said else None

    def begun(self, content=None, name="file", folder=None, key=1):
        content = self.content if content is None else content
        folder = digits(folder or self.work)
        return self.ask("begun", folder, digits(name), f"{key:064x}", len(content))

    def add(self, start, end, content=None, name="file", folder=None, key=1, version="none", **named):
        content = self.content if content is None else content
        end = min(end, len(content))
        sums = [summed(content[:at]).hex() for at in (start, end)]
        arguments = [digits(folder or self.work), digits(name), f"{key:064x}", len(content)]
        arguments += [start, end - start, *sums, version]
        return self.ask("add", *arguments, given=named.pop("given", content[start:end]), **named)

    def upload(self, content=None, start=0, step=2 * BLOCK, **named):
        """All that is missing, in pieces."""
        content = self.content if content is None else content
        for at in range(start, len(content), step) or [start]:
            answer = self.add(at, at + step, content, **named)
        return answer

    def version(self, name="file"):
        return self.begun(name=name, key=99)["there"]["version"]

    def test_a_file_comes_in_pieces_and_has_its_name_only_once_it_is_whole(self):
        for at in range(0, 5 * BLOCK, 2 * BLOCK):
            self.assertFalse(self.file.exists())
            answer = self.add(at, at + 2 * BLOCK)
            end = min(at + 2 * BLOCK, len(self.content))
            self.assertEqual((answer["received"], answer["done"]), (end, end == len(self.content)))
            self.assertEqual(answer["chain"], summed(self.content[:end]).hex())
        self.assertEqual(answer["replaced"], False)
        self.assertEqual(self.file.read_bytes(), self.content)
        self.assertEqual(self.file.stat().st_mode & 0o7777, 0o644)
        # Nothing else is left.
        self.assertEqual(os.listdir(self.work), ["file"])

    def test_a_small_or_empty_file_is_one_piece(self):
        for name, given in (("small", b"x"), ("empty", b"")):
            self.assertTrue(self.add(0, 1, given, name=name)["done"])
            self.assertEqual((self.work / name).read_bytes(), given)
        self.assertEqual(sorted(os.listdir(self.work)), ["empty", "small"])

    def test_what_waits_is_for_nobody_else_to_read(self):
        self.add(0, BLOCK)
        [waits] = self.waits.iterdir()
        self.assertEqual(self.waits.stat().st_mode & 0o777, 0o700)
        self.assertEqual(waits.stat().st_mode & 0o777, 0o600)

    def test_it_goes_on_where_it_ended(self):
        self.assertEqual(self.begun(), {"ok": True, "received": 0, "chain": NOTHING.hex(), "there": None})
        self.add(0, 2 * BLOCK)
        found = self.begun()
        self.assertEqual((found["received"], found["chain"]), (2 * BLOCK, summed(self.content[: 2 * BLOCK]).hex()))
        # A piece that came before, or too early, changes nothing.
        for start in (0, 4 * BLOCK):
            answer = self.add(start, start + BLOCK)
            self.assertEqual((answer["received"], answer["done"]), (2 * BLOCK, False))
        self.assertTrue(self.upload(start=2 * BLOCK, step=BLOCK)["done"])
        self.assertEqual(self.file.read_bytes(), self.content)

    def test_another_file_with_the_same_name_size_and_time_is_not_mixed_in(self):
        self.add(0, 2 * BLOCK)
        other = bytes(len(self.content))
        answer = self.add(2 * BLOCK, 4 * BLOCK, other)
        self.assertEqual((answer["received"], answer["done"]), (2 * BLOCK, False))
        self.assertEqual(answer["chain"], summed(self.content[: 2 * BLOCK]).hex())
        self.assertTrue(self.upload(start=2 * BLOCK)["done"])
        self.assertEqual(self.file.read_bytes(), self.content)

    def test_a_last_piece_that_comes_again_is_done(self):
        self.upload()
        self.assertEqual(self.add(4 * BLOCK, 6 * BLOCK)["again"], True)
        # Not so if something else is there, or something more.
        for other in (bytes(len(self.content)), self.content + b"more"):
            self.file.write_bytes(other)
            answer = self.add(4 * BLOCK, 6 * BLOCK)
            self.assertEqual((answer["received"], answer["done"]), (0, False))
            self.assertEqual(self.file.read_bytes(), other)
        self.assertEqual(os.listdir(self.work), ["file"])

    def test_a_longer_file_with_the_same_beginning_is_not_the_same(self):
        whole = bytes(16 * BLOCK)
        self.file.write_bytes(whole + b"more")
        self.assertFalse(self.add(8 * BLOCK, 16 * BLOCK, whole)["done"])

    def test_a_wrong_sum_a_cut_and_nonsense_change_nothing(self):
        self.add(0, BLOCK)
        before = content(self.root)
        wrong = b"x" * BLOCK
        self.assertEqual(self.add(BLOCK, 2 * BLOCK, given=wrong), {"ok": False, "error": "damaged"})
        program = self.started(
            "add", digits(self.work), digits("file"), f"{1:064x}", len(self.content), BLOCK, BLOCK,
            summed(self.content[:BLOCK]).hex(), summed(self.content[: 2 * BLOCK]).hex(), "none",
        )
        program.stdin.write(self.content[BLOCK : 2 * BLOCK - 1])
        program.stdin.close()
        self.assertEqual(program.wait(10), 1)
        a_sum, large = NOTHING.hex(), (4 << 30) + 1
        for size, start, length, first in (
            (large, 0, BLOCK, a_sum),
            (BLOCK * 99, 0, BLOCK * 32, a_sum),
            (BLOCK, 0, BLOCK * 2, a_sum),
            (BLOCK * 9, 1, BLOCK, a_sum),
            (BLOCK * 9, 0, BLOCK - 1, a_sum),
            (BLOCK * 9, 0, 0, a_sum),
            (BLOCK * 9, 0, BLOCK, "ab"),
        ):
            arguments = (digits(self.work), digits("file"), f"{1:064x}", size, start, length, first, a_sum, "none")
            self.assertEqual(self.ask("add", *arguments), {"ok": False, "error": "usage"}, arguments[3:])
        self.assertEqual(self.ask("begun", digits(self.work), digits("a"), f"{1:064x}", large)["error"], "usage")
        self.assertEqual(content(self.root), before)
        # The first piece begins with nothing before it.
        some = b"s" * 32
        answer = self.ask("add", digits(self.work), digits("file"), f"{2:064x}", 1, 0, 1, some.hex(), summed(b"x", some).hex(), "none", given=b"x")
        self.assertEqual(answer["error"], "damaged")

    def test_nothing_is_replaced_that_appears_at_the_last_moment(self):
        kinds = {
            "file": lambda: self.file.write_bytes(b"old"),
            "link": lambda: self.file.symlink_to(self.outside / "there"),
            "folder": self.file.mkdir,
            "pipe": lambda: os.mkfifo(self.file),
        }
        (self.outside / "there").write_bytes(b"old")
        for number, (kind, make) in enumerate(kinds.items()):
            with self.subTest(kind=kind):
                self.add(0, 4 * BLOCK, key=number)
                make()
                before = content(self.outside)
                answer = self.add(4 * BLOCK, 6 * BLOCK, key=number)
                self.assertEqual(answer, {"ok": False, "error": "exists"})
                self.assertEqual(content(self.outside), before)
                self.assertEqual(self.begun(key=number)["there"]["kind"], "other" if kind == "pipe" else kind)
                # All of it is still there, so another name is all that it needs.
                answer = self.add(len(self.content), len(self.content), key=number, name=f"other {kind}")
                self.assertTrue(answer["done"])
                self.assertEqual((self.work / f"other {kind}").read_bytes(), self.content)
                os.rename(self.file, self.outside / f"was {kind}")

    def test_only_the_file_that_somebody_has_seen_is_replaced(self):
        self.file.write_bytes(b"old")
        self.file.chmod(0o751)
        seen = self.version()
        found = self.begun()["there"]
        self.assertEqual((found["kind"], found["size"]), ("file", 3))
        self.file.write_bytes(b"new")
        self.assertEqual(self.upload(version=seen), {"ok": False, "error": "changed"})
        self.assertEqual(self.file.read_bytes(), b"new")
        answer = self.add(len(self.content), len(self.content), version=self.version())
        self.assertEqual((answer["done"], answer["replaced"]), (True, True))
        self.assertEqual(self.file.read_bytes(), self.content)
        self.assertEqual(self.file.stat().st_mode & 0o7777, 0o751)
        self.assertEqual(os.listdir(self.work), ["file"])
        # And if it is gone, there is nothing to replace.
        os.rename(self.file, self.outside / "file")
        self.assertEqual(self.upload(version=seen)["replaced"], False)

    def test_a_file_that_is_exchanged_at_the_last_moment_is_put_back(self):
        self.file.write_bytes(b"old")
        self.add(0, 5 * BLOCK)
        late = "        renamed(waiting.folder, between, waiting.target, name, RENAME_EXCHANGE)\n    except"
        for what in ("changes", "goes", "is a link"):
            does = {
                "changes": f"open({str(self.file)!r}, 'w').write('late')",
                "goes": f"os.rename({str(self.file)!r}, {str(self.outside / 'gone')!r})",
                "is a link": f"os.symlink('nowhere', {str(self.file)!r})",
            }[what]
            if what == "is a link":
                does = f"os.unlink({str(self.file)!r}); {does}"

            def change(text):
                self.assertIn(late, text)
                return text.replace(late, f"        {does}\n{late}")

            with self.subTest(what=what):
                start = self.begun()["received"]
                answer = self.add(start, len(self.content), version=self.version(), change=change)
                self.assertEqual(answer, {"ok": False, "error": "changed"})
                # All of it still waits.
                self.assertEqual(self.begun()["received"], len(self.content))
                if what == "changes":
                    self.assertEqual(self.file.read_bytes(), b"late")
                elif what == "goes":
                    self.assertFalse(self.file.exists())
                    self.file.write_bytes(b"old")
                else:
                    self.assertEqual(os.readlink(self.file), "nowhere")

    def test_only_a_file_is_replaced_whatever_version_is_named(self):
        for kind in ("folder", "link"):
            path = self.work / kind
            path.mkdir() if kind == "folder" else path.symlink_to("nowhere")
            self.assertNotIn("version", self.begun(name=kind)["there"])
            about = path.lstat()
            version = f"{about.st_ino:x}-{about.st_mtime_ns:x}-{about.st_ctime_ns:x}"
            answer = self.upload(start=self.begun()["received"], name=kind, version=version)
            self.assertEqual(answer, {"ok": False, "error": "changed"}, kind)
            self.assertEqual(path.lstat().st_ino, about.st_ino)

    def test_whatever_ends_it_no_half_file_has_the_name_and_the_next_goes_on(self):
        """At each change that it makes, before and after it."""
        calls = ("mkdir", "open", "ftruncate", "pwrite", "fdatasync", "rename", "unlink", "fchmod", "chmod", "fsync")
        harm = """
_left = [%d]
def _ends(real):
    def call(*rest, **named):
        _left[0] -= 1
        if _left[0] == 0: os._exit(9)
        done = real(*rest, **named)
        _left[0] -= 1
        if _left[0] == 0: os._exit(9)
        return done
    return call
"""
        for old, hurt in itertools.product((None, b"old"), (0, 2 * BLOCK)):
            for step in range(1, 200):
                if old:
                    self.file.write_bytes(old)
                version = self.version() if old else "none"

                def change(text):
                    wraps = "".join(f"os.{call} = _ends(os.{call})\n" for call in calls)
                    text = text.replace("def call(arguments):", harm % step + "def call(arguments):")
                    text = text.replace("    return does(*rest)", wraps_in(wraps) + "    return does(*rest)")
                    self.assertIn("if renameat2(folder", text)
                    return text.replace("if renameat2(folder", "if _ends(renameat2)(folder")

                for start in (0, 2 * BLOCK):
                    harmed = {"change": change} if start == hurt else {}
                    answer = self.add(start, start + 2 * BLOCK, b"new" * BLOCK, version=version, **harmed)
                    if start == hurt:
                        code = self.code
                now = self.file.read_bytes() if self.file.exists() else None
                self.assertIn(now, (old, b"new" * BLOCK), step)
                whole = code == 0 and answer and answer["done"]
                # What waits is always the new one, whichever name it gets.
                start = self.begun(b"new" * BLOCK)["received"]
                if now == b"new" * BLOCK:
                    self.assertTrue(self.upload(b"new" * BLOCK, start=start, name="second")["done"], step)
                    self.assertEqual((self.work / "second").read_bytes(), b"new" * BLOCK, step)
                    os.unlink(self.work / "second")
                if now != b"new" * BLOCK:
                    if old:
                        version = self.version()
                    self.assertTrue(self.upload(b"new" * BLOCK, start=start, version=version)["done"], step)
                self.assertEqual(self.file.read_bytes(), b"new" * BLOCK)
                os.unlink(self.file)
                if whole:
                    break
            self.assertGreater(step, 10)
            self.assertLess(step, 199)

    def test_a_disk_without_room_is_seen_before_and_in_the_middle(self):
        self.free(False)
        before = content(self.root)
        needed = {"ok": False, "error": "no-room", "needed": len(self.content), "free": 99_999}
        self.assertEqual(self.begun(), needed)
        self.assertEqual(self.add(0, BLOCK), needed)
        self.assertEqual(content(self.root), before)
        self.free()
        self.add(0, BLOCK)
        # Only what is missing needs room.
        self.rooms = f"(LEAST_FREE + {len(self.content) - BLOCK})"
        self.assertEqual(self.begun()["received"], BLOCK)
        self.rooms = "(LEAST_FREE + 9)"
        self.assertEqual(self.add(BLOCK, 2 * BLOCK)["free"], 9)

        # And if it says that there is room, and there is not.
        def change(text):
            full = """
_real = os.pwrite
def _full(descriptor, data, at):
    if at % BLOCK: raise OSError(errno.ENOSPC, "")
    return _real(descriptor, data[:1000], at)
os.pwrite = _full
"""
            return text.replace("# How it is called\n", full + "# How it is called\n")

        self.free()
        self.assertEqual(self.add(BLOCK, 2 * BLOCK, change=change), {"ok": False, "error": "no-room"})
        # Some disks say it only then.
        late = "def _full(descriptor): raise OSError(errno.ENOSPC, '')\nos.fdatasync = _full\n\n\n"
        change = lambda text: text.replace("def may_write(", late + "def may_write(")
        self.assertEqual(self.add(BLOCK, 2 * BLOCK, change=change), {"ok": False, "error": "no-room"})
        [waits] = self.waits.iterdir()
        self.assertEqual(waits.stat().st_size, BLOCK)
        self.assertTrue(self.upload(start=BLOCK)["done"])
        self.assertEqual(self.file.read_bytes(), self.content)

    @unittest.skipUnless("SMALL_DISK" in os.environ, "run.sh has small disks in its containers")
    def test_on_another_disk_it_waits_beside_its_folder_also_when_that_is_full(self):
        small = Path(os.environ["SMALL_DISK"])
        self.assertLess(shutil.disk_usage(small).total, 2 << 20)
        self.places = (os.fsencode(small.parent),)
        self.rooms = "(LEAST_FREE + (1 << 50))"
        large = random.Random(3).randbytes(40 * BLOCK)
        at, answer = 0, {"ok": True}
        while answer["ok"]:
            answer, at = self.add(at, at + 3 * BLOCK, large, folder=small), at + 3 * BLOCK
        self.assertEqual(answer, {"ok": False, "error": "no-room"})
        [waits] = small.iterdir()
        self.assertTrue(waits.name.startswith(".triple-c-upload-"))
        there = self.begun(large, folder=small)["received"]
        self.assertEqual((there, waits.stat().st_size), (at - 3 * BLOCK, there))
        self.assertGreater(there, 20 * BLOCK)
        self.assertEqual(self.ask("give-up", digits(small), f"{1:064x}", len(large)), {"ok": True})
        self.assertTrue(self.upload(folder=small)["done"])
        self.assertEqual((small / "file").read_bytes(), self.content)
        self.assertEqual(os.listdir(small), ["file"])
        self.assertEqual(sorted(os.listdir(small.parent)), ["other", "small"])
        os.unlink(small / "file")

    @unittest.skipUnless("SMALL_DISK" in os.environ, "run.sh has small disks in its containers")
    def test_a_disk_in_place_of_the_folder_of_what_waits_is_not_used(self):
        other = Path(os.environ["SMALL_DISK"]).parent / "other"
        self.assertTrue((other / ".triple-c-uploads").is_mount())
        self.places = (os.fsencode(other),)
        self.assertTrue(self.upload(folder=other)["done"])
        self.assertEqual((other / "file").read_bytes(), self.content)
        os.unlink(other / "file")

    def test_a_folder_of_somebody_else_is_not_used_for_what_waits(self):
        self.add(0, BLOCK, key=2)
        change = lambda text: text.replace("st_uid == os.geteuid()", "st_uid == 1")
        self.add(0, BLOCK, change=change)
        self.assertEqual(len(list(self.waits.iterdir())), 1)
        self.assertEqual(len(os.listdir(self.work)), 2)

    def test_a_folder_that_another_upload_has_just_removed_is_made_again(self):
        def change(text):
            turn = "        return is_free(self.folder) and"
            self.assertIn(turn, text)
            gone = f"        if not hasattr(Waiting, 'was'): Waiting.was = os.rmdir({str(self.waits)!r})\n"
            return text.replace(turn, gone + turn)

        self.add(0, 2 * BLOCK, change=change)
        self.assertEqual(self.begun()["received"], 2 * BLOCK)

    def test_what_another_upload_works_on_is_not_cleared(self):
        import fcntl

        self.add(0, BLOCK, folder=self.home)
        [waits] = (self.home / ".triple-c-uploads").iterdir()
        holds = os.open(waits.parent, os.O_RDONLY)
        self.addCleanup(os.close, holds)
        fcntl.flock(holds, fcntl.LOCK_EX)
        self.assertTrue(self.add(0, 1, b"x", name="next", change=self.later)["done"])
        self.assertTrue(waits.exists())

    def later(self, text, hours=25):
        """As if so much time had gone by. The time of a change cannot be set."""
        self.assertIn("time.time() - since", text)
        return text.replace("time.time() - since", f"time.time() + {hours * 3600} - since")

    def test_what_was_given_up_goes_with_the_next_upload(self):
        self.add(0, BLOCK, key=1)
        (self.home / "sub").mkdir()
        self.add(0, BLOCK, key=2, folder=self.home / "sub")
        (self.waits / "of somebody").write_bytes(b"")
        old = [one for one in self.waits.iterdir() if one.name in self.names_of(1)]
        old += (self.home / ".triple-c-uploads").iterdir()
        self.assertEqual(len(old), 2)
        # Not before a day.
        self.assertTrue(self.add(0, 1, b"x", key=4, name="early", change=lambda text: self.later(text, 23))["done"])
        self.assertEqual([path.exists() for path in old], [True, True])
        self.assertTrue(self.add(0, 1, b"x", key=4, name="next", change=self.later)["done"])
        self.assertEqual([path.exists() for path in old], [False, False])
        self.assertTrue((self.waits / "of somebody").exists())
        self.assertEqual(self.begun(key=1)["received"], 0)

    def test_a_backup_of_what_was_given_up_does_not_keep_it(self):
        """With hard links, or somebody who sets the rights of all: that is no piece."""
        self.add(0, BLOCK, key=1)
        [waits] = self.waits.iterdir()
        os.utime(waits, (time.time() - 25 * 3600,) * 2)
        os.link(waits, self.outside / "backup")
        waits.chmod(0o640)
        self.assertGreater(waits.stat().st_ctime, time.time() - 3600)
        self.assertTrue(self.add(0, 1, b"x", key=4, name="next")["done"])
        self.assertFalse(waits.exists())
        self.assertTrue((self.outside / "backup").exists())

    def test_what_fails_once_a_file_has_its_name_changes_nothing_of_it(self):
        safe = "            opened = os.open(b\"/proc/self/fd/%d\" % folder"
        last = "        os.unlink(between, dir_fd=waiting.folder)\n    return True"
        look = "        out = os.stat(between, dir_fd=waiting.folder, follow_symlinks=False)\n"
        gone = "        os.unlink(between, dir_fd=waiting.folder)\n"
        fails = {
            "the folder": (safe, "            raise OSError(errno.EIO, '')\n" + safe),
            "the old one, removed before": (last, gone + last),
            "the old one, that stays": (last, "        raise OSError(errno.EIO, '')\n" + last),
            "the look at the old one": (look, gone + look),
        }
        for (what, (at, instead)), old in itertools.product(fails.items(), (None, b"old")):
            if old is None and what != "the folder":
                continue
            with self.subTest(what=what, old=old):
                name = f"{what} {old}"
                path = self.work / name
                if old:
                    path.write_bytes(old)
                    path.chmod(0o755)

                def change(text):
                    self.assertEqual(text.count(at), 1)
                    return text.replace(at, instead)

                self.add(0, 5 * BLOCK, name=name)
                version = self.version(name) if old else "none"
                answer = self.add(5 * BLOCK, 6 * BLOCK, name=name, version=version, change=change)
                self.assertEqual((answer.get("done"), answer.get("replaced")), (True, bool(old)))
                # And so when the last piece comes again.
                for _ in range(2):
                    self.assertEqual(path.read_bytes(), self.content)
                    self.assertEqual(path.stat().st_mode & 0o7777, 0o755 if old else 0o644)
                    self.assertTrue(self.add(5 * BLOCK, 6 * BLOCK, name=name, version=version)["again"])

    def test_a_file_that_cannot_be_put_back_keeps_the_rights_of_the_name(self):
        """Another file came in the last moment, and then the disk fails."""
        self.file.write_bytes(b"old")
        self.file.chmod(0o755)
        exchange = "        renamed(waiting.folder, between, waiting.target, name, RENAME_EXCHANGE)\n"
        self.add(0, 5 * BLOCK)

        def change(text):
            self.assertEqual(text.count(exchange), 2)
            late = f"        open({str(self.file)!r}, 'ab').write(b'late')\n"
            first, between, last = text.split(exchange)
            return first + late + exchange + between + "        raise OSError(errno.EIO, '')\n" + last

        answer = self.add(5 * BLOCK, 6 * BLOCK, version=self.version(), change=change)
        self.assertFalse(answer["ok"])
        self.assertEqual(self.file.read_bytes(), self.content)
        self.assertEqual(self.file.stat().st_mode & 0o7777, 0o755)
        # The one that nobody has seen is kept for a day.
        self.assertEqual([one.read_bytes() for one in self.waits.iterdir()], [b"oldlate"])

    def test_what_somebody_else_put_there_is_left_alone_and_hinders_nothing(self):
        """In a folder where all can write, such as /tmp, beside which something waits."""
        self.waits.symlink_to(self.outside)
        self.add(0, BLOCK)
        [name] = [name for name in os.listdir(self.work) if name.startswith(".triple-c-upload-")]
        more = name.rsplit("-", 2)[0] + f"-{4 * BLOCK}-" + "0" * 64
        other = ".triple-c-upload-" + "a" * 32 + "-1-" + "0" * 64
        for foreign in (more, other):
            (self.work / foreign).write_bytes(b"")

        def change(text):
            whose = "follow_symlinks=False).st_uid == os.geteuid()"
            self.assertIn(whose, text)
            text = text.replace(whose, f"{whose} and os.fsdecode(name) not in {(more, other)!r}")
            return self.later(text) if self.is_later else text

        self.is_later = False
        answer = self.add(BLOCK, 2 * BLOCK, change=change)
        self.assertEqual(answer["received"], 2 * BLOCK)
        self.is_later = True
        self.assertTrue(self.add(2 * BLOCK, 6 * BLOCK, change=change)["done"])
        self.assertTrue((self.work / more).exists() and (self.work / other).exists())

    def test_only_what_is_ours_counts_as_waiting(self):
        self.add(0, BLOCK)
        change = lambda text: text.replace("follow_symlinks=False).st_uid == os.geteuid()", "follow_symlinks=False).st_uid == 1")
        self.assertEqual(self.ask("begun", digits(self.work), digits("file"), f"{1:064x}", len(self.content), change=change)["received"], 0)
        self.assertEqual(self.begun()["received"], BLOCK)

    def test_the_file_that_was_taken_out_stays_for_a_day(self):
        """If the program ends just after the exchange, it may be one that nobody has seen."""
        self.file.write_bytes(b"old")
        os.utime(self.file, (time.time() - 99 * 24 * 3600,) * 2)

        def change(text):
            after = "    try:\n        out = os.stat(between, dir_fd=waiting.folder, follow_symlinks=False)\n"
            self.assertIn(after, text)
            return text.replace(after, "    os._exit(9)\n" + after)

        self.add(0, 5 * BLOCK)
        self.add(5 * BLOCK, 6 * BLOCK, version=self.version(), change=change)
        self.assertNotEqual(self.code, 0)
        self.assertEqual(self.file.read_bytes(), self.content)
        [kept] = self.waits.iterdir()
        self.assertEqual(kept.read_bytes(), b"old")
        # The same upload again, one that is given up, and others take nothing of it.
        self.add(0, BLOCK, name="same")
        self.assertEqual(self.ask("give-up", digits(self.work), f"{1:064x}", len(self.content)), {"ok": True})
        self.assertTrue(self.upload(version=self.version())["replaced"])
        self.assertTrue(self.add(0, 1, b"x", key=4, name="next")["done"])
        self.assertEqual(kept.read_bytes(), b"old")
        self.assertTrue(self.add(0, 1, b"y", key=5, name="last", change=self.later)["done"])
        self.assertFalse(kept.exists())

    def test_what_waits_after_a_failed_exchange_is_again_for_nobody_else(self):
        self.file.write_bytes(b"old")
        self.file.chmod(0o666)
        self.add(0, 5 * BLOCK)
        exchange = "        renamed(waiting.folder, between, waiting.target, name, RENAME_EXCHANGE)\n    except"
        # It cannot be done, somebody was faster, and it was ended before it could tidy up.
        ends = {
            "refused": "        raise OSError(errno.EPERM, '')\n",
            "changed": f"        open({str(self.file)!r}, 'w').write('late')\n",
            "ended": "        os.rename(between, kept, src_dir_fd=waiting.folder, dst_dir_fd=waiting.folder); os._exit(9)\n",
        }
        for how, does in ends.items():
            with self.subTest(how=how):

                def change(text):
                    self.assertIn(exchange, text)
                    return text.replace(exchange, does + exchange)

                start = self.begun()["received"]
                self.add(start, len(self.content), version=self.version(), change=change)
                if how == "ended":
                    # Taken up again with what is no longer right for the one that is there.
                    self.assertEqual(self.add(len(self.content), len(self.content))["error"], "exists")
                [waits] = self.waits.iterdir()
                self.assertEqual(waits.stat().st_mode & 0o7777, 0o600)
        # So also if it cannot get a name that is taken.
        self.assertEqual(self.add(len(self.content), len(self.content)), {"ok": False, "error": "exists"})
        self.assertEqual(waits.stat().st_mode & 0o7777, 0o600)

    def test_what_waits_and_may_not_be_read_any_more_goes_on(self):
        """It had the rights of a file that nobody may read, and was ended then."""
        self.add(0, BLOCK)
        [waits] = self.waits.iterdir()
        for rights in (0o000, 0o444, 0o666):
            waits.chmod(rights)
            at = self.begun()["received"]
            self.assertEqual(self.add(at, at + BLOCK)["received"], at + BLOCK)
            [waits] = self.waits.iterdir()
            self.assertEqual(waits.stat().st_mode & 0o7777, 0o600)

    def test_a_file_that_has_arrived_is_said_to_be_there_also_without_room(self):
        self.upload()
        self.free(False)
        found = self.begun()
        self.assertEqual((found["received"], found["there"]["size"]), (0, len(self.content)))
        self.assertTrue(self.add(4 * BLOCK, 6 * BLOCK)["again"])
        # Another one there makes no room.
        self.file.write_bytes(b"other")
        self.assertEqual(self.begun()["error"], "no-room")

    def test_a_file_is_on_the_disk_before_it_has_its_name_and_the_folder_after(self):
        log = self.outside / "log"

        def change(text):
            notes = f"""
def _notes(what, real):
    def call(*rest, **named):
        about = os.fstat(rest[0])
        kind = "folder" if stat.S_ISDIR(about.st_mode) else "file"
        with open({str(log)!r}, "a") as out: print(what if what == "name" else kind, file=out)
        return real(*rest, **named)
    return call
"""
            text = text.replace("def call(arguments):", notes + "def call(arguments):")
            text = text.replace("    return does(*rest)", '    os.fsync = _notes("sync", os.fsync)\n    return does(*rest)')
            self.assertIn("if renameat2(folder", text)
            return text.replace("if renameat2(folder", 'if _notes("name", renameat2)(folder')

        for old in (None, b"old"):
            if old:
                self.file.write_bytes(old)
            self.assertTrue(self.add(0, 1, b"x", version=self.version() if old else "none", change=change)["done"])
            # The first name is the one with which it tries what the disk can do.
            self.assertEqual(log.read_text().split(), ["name", "file", "name", "folder"], old)
            log.write_text("")

        # A disk that cannot promise it for the folder has given the name all the same.
        def change(text):
            late = "_real = os.fsync\ndef _late(one):\n    if stat.S_ISDIR(os.fstat(one).st_mode): raise OSError(errno.EINVAL, '')\n    _real(one)\nos.fsync = _late\n\n\n"
            return text.replace("def may_write(", late + "def may_write(")

        self.assertTrue(self.add(0, 1, b"x", name="next", change=change)["done"])

    def test_each_part_of_the_last_look_puts_the_file_back(self):
        """Another file, one of another time, and one of another size, each alone."""
        exchange = "        renamed(waiting.folder, between, waiting.target, name, RENAME_EXCHANGE)\n    except"
        path = repr(str(self.file))
        for number, (what, does, late) in enumerate((
            # Another file with the same time and size.
            ("number", f"_s = os.stat({path}); os.rename({path}, {path} + '.was'); open({path}, 'wb').write(b'new'); os.utime({path}, ns=(0, _s.st_mtime_ns))", b"new"),
            ("time", f"open({path}, 'r+b').write(b'new'); os.utime({path}, ns=(0, 5 * 10**9))", b"new"),
            ("size", f"_s = os.stat({path}); open({path}, 'ab').write(b'more'); os.utime({path}, ns=(0, _s.st_mtime_ns))", b"oldmore"),
        )):
            with self.subTest(what=what):

                def change(text):
                    self.assertIn(exchange, text)
                    return text.replace(exchange, f"        {does}\n{exchange}")

                self.file.write_bytes(b"old")
                self.add(0, 5 * BLOCK, key=number)
                answer = self.add(5 * BLOCK, 6 * BLOCK, key=number, version=self.version(), change=change)
                self.assertEqual(answer, {"ok": False, "error": "changed"})
                self.assertEqual(self.file.read_bytes(), late)
                self.assertEqual(self.begun(key=number)["received"], len(self.content))

    def test_a_new_file_never_runs_with_the_rights_of_its_owner(self):
        self.file.write_bytes(b"old")
        self.file.chmod(0o6755)
        self.assertEqual(self.file.stat().st_mode & 0o7777, 0o6755)
        self.assertTrue(self.upload(version=self.version())["replaced"])
        self.assertEqual(self.file.stat().st_mode & 0o7777, 0o755)

    def names_of(self, key):
        place = os.fsencode(self.work).hex()
        about = json.dumps([place, f"{key:064x}", len(self.content)], separators=(",", ":"))
        found = hashlib.sha256(about.encode()).hexdigest()[:32]
        return [one.name for one in self.waits.iterdir() if one.name.startswith(found)]

    def test_giving_up_leaves_nothing(self):
        self.add(0, BLOCK, key=1)
        self.add(0, BLOCK, key=2)
        give_up = lambda key: self.ask("give-up", digits(self.work), f"{key:064x}", len(self.content))
        self.assertEqual(give_up(1), {"ok": True})
        self.assertEqual(self.begun(key=2)["received"], BLOCK)
        give_up(2)
        self.assertEqual(os.listdir(self.work), [])
        self.assertEqual(give_up(2), {"ok": True})

    def test_two_with_the_same_name_wait_apart_and_the_second_does_not_replace_the_first(self):
        other = bytes(len(self.content))
        for at in range(0, 4 * BLOCK, 2 * BLOCK):
            self.add(at, at + 2 * BLOCK, key=1)
            self.add(at, at + 2 * BLOCK, other, key=2)
        self.assertTrue(self.add(4 * BLOCK, 6 * BLOCK, key=1)["done"])
        self.assertEqual(self.add(4 * BLOCK, 6 * BLOCK, other, key=2)["error"], "exists")
        self.assertEqual(self.file.read_bytes(), self.content)

    def test_many_at_once_do_not_get_into_each_others_way(self):
        """The same piece, sent again by an impatient page, and others beside it."""
        answers = []
        run = lambda key: answers.append(self.add(0, 2 * BLOCK, key=key))
        threads = [threading.Thread(target=run, args=(number % 3,)) for number in range(9)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual([answer.get("received") for answer in answers], [2 * BLOCK] * 9)
        self.assertEqual(len(list(self.waits.iterdir())), 3)
        for key in range(3):
            self.assertTrue(self.upload(start=2 * BLOCK, key=key, name=f"file {key}")["done"])
            self.assertEqual((self.work / f"file {key}").read_bytes(), self.content)

    def test_whoever_waits_too_long_for_a_turn_is_told(self):
        self.add(0, BLOCK)
        import fcntl

        holds = os.open(self.waits, os.O_RDONLY)
        self.addCleanup(os.close, holds)
        fcntl.flock(holds, fcntl.LOCK_EX)
        change = lambda text: text.replace("TURN = 5\n", "TURN = 0.2\n")
        self.assertEqual(self.add(BLOCK, 2 * BLOCK, change=change), {"ok": False, "error": "busy"})

    def test_it_goes_only_where_something_may_be_changed(self):
        (self.work / "out").symlink_to(self.outside)
        for folder in (self.outside, self.work / "out", self.root):
            self.assertEqual(self.add(0, 1, b"x", folder=folder)["error"], "outside")
            self.assertEqual(self.begun(folder=folder)["error"], "outside")
        self.assertEqual(self.begun(folder=self.work / "none")["error"], "gone")
        (self.work / "closed").mkdir(0o500)
        for ask in (self.begun, lambda **named: self.add(0, BLOCK, **named)):
            self.assertEqual(ask(folder=self.work / "closed")["error"], "not-allowed")
        (self.work / "unseen").mkdir(0o300)
        self.assertEqual(self.begun(folder=self.work / "unseen")["received"], 0)
        self.assertTrue(self.upload(folder=self.work / "unseen")["done"])
        self.assertEqual(content(self.outside), {})

    def test_a_link_in_place_of_the_folder_of_what_waits_leads_nowhere(self):
        self.waits.symlink_to(self.outside)
        self.add(0, 2 * BLOCK)
        self.assertEqual(content(self.outside), {})
        # It waits beside its folder then, under a name that is not shown by itself.
        [waits] = [name for name in os.listdir(self.work) if name != ".triple-c-uploads"]
        self.assertTrue(waits.startswith(".triple-c-upload-"))
        self.assertEqual(self.begun()["received"], 2 * BLOCK)
        self.assertTrue(self.upload(start=2 * BLOCK)["done"])
        self.assertEqual(sorted(os.listdir(self.work)), [".triple-c-uploads", "file"])

    def test_a_backup_or_new_rights_meanwhile_do_not_end_it(self):
        """As they do with a download."""
        self.add(0, 2 * BLOCK)
        [waits] = self.waits.iterdir()
        os.link(waits, self.outside / "backup")
        waits.chmod(0o640)
        self.waits.chmod(0o750)
        self.assertTrue(self.upload(start=2 * BLOCK)["done"])
        self.assertEqual(self.file.read_bytes(), self.content)

    def test_what_waits_and_was_shortened_begins_again(self):
        self.add(0, 2 * BLOCK)
        [waits] = self.waits.iterdir()
        os.truncate(waits, 10)
        self.assertEqual(self.add(2 * BLOCK, 4 * BLOCK)["error"], "changed")
        self.assertEqual(self.begun()["received"], 0)

    def test_a_disk_that_cannot_give_names_safely_says_so_before_anything_is_sent(self):
        change = lambda text: text.replace(
            "if renameat2(folder, name, to, new, how) != 0:",
            "if how and ctypes.set_errno(22) is not None or renameat2(folder, name, to, new, how) != 0:",
        )
        answer = self.add(0, BLOCK, change=change)
        self.assertEqual(answer, {"ok": False, "error": "cannot-here"})
        self.assertEqual(os.listdir(self.work), [])


class Calling(Test):
    def test_only_what_it_knows_is_understood(self):
        folder = digits(self.work)
        for arguments in (
            (), ("",), ("list",), ("list", folder), ("list", folder, "-1"), ("list", folder, "x"), ("list", folder, "\u0663"),
            ("list", folder, "0", "0"), ("list", "zz", "0"), ("list", "", "0"), ("list", digits("workspace"), "0"),
            ("list", digits(b"/a\0"), "0"), ("make-folder", folder), ("rename", folder, "61"), ("listed", folder, "0"),
        ):  # fmt: skip
            self.refuses("usage", *arguments)

    def test_an_old_python_says_so(self):
        self.kit.sys = types.SimpleNamespace(version_info=(3, 8, 9))
        with self.assertRaisesRegex(self.kit.Stop, "too-old"):
            self.kit.call(["list", digits(self.work), "0"])

    def test_what_nobody_foresaw_has_no_name_in_it(self):
        def fails(*_, **__):
            raise OSError(5, "Input/output error", "/s3cret")

        self.kit.os = types.SimpleNamespace(**{**vars(os), "open": fails})
        written = []
        out = types.SimpleNamespace(write=written.append, flush=lambda: None)
        self.kit.sys = types.SimpleNamespace(version_info=sys.version_info, stdout=types.SimpleNamespace(buffer=out))
        self.assertEqual(self.kit.main(["list", digits(self.work), "0"]), 1)
        self.assertEqual(json.loads(b"".join(written)), {"ok": False, "error": "failed"})

    def test_each_error_that_has_a_word_is_one_of_linux(self):
        self.assertNotIn(0, self.kit.WORDS)
        self.assertTrue(all(isinstance(number, int) for number in self.kit.WORDS))


def main():
    if os.geteuid() == 0:
        sys.exit("run it as somebody who is not root: nothing is forbidden to root")
    # Whatever hangs ends the run.
    signal.alarm(300)
    unittest.main()


ZIP = PROGRAM.with_name("triple-c-zip")
ZIP_STARTER = 'import os; exec(compile(os.environ.pop("BROWSE"), "triple-c-zip", "exec"), {"__name__": "zip"})'
NOT_HERE = "What is not in this zip.txt"


class Packs(Test):
    """With the program that is sent along behind the other one."""

    def setUp(self):
        super().setUp()
        self.shop = self.work / "shop"
        self.shop.mkdir()

    def began(self, *arguments, change=lambda text: text):
        env = {"BROWSE": change(PROGRAM.read_text() + "\n" + ZIP.read_text()), "PATH": "/usr/bin:/bin"}
        command = [sys.executable, "-I", "-c", ZIP_STARTER, *map(str, arguments)]
        program = subprocess.Popen(command, env=env, bufsize=0, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(program.stdin.close)
        self.addCleanup(program.stdout.close)
        self.addCleanup(program.wait, 60)
        self.addCleanup(program.kill)
        return program

    def weighed(self, folder=None, **how):
        program = self.began("weigh", digits(folder or self.shop), **how)
        answer = json.loads(program.stdout.read())
        self.assertEqual(program.wait(60), 0 if answer["ok"] else 1)
        return answer

    def packed(self, which="all", folder=None, code=0, **how):
        """What comes if as much is granted as it wants, and what is in it."""
        program = self.began("zip", digits(folder or self.shop), which, **how)
        program.stdin.write(b"%d\n" % (1 << 40))
        self.assertEqual(json.loads(program.stdout.readline()), {"ok": True})
        content = program.stdout.read()
        self.assertEqual(program.wait(60), code)
        if code:
            self.assertRaises(zipfile.BadZipFile, zipfile.ZipFile, io.BytesIO(content))
            return None
        found = zipfile.ZipFile(io.BytesIO(content))
        self.assertIsNone(found.testzip())
        return found

    def files(self, found):
        return {one: found.read(one) for one in found.namelist() if not one.endswith("/")}


class Packing(Packs):
    """A folder as a zip file."""

    def test_all_of_it_comes_with_its_times_and_rights(self):
        (self.shop / "a/b").mkdir(parents=True)
        (self.shop / "a/run.sh").write_bytes(b"x" * 100_000)
        (self.shop / "a/run.sh").chmod(0o4755)
        noise = os.urandom(300_000)
        (self.shop / "noise").write_bytes(noise)
        (self.shop / "empty").touch()
        os.utime(self.shop / "a/run.sh", (1_700_000_000, 1_700_000_000))
        os.utime(self.shop / "noise", (0, 1 << 33))
        os.utime(self.shop / "empty", (0, 0))
        found = self.packed()
        self.assertEqual(self.files(found), {"shop/a/run.sh": b"x" * 100_000, "shop/noise": noise, "shop/empty": b""})
        self.assertEqual({one for one in found.namelist() if one.endswith("/")}, {"shop/", "shop/a/", "shop/a/b/"})
        run = found.getinfo("shop/a/run.sh")
        self.assertEqual(oct(run.external_attr >> 16), "0o100755")
        self.assertEqual(run.extra[-4:], (1_700_000_000).to_bytes(4, "little"))
        self.assertLess(run.compress_size, 1_000)
        # What cannot be made smaller only gets a frame. Each kind can be read as it comes.
        self.assertLess(found.getinfo("shop/noise").compress_size, 300_100)
        self.assertEqual({one.compress_type for one in found.filelist if not one.is_dir()}, {zipfile.ZIP_DEFLATED})
        self.assertEqual(found.getinfo("shop/noise").date_time[0], 1980)

    def test_what_is_not_in_it_is_named(self):
        for name in (".env", "id_rsa", "id_rsa.pub", "a.pem", "plain"):
            (self.shop / name).write_text(name)
        (self.outside / "secret").write_text("outside")
        os.symlink(self.outside, self.shop / "way out")
        os.symlink("../outside/secret", self.shop / "file out")
        os.mkfifo(self.shop / "pipe")
        for name in ("closed", "closed file"):
            (self.shop / name).mkdir() if name == "closed" else (self.shop / name).touch()
            (self.shop / name).chmod(0)
        (self.shop / ".triple-c-uploads").mkdir()
        (self.shop / ".triple-c-upload-x").touch()
        said = self.weighed()
        self.assertEqual((said["count"], said["fits"], said["are_all"]), (5, True, True))
        self.assertEqual(said["secrets"], [".env", "a.pem", "id_rsa"])
        self.assertEqual(said["left"], {"link": 2, "special": 1, "not-allowed": 2, "upload": 2})
        found = self.files(self.packed("careful"))
        lines = found.pop(NOT_HERE).decode().split("\r\n")
        self.assertEqual(found, {"shop/id_rsa.pub": b"id_rsa.pub", "shop/plain": b"plain"})
        for one in (
            "shop/.env", "shop/id_rsa", "shop/a.pem", "shop/pipe", "shop/closed", "shop/closed file",
            "shop/.triple-c-uploads", "shop/.triple-c-upload-x", "shop/file out  ->  ../outside/secret",
            f"shop/way out  ->  {self.outside}",
        ):
            self.assertIn(f"  {one}", lines)
        self.assertIn("shop/.env", self.files(self.packed("all")))
        # Without a reason for it there is no list.
        (self.shop / "inner").mkdir()
        self.assertEqual(self.packed(folder=self.shop / "inner").namelist(), ["inner/"])

    def test_names_do_no_harm_where_it_is_unpacked(self):
        names = [
            b"..\\..\\up", b"a:b", b"A_b", b"a_B", b"con.txt", b"x.", b"x", b"\xff\xfe", "\u202egnp.exe".encode(),
            b"new\nline", b"...", b"a?.tar.gz", b"a_.tar.gz", b"C:",
        ]
        for name in names:
            with open(os.path.join(os.fsencode(self.shop), name), "wb") as file:
                file.write(name)
        found = self.files(self.packed())
        lines = found.pop(NOT_HERE).decode().split("\r\n")
        self.assertEqual(sorted(found.values()), sorted(names))
        self.assertEqual(len({one.casefold() for one in found}), len(names))
        for one in found:
            self.assertRegex(one, "\\Ashop/[^/\\\\:?*<>|\"\0-\x1f\u202a-\u202e]*[^. ]\\Z")
            self.assertNotRegex(one.lower(), "/con[.]")
        self.assertIn("  shop/new\ufffdline  ->  new_line", lines)
        self.assertEqual(found["shop/A_b"], b"A_b")
        self.assertEqual((found["shop/a_b (2)"], found["shop/a_B (3)"]), (b"a:b", b"a_B"))

    def test_the_limits_are_those_of_the_one_who_counted(self):
        for number in range(6):
            (self.shop / "many" / str(number)).mkdir(parents=True)
        (self.shop / "large").write_bytes(bytes(1000))
        few = lambda text: text.replace("MOST_PACKED = 50_000", "MOST_PACKED = 7")
        small = lambda text: text.replace("MOST_PACKED_BYTES = 4 << 30", "MOST_PACKED_BYTES = 999")
        exact = lambda text: text.replace("MOST_PACKED = 50_000", "MOST_PACKED = 8").replace("4 << 30\nMOST_DEPTH", "1000\nMOST_DEPTH")
        for change, fits, largest in ((few, False, "many"), (small, False, "large"), (exact, True, "many")):
            said = self.weighed(change=change)
            self.assertEqual((said["fits"], said["count"], said["size"], said["are_all"]), (fits, 8, 1000, True))
            self.assertEqual(said["largest"], largest)
            self.packed(code=0 if fits else 1, change=change)
        said = self.weighed(change=lambda text: text.replace("MOST_COUNTED = 500_000", "MOST_COUNTED = 3"))
        self.assertEqual((said["fits"], said["are_all"]), (False, False))
        # A part of what is there is never taken for all, whatever it is.
        for number in range(4):
            os.symlink("x", self.shop / "many/0" / str(number))
        for most, fits in ((12, True), (11, False), (3, False)):
            change = lambda text: text.replace("MOST_COUNTED = 500_000", f"MOST_COUNTED = {most}")
            said = self.weighed(change=change)
            self.assertEqual((said["fits"], said["are_all"]), (fits, fits), most)
            self.packed(code=0 if fits else 1, change=change)
        said = self.weighed(change=lambda text: text.replace("COUNTS = 7", "COUNTS = 0"))
        self.assertEqual((said["fits"], said["are_all"]), (False, False))

    def test_what_is_left_out_counts_too_and_is_named_only_so_often(self):
        for number in range(5):
            os.symlink("x", self.shop / f"link{number}")
        few = lambda text: text.replace("MOST_COUNTED = 500_000", "MOST_COUNTED = 4")
        said = self.weighed(change=few)
        self.assertEqual((said["fits"], said["count"], sum(said["left"].values())), (False, 0, 4))
        self.packed(code=1, change=few)
        found = self.packed(change=lambda text: text.replace("MOST_LISTED = 1_000", "MOST_LISTED = 2"))
        lines = found.read(NOT_HERE).decode().split("\r\n")
        self.assertEqual(lines[1:], ["  shop/link0  ->  x", "  shop/link1  ->  x", "  and 3 more", ""])

    def test_it_goes_behind_what_works_in_the_system(self):
        said = self.weighed(change=lambda text: text.replace('"are_all": are_all,', '"are_all": are_all, "nice": os.nice(0),'))
        self.assertEqual(said["nice"], min(os.nice(0) + 10, 19))
        program = self.began("zip", digits(self.shop), "all")
        program.stdout.readline()
        child = Path(f"/proc/{program.pid}/task/{program.pid}/children").read_text().split()
        self.assertEqual(os.getpriority(os.PRIO_PROCESS, int(child[0])), min(os.getpriority(os.PRIO_PROCESS, 0) + 10, 19))

    def test_a_file_that_always_grows_has_an_end(self):
        (self.shop / "log").write_bytes(b"x" * 10)
        names, counts = self.whole(), []

        def grows(descriptor, count):
            counts.append(count)
            self.assertLess(len(counts), 100)
            return b"x" * 7

        out = io.BytesIO()
        whole = names["Zip"](types.SimpleNamespace(write=out.write, flush=out.flush), b"top")
        whole.add_folder((), os.stat(self.shop))
        folder = os.open(self.shop, os.O_RDONLY)
        self.addCleanup(os.close, folder)
        with unittest.mock.patch("os.read", grows):
            whole.add_file(names["Found"]((b"log",), "file", os.stat(self.shop / "log"), folder))
        whole.end()
        self.assertEqual(self.files(zipfile.ZipFile(out)), {"top/log": b"x" * 10})

    def test_by_bytes_the_largest_is_another_one(self):
        (self.shop / "many").mkdir()
        for number in range(9):
            (self.shop / "many" / str(number)).touch()
        (self.shop / "large").mkdir()
        (self.shop / "large/one").write_bytes(bytes(1000))
        small = lambda text: text.replace("MOST_PACKED_BYTES = 4 << 30", "MOST_PACKED_BYTES = 999")
        few = lambda text: text.replace("MOST_PACKED = 50_000", "MOST_PACKED = 5")
        largest = lambda change: [self.weighed(change=change)[one] for one in ("largest", "largest_file")]
        self.assertEqual(largest(small), ["large", None])
        self.assertEqual(largest(few), ["many", None])
        # A file at the top can be it too, but not because of its number.
        (self.shop / "disk.img").write_bytes(bytes(1001))
        (self.shop / "small").write_bytes(bytes(1))
        self.assertEqual(largest(small), ["disk.img", 1001])
        self.assertEqual(largest(few), ["many", None])
        # No folder has the most.
        for number in range(12):
            (self.shop / f"file{number}").touch()
        self.assertEqual(largest(few), [None, None])

    def test_only_some_names_are_said(self):
        for number in range(25):
            (self.shop / f"{'x' * 230}{number:02}.key").touch()
        said = self.weighed()
        self.assertEqual((len(said["secrets"]), said["more_secrets"]), (20, 5))
        for one in said["secrets"]:
            self.assertRegex(one, r"\A\u2026x+\d\d\.key\Z")
            self.assertEqual(len(one.encode()), 200)
        self.assertLess(len(json.dumps(said)), 16 << 10)

    def test_a_long_path_is_cut_between_characters_and_with_a_sign(self):
        row_of = self.whole()["row_of"]
        self.assertEqual(row_of([b"a" * 100, b"b" * 99]), "a" * 100 + "/" + "b" * 99)
        for more in range(4):
            said = row_of([("\U0001f600" * 60).encode(), b"b" * more])
            self.assertRegex(said, "\\A\u2026\U0001f600{48,49}/b*\\Z")

    def test_folders_that_are_very_deep_are_left_out(self):
        deep = self.shop
        for number in range(103):
            deep = deep / "d"
        deep.mkdir(parents=True)
        (deep / "file").touch()
        said = self.weighed()
        self.assertEqual((said["left"], said["count"]), ({"deep": 1}, 100))
        found = self.packed()
        self.assertIn("shop/" + "d/" * 100, found.namelist())
        self.assertIn("in more than 100 others", found.read(NOT_HERE).decode())

    def test_what_the_kernel_makes_up_is_not_read(self):
        # Here /proc is one, and it is in the folder that is packed.
        kit = types.SimpleNamespace(**self.whole())
        found = kit.everything(os.open("/", os.O_RDONLY), kit.made_up())
        kinds = {}
        for one in found:
            if len(one.names) == 1:
                kinds[one.names[0]] = one.kind
            if one.names[0] > b"proc" and one.kind == "folder":
                break
            self.assertFalse(one.names[0] == b"proc" and len(one.names) > 1)
        self.assertEqual(kinds[b"proc"], "made-up")

    def whole(self):
        names = {"__name__": "test"}
        exec(compile(PROGRAM.read_text() + "\n" + ZIP.read_text(), "zip", "exec"), names)
        return names

    def test_a_link_that_takes_the_place_of_something_is_not_followed(self):
        (self.outside / "file").write_text("outside")
        # A pipe in which something waits. One without that would hold it up.
        os.mkfifo(self.outside / "pipe")
        pipe = os.open(self.outside / "pipe", os.O_RDWR)
        self.addCleanup(os.close, pipe)
        os.write(pipe, b"outside")
        for what in ("file", "folder", "pipe"):
            shop = self.work / what
            shop.mkdir()
            (shop / "a").mkdir()
            (shop / "a/file").write_text("inside")
            names = self.whole()
            real = os.open

            def swaps(path, how, **where):
                if path == (b"a" if what == "folder" else b"file") and "dir_fd" in where:
                    place = shop / "a" if what == "folder" else shop / "a/file"
                    if not (self.root / f"away-{what}").exists():
                        place.rename(self.root / f"away-{what}")
                        if what == "pipe":
                            os.link(self.outside / "pipe", place)
                        else:
                            os.symlink(self.outside if what == "folder" else self.outside / "file", place)
                return real(path, how, **where)

            out = io.BytesIO()
            whole = names["Zip"](types.SimpleNamespace(write=out.write, flush=out.flush), b"top")
            whole.add_folder((), os.stat(shop))
            with unittest.mock.patch("os.open", swaps):
                for one in names["everything"](real(shop, os.O_RDONLY), set()):
                    if one.kind == "folder":
                        whole.add_folder(one.names, one.about)
                    elif one.kind == "file":
                        whole.add_file(one)
                    else:
                        whole.leave(one.kind, one.names)
            whole.end()
            found = self.files(zipfile.ZipFile(out))
            self.assertNotIn(b"outside", found.values())
            self.assertIn("top/a", found.pop(NOT_HERE).decode())
            self.assertEqual(found, {})

    def test_a_file_that_changes_is_said_and_harms_no_other(self):
        for name in "abc":
            (self.shop / name).write_bytes(os.urandom(1 << 20))
        program = self.began("zip", digits(self.shop), "all")
        program.stdin.write(b"100000\n")
        content = program.stdout.readline()
        while len(content) < 100_000:
            content += program.stdout.read(1 << 16)
        # It is in the middle of the first one.
        with open(self.shop / "a", "ab") as file:
            file.write(b"more")
        os.truncate(self.shop / "b", 5)
        program.stdin.write(b"%d\n" % (1 << 40))
        found = self.files(zipfile.ZipFile(io.BytesIO((content + program.stdout.read()).split(b"\n", 1)[1])))
        self.assertEqual(program.wait(60), 0)
        listed = found[NOT_HERE].decode()
        self.assertIn("were changed while they were read", listed)
        self.assertIn("  shop/a", listed)
        self.assertNotIn("  shop/b", listed)
        self.assertEqual((len(found["shop/a"]), len(found["shop/b"])), (1 << 20, 5))
        self.assertEqual(found["shop/c"], (self.shop / "c").read_bytes())

    def test_no_more_comes_than_was_granted_and_nothing_after_the_end(self):
        (self.shop / "noise").write_bytes(os.urandom(1 << 20))
        program = self.began("zip", digits(self.shop), "all")
        program.stdout.readline()
        got = 0
        for grant in (1, 70_000, 3):
            program.stdin.write(b"%d\n" % grant)
            got += grant
            while got:
                got -= len(program.stdout.read(got))
            self.assertEqual(select.select([program.stdout], [], [], 0.3)[0], [])
        program.stdin.close()
        self.assertEqual(program.stdout.read(), b"")
        self.assertEqual(program.wait(10), 1)

    def test_it_ends_while_it_reads_what_becomes_very_small(self):
        with open(self.shop / "zeros", "wb") as file:
            file.truncate(4 << 30)
        program = self.began("zip", digits(self.shop), "all")
        program.stdin.write(b"%d\n" % (1 << 40))
        program.stdout.readline()
        program.stdout.read(10)
        program.stdin.close()
        self.assertEqual(program.wait(10), 1)
        # Also the process that does the work.
        self.assertTrue(select.select([program.stdout], [], [], 10)[0])

    def test_a_folder_that_cannot_be_opened_says_why(self):
        for folder, word in ((self.work / "none", "gone"), (self.shop / "file", "no-folder"), (self.shop / "closed", "not-allowed")):
            (self.shop / "file").touch()
            if word == "not-allowed":
                folder.mkdir(0)
            for verb in (("weigh",), ("zip", "all")):
                program = self.began(verb[0], digits(folder), *verb[1:])
                self.assertEqual(json.loads(program.stdout.read()), {"ok": False, "error": word})
                self.assertEqual(program.wait(10), 1)
        program = self.began("zip", digits(self.shop), "some")
        self.assertEqual(json.loads(program.stdout.read())["error"], "usage")

    def test_no_name_gets_longer_than_linux_takes(self):
        long = "\u00e9" * 125
        names = [
            f"{long}B.txt", f"{long}b.txt", f"{long}b.tx", f"{long}B.tx", "a" * 255, "A" * 255, "con." + "x" * 251,
            "z." + "x" * 253, "Z." + "x" * 253,
        ]
        for name in names:
            (self.shop / name).write_text(name)
        found = self.files(self.packed())
        lines = found.pop(NOT_HERE).decode().split("\r\n")
        self.assertEqual(sorted(one.decode() for one in found.values()), sorted(names))
        self.assertEqual(len({one.casefold() for one in found}), len(names))
        for one in found:
            self.assertLessEqual(len(one.removeprefix("shop/").encode()), 255, one)
        self.assertEqual(found["shop/" + "\u00e9" * 123 + " (2).txt"].decode(), f"{long}b.txt")
        self.assertIn("  shop/" + "a" * 255 + "  ->  " + "a" * 251 + " (2)", lines)

    def test_a_file_that_says_that_it_is_empty_and_is_not_is_named(self):
        """Some disks that are programs do that. Here a read finds something."""
        names, real = self.whole(), os.read
        for name in ("empty", "odd"):
            (self.shop / name).touch()
        out = io.BytesIO()
        whole = names["Zip"](types.SimpleNamespace(write=out.write, flush=out.flush), b"top")
        whole.add_folder((), os.stat(self.shop))
        folder = os.open(self.shop, os.O_RDONLY)
        self.addCleanup(os.close, folder)
        for name in ("empty", "odd"):
            with unittest.mock.patch("os.read", real if name == "empty" else lambda *_: b"something"):
                whole.add_file(names["Found"]((name.encode(),), "file", os.stat(self.shop / name), folder))
        whole.end()
        found = self.files(zipfile.ZipFile(out))
        lines = found.pop(NOT_HERE).decode().split("\r\n")
        self.assertEqual(found, {"top/empty": b"", "top/odd": b""})
        self.assertEqual(lines, ["These are empty here, although something was in them when they were read:", "  top/odd", ""])


class Secrets(Packs):
    """Files in which a key may be. A list and a zip must find the same ones."""

    ASKED = (
        ".env", ".env.local", ".envrc", "prod.env", ".netrc", ".git-credentials", "credentials", ".credentials.json",
        ".aws-credentials", ".npmrc", ".pypirc", ".pgpass", ".claude.json", ".vault-token", "secrets.json", "secret.YAML",
        "id_rsa", "ID_ED25519", "server.pem", "a.key", "a.p12", "a.pfx", "a.kdbx", "new\n.pem",
        ".ssh/deploy", ".ssh/config", ".aws/config", ".kube/config", ".kube/cache/a", ".docker/config.json", ".config/gh/hosts.yml",
        ".gnupg/private-keys-v1.d/a",
    )  # fmt: skip
    NOT_ASKED = (
        "id_rsa.pub", "a.txt", "environment", "key", "pem", "monkey.txt", "secrets.rs", "my-credentials.md", "new.pem\n",
        ".env.example", ".env.sample", ".env.template", ".env.local.example", "known_hosts",
        ".ssh/id_rsa.pub", ".ssh/deploy.pub", ".ssh/known_hosts", ".ssh/known_hosts.old", ".ssh/authorized_keys",
        ".config/other/hosts.yml", ".config/gh.txt", "ssh/config", "x.aws/config", ".awsome/config", "folder.pem/a.txt",
    )  # fmt: skip

    def setUp(self):
        super().setUp()
        for name in (*self.ASKED, *self.NOT_ASKED):
            (self.shop / name).parent.mkdir(parents=True, exist_ok=True)
            (self.shop / name).write_text(name)

    def asked_in(self, folder):
        """Of a folder and all below it, as the pages list them."""
        found = set()
        for row in self.run_it("list", digits(folder), 0)["rows"]:
            path = folder / os.fsdecode(name_of(row))
            if row["kind"] == "folder":
                self.assertNotIn("secret", row)
                found |= self.asked_in(path)
            elif "secret" in row:
                found.add(path)
        return found

    def test_a_list_and_a_zip_find_the_same_ones(self):
        self.assertEqual(self.asked_in(self.shop), {self.shop / name for name in self.ASKED})
        every = lambda text: text.replace("MOST_NAMED = 20", "MOST_NAMED = 100")
        self.assertEqual(sorted(self.weighed(change=every)["secrets"]), sorted(self.ASKED))
        found = self.files(self.packed("careful"))
        listed = found.pop(NOT_HERE).decode()
        self.assertEqual(sorted(one.decode() for one in found.values()), sorted(self.NOT_ASKED))
        for name in self.ASKED:
            self.assertIn(f"  shop/{name}\r\n".replace("\n.", "\ufffd."), listed)

    def test_the_folder_that_is_chosen_counts_too(self):
        for folder, names in ((".ssh", ["config", "deploy"]), (".config/gh", ["hosts.yml"]), (".kube/cache", ["a"])):
            self.assertEqual(self.weighed(self.shop / folder)["secrets"], names)
            left = self.files(self.packed("careful", self.shop / folder))
            self.assertFalse({name.encode() for name in names} & {one.rpartition("/")[2].encode() for one in left})
        # Also behind a link with another name.
        os.symlink(".ssh", self.shop / "plain")
        self.assertEqual(self.weighed(self.shop / "plain")["secrets"], ["config", "deploy"])

    def test_a_link_with_a_harmless_name_is_asked_about(self):
        (self.work / "links").mkdir()
        for name, to in (("env", "../shop/.env"), ("way", "../shop/.ssh/deploy"), ("gone", "/none/.env"), ("text", "../shop/a.txt")):
            os.symlink(to, self.work / "links" / name)
        self.assertEqual({one.name for one in self.asked_in(self.work / "links")}, {"env", "way", "gone"})


if __name__ == "__main__":
    main()
