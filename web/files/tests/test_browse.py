"""Tests of the program that looks into the folders of a system, on a tree of real folders.

  python3 -I web/files/tests/test_browse.py

It runs with any Python from 3.9 on: run.sh does that. Some of it needs a user who is not root,
for whom nothing is forbidden; run as root, it says so and fails.
"""

import importlib.machinery
import importlib.util
import json
import os
import random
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


if __name__ == "__main__":
    main()
