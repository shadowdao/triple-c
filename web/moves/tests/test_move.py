"""Tests of the program that puts a copied project into a system, on a directory that
stands for ~/.claude. Pieces are put there as the agent does it.

  python3 -I web/moves/tests/test_move.py            all but what needs a small disk
  ... -v TakeBack End.test_a_test ...                only these
  FILL_SMALL_DISK=yes ... --small-disk DIRECTORY     only that, on a disk of 64 MiB. **It fills it.**

It runs with any Python from 3.9 on: run.sh does that.
"""

import ast
import contextlib
import errno
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import types
import unittest
import unittest.mock
import zlib
from collections import Counter
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROGRAM = HERE.parent.parent / "server/src/moves/triple-c-move"
FORMAT = HERE.parent.parent.parent / "docs/superpowers/specs/2026-12-28-web-move-format.md"
DAY = 24 * 3600

sys.dont_write_bytecode = True


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


archives = load("archives", HERE / "archives.py")
File, FOLDER, MOVE, NOTE = archives.File, archives.FOLDER, archives.MOVE, archives.NOTE
FIRST, SECOND = archives.FIRST, archives.SECOND
OTHER_MOVE = MOVE[:-1] + "2"
SMALL_DISK = None
# In all, not what is free: 1 GiB.
MOST_DISK = 1 << 30


class Cut(BaseException):
    """The power fails."""


def content(root):
    """All that is there but the program's own: directories, links and files."""
    found = {}
    for path in sorted(Path(root).rglob("*")):
        name = str(path.relative_to(root))
        if name.split("/")[0] == ".triple-c-moves":
            continue
        if path.is_symlink():
            found[name] = "-> " + os.readlink(path)
        elif path.is_file():
            found[name] = path.read_bytes()
        else:
            found[name] = None
    return found


def files(root):
    return {name: data for name, data in content(root).items() if data is not None}


class Test(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(dir=SMALL_DISK))
        self.addCleanup(shutil.rmtree, self.root)
        self.claude = self.root / "claude"
        self.fresh()

    def fresh(self):
        """The program as it is started anew."""
        self.claude.mkdir(exist_ok=True)
        self.kit = kit = load("move", PROGRAM)
        kit.CLAUDE = str(self.claude)
        kit.MOVES = kit.CLAUDE + "/.triple-c-moves"
        kit.LOCK_SECONDS = 0.3
        kit.LEAST_FREE = 1 << 20
        kit.os = types.SimpleNamespace(**vars(os))
        kit.shutil = types.SimpleNamespace(**vars(shutil))
        # They are for the whole machine, on which others test too, and take most of the time.
        kit.os.sync = lambda: None
        kit.os.fsync = lambda _: None
        kit.os.nice = lambda _: None
        return kit

    def call(self, *arguments):
        said = StringIO()
        mask = os.umask(0o022)
        try:
            with redirect_stdout(said):
                code = self.kit.main([str(one) for one in arguments])
        finally:
            os.umask(mask)
        self.assertEqual(said.getvalue().count("\n"), 1, said.getvalue())
        self.assertLess(len(said.getvalue()), 64 * 1024)
        answer = json.loads(said.getvalue())
        self.assertEqual(code, {None: 0, "usage": 2}.get(answer.get("error"), 1))
        self.assertEqual(answer["ok"], code == 0)
        return answer

    def works(self, *arguments):
        answer = self.call(*arguments)
        self.assertTrue(answer["ok"], answer)
        return answer

    def fails(self, word, *arguments):
        answer = self.call(*arguments)
        self.assertEqual(answer.get("error"), word, answer)
        return answer

    def plan(self, **other):
        plan = {"format": 1, "from": "desktop", "project": "My Garden", "files": 1000, "bytes": 1 << 20, "memory": "beside"}
        return json.dumps({**plan, **other})

    def begin(self, move=MOVE, **other):
        return self.works("begin", move, self.plan(**other))

    @property
    def pieces(self):
        return self.claude / ".triple-c-moves" / MOVE / "pieces"

    def send(self, data, number=1, length=700, move=MOVE):
        digest = hashlib.sha256(data).hexdigest()
        folder = self.claude / ".triple-c-moves" / move / "pieces"
        for offset in range(0, len(data), length):
            piece = data[offset : offset + length]
            (folder / f"{number}.{digest}.{offset}.{len(piece)}").write_bytes(piece)
        return number, len(data), digest

    def unpack(self, data, number=1, move=MOVE, **other):
        return self.works("unpack", move, *self.send(data, number, move=move, **other))

    def copy(self, *bundles, move=MOVE, **plan):
        """All of a move, from lists of files."""
        self.begin(move, **plan)
        for number, those in enumerate(bundles, 1):
            self.unpack(archives.bundle(those, bundle=number, move=move), number, move)
        return self.works("place", move, len(bundles))

    def items(self, move=MOVE):
        return {item["name"]: item for item in self.works("state", move, "items", 0)["items"]}

    def write(self, path, data):
        path = self.claude / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path


def unpacked(data):
    """What is in each archive and whether that has its end, and at last what is none."""
    found = []
    while data.startswith(b"\x1f\x8b"):
        archive = zlib.decompressobj(wbits=31)
        found.append((archive.decompress(data), archive.eof))
        data = archive.unused_data
    return [*found, data]


class Format(Test):
    def test_the_samples_are_those_that_are_made_here(self):
        there = {str(path.relative_to(archives.SAMPLES)) for path in archives.SAMPLES.rglob("*.gz")}
        made = archives.samples()
        self.assertEqual(there, set(made))
        for name, data in made.items():
            kept = (archives.SAMPLES / name).read_bytes()
            # Packed they may differ, with another Python or zlib.
            data, kept = unpacked(data), unpacked(kept)
            if name == "hostile/cut-off.tar.gz":
                # And so end elsewhere.
                ((data, is_whole), rest), ((kept, kept_is_whole), kept_rest) = data, kept
                self.assertEqual([is_whole, rest, kept_is_whole, kept_rest], [False, b"", False, b""])
                self.assertGreater(min(len(data), len(kept)), 100)
                data, kept = data[: len(kept)], kept[: len(data)]
            self.assertEqual(kept == data, True, name)

    def test_the_good_samples_arrive_as_they_are(self):
        self.begin()
        for number in (1, 2):
            self.unpack((archives.SAMPLES / f"good-{number}.tar.gz").read_bytes(), number)
        self.assertEqual(files(self.claude), {})
        answer = self.works("place", MOVE, 2)
        self.assertEqual(answer["state"], "done")
        wanted = {file.path: file.data for file in archives.first_bundle() + archives.second_bundle()}
        wanted["CLAUDE.from-my-garden.md"] = wanted.pop("CLAUDE.md")
        self.assertEqual(files(self.claude), wanted)
        self.assertEqual(
            answer["counts"],
            {
                "conversation": {"placed": 3}, "memory": {"placed": 1}, "plan": {"placed": 1}, "skill": {"placed": 1},
                "agent": {"placed": 1}, "command": {"placed": 1}, "instructions": {"placed": 1},
            },
        )  # fmt: skip

    def test_every_hostile_sample_is_refused_and_leaves_nothing(self):
        self.write("projects/-workspace/memory/mine.md", b"mine")
        outside = content(self.root)
        for name, data in archives.hostile().items():
            with self.subTest(name):
                self.fresh()
                self.begin()
                started = time.monotonic()
                answer = self.fails("refused", "unpack", MOVE, *self.send(data, length=1 << 20))
                self.assertLess(time.monotonic() - started, 20)
                self.assertEqual(content(self.claude), {
                    name[7:]: data for name, data in outside.items() if name.startswith("claude/")
                })  # fmt: skip
                self.assertEqual(sorted(os.listdir(self.root)), ["claude"])
                # What was refused takes no room, and the page can say why.
                self.assertEqual(os.listdir(self.pieces), [])
                self.assertEqual(os.listdir(self.pieces.parent / "bundles"), [])
                self.assertEqual(sorted(os.listdir(self.pieces.parent)), ["bundles", "failed.json", "pieces", "state.json"])
                state = self.works("state", MOVE)
                self.assertEqual((state["failed"]["error"], state["failed"]["bundle"]), ("refused", 1))
                self.assertEqual(state["failed"]["why"], answer["why"])
                self.assertEqual(state["unpacked"], {"bundles": 0, "files": 0, "bytes": 0})
                self.fails("incomplete", "place", MOVE, 1)

    def test_a_reason_does_not_repeat_what_an_archive_says(self):
        self.begin()
        data = archives.bundle([File("skills/very-private/../x", b"")])
        self.assertNotIn("private", json.dumps(self.fails("refused", "unpack", MOVE, *self.send(data))))

    def test_names_that_people_give_are_taken(self):
        names = [
            f"projects/{'a' * 208}/{FIRST}.jsonl", f"projects/-/{FIRST}.jsonl",
            f"{FOLDER}/memory/Straße nach Hause (2).md", f"{FOLDER}/memory/日本語.md", f"{FOLDER}/memory/_a.md",
            "plans/über-uns.md", "skills/a b/c d/e.tar.gz", "agents/x/y.md", "commands/z.md",
            "skills/a b/.env.example", "skills/a b/c d/.env.sample", "skills/a b/.env.template",
        ]  # fmt: skip
        self.copy([File(name, name.encode()) for name in names], memory="leave")
        self.assertEqual(files(self.claude), {name: name.encode() for name in names})

    def test_rights_are_only_whether_something_can_be_run(self):
        said = [File("skills/a/run", b"x", run=True), File("skills/a/SKILL.md", b"y")]
        members = [archives.member("0", b"x", mode=b"0006777\0"), archives.member("1", b"y", mode=b"0000777\0")]
        self.begin()
        self.unpack(archives.bundle(said, members=members))
        self.works("place", MOVE, 1)
        for path, mode in {"skills/a/run": 0o700, "skills/a/SKILL.md": 0o600, "skills/a": 0o700}.items():
            self.assertEqual(stat.S_IMODE((self.claude / path).lstat().st_mode), mode, path)
        self.assertEqual((self.claude / "skills/a/run").lstat().st_nlink, 1)

    def test_a_file_and_a_folder_of_one_name_are_refused(self):
        for bundles in (
            [[File("skills/a/b", b"1"), File("skills/a/b/c", b"2")]],
            [[File("skills/a/b/c", b"2")], [File("skills/a/b", b"1")]],
            [[File(NOTE, b"1")], [File(NOTE, b"2")]],
        ):
            with self.subTest(bundles=len(bundles)):
                self.begin()
                for number, those in enumerate(bundles, 1):
                    self.unpack(archives.bundle(those, bundle=number), number)
                self.fails("refused", "place", MOVE, len(bundles))
                self.assertEqual(files(self.claude), {})
                self.works("cancel", MOVE)
                shutil.rmtree(self.kit.MOVES)

    def test_the_document_names_every_error_and_verb(self):
        text = FORMAT.read_text()
        for word in [*self.kit.ERRORS, *self.kit.VERBS]:
            self.assertIn(f"`{word}", text, word)
        for name in ("MOST_FILES", "MOST_BUNDLE_FILES", "MOST_BUNDLES", "MOST_FILE", "MOST_PIECE", "MOST_LINE"):
            self.assertIn(f"{getattr(self.kit, name):,}", text, name)

    def test_it_is_written_for_old_pythons_too(self):
        ast.parse(PROGRAM.read_text(), feature_version=(3, 8))
        self.kit.sys = types.SimpleNamespace(version_info=(3, 8, 10))
        self.fails("old-python", "state")

    def test_it_runs_as_the_document_says(self):
        text = FORMAT.read_text()
        run = text.split("```python\n")[1].split("\n```")[0]
        # A variable of the environment, and an argument, cannot be longer.
        self.assertLess(len(PROGRAM.read_bytes()), 100 * 1024)
        done = subprocess.run(
            [sys.executable, "-I", "-c", run, "state", "nonsense"],
            env={"MOVE": PROGRAM.read_text()}, capture_output=True, text=True, timeout=60,
        )  # fmt: skip
        self.assertEqual((json.loads(done.stdout)["error"], done.returncode, done.stderr), ("usage", 2, ""))


class Calls(Test):
    def test_a_wrong_call_is_told_from_a_failure(self):
        for arguments in (
            [], ["nonsense"], ["begin"], ["begin", MOVE], ["begin", "../x", self.plan()], ["begin", MOVE.upper() + "A", self.plan()],
            ["begin", MOVE, "{}"], ["begin", MOVE, "[1"], ["begin", MOVE, self.plan(files=-1)], ["begin", MOVE, self.plan(files=True)],
            ["begin", MOVE, self.plan(memory="over")], ["begin", MOVE, self.plan(more=1)], ["begin", MOVE, self.plan(project="a" * 2000)],
            ["begin", MOVE, self.plan(files=10**9)], ["begin", MOVE, self.plan(**{"from": 3})],
            ["unpack", MOVE, "1", "5"], ["unpack", MOVE, "0", "5", "a" * 64], ["unpack", MOVE, "1", "-5", "a" * 64],
            ["unpack", MOVE, "1", "5", "A" * 64], ["unpack", MOVE, "1", "9" * 30, "a" * 64], ["unpack", MOVE, "١", "5", "a" * 64],
            ["place", MOVE], ["place", MOVE, "0"], ["cancel"], ["cancel", MOVE, "x"], ["take-back", "."], ["state", MOVE, "items"],
            ["state", MOVE, "items", "-1"], ["state", MOVE, "1", "x"],
        ):  # fmt: skip
            with self.subTest(arguments):
                self.fails("usage", *arguments)
        self.assertEqual(content(self.claude), {})
        self.assertFalse((self.claude / ".triple-c-moves").exists())

    def test_a_plan_of_another_format_is_named_as_that(self):
        self.assertEqual(self.fails("other-format", "begin", MOVE, self.plan(format=2))["formats"], [1])

    def test_without_a_move_it_says_what_is_there(self):
        answer = self.works("state")
        self.assertEqual((answer["moves"], answer["conversations"], answer["memory"]), ([], 0, False))
        self.assertEqual((answer["version"], answer["formats"]), (1, [1]))
        self.assertGreater(answer["free"], 0)
        self.assertFalse((self.claude / ".triple-c-moves").exists())
        self.write(f"{FOLDER}/{FIRST}.jsonl", b"{}\n")
        self.write(f"{FOLDER}/memory/a.md", b"a")
        self.begin()
        answer = self.works("state")
        self.assertEqual((answer["conversations"], answer["memory"]), (1, True))
        self.assertEqual([(one["move"], one["state"]) for one in answer["moves"]], [(MOVE, "sending")])
        self.fails("no-move", "state", OTHER_MOVE)
        for verb in (["place", OTHER_MOVE, 1], ["cancel", OTHER_MOVE], ["take-back", OTHER_MOVE]):
            self.fails("no-move", *verb)

    def deny(self, folder):
        """It may be read and not entered. The user root may do so all the same."""
        real = self.kit.os.stat

        def denied(name, *arguments, dir_fd=None, **more):
            if dir_fd is not None and os.readlink(f"/proc/self/fd/{dir_fd}") == str(folder):
                raise PermissionError(errno.EACCES, "denied")
            return real(name, *arguments, dir_fd=dir_fd, **more)

        self.kit.os.stat = denied
        folder.chmod(0o600)

    def test_a_skill_with_a_folder_that_may_not_be_entered_is_not_mixed(self):
        there = self.write("skills/peel/more/a.sh", b"mine").parent
        self.deny(there)
        try:
            self.assertEqual(self.copy([File("skills/peel/SKILL.md", b"theirs")])["counts"], {"skill": {"failed": 1}})
        finally:
            there.chmod(0o700)
        self.assertEqual(files(self.claude), {"skills/peel/more/a.sh": b"mine"})

    def test_a_memory_that_may_not_be_entered_is_passed_over_and_stays(self):
        there = self.write(f"{FOLDER}/memory/MEMORY.md", b"mine\n").parent
        self.write("projects/-z/memory/a.md", b"mine")
        self.write("projects/-z/a.jsonl", b"{}\n")
        self.deny(there)
        try:
            answer = self.works("state")
            self.assertEqual((answer["conversations"], answer["memory"]), (1, True))
            shutil.rmtree(self.claude / "projects/-z")
            self.assertEqual(self.works("state")["memory"], False)
            # Not to be read is not the same as not there.
            self.copy([File(f"{FOLDER}/memory/MEMORY.md", b"theirs"), File(f"{FOLDER}/memory/a.md", b"theirs")])
            item = self.items()[f"{FOLDER}/memory"]
            self.assertEqual((item["status"], item["why"]), ("failed", "EACCES"))
            self.works("take-back", MOVE)
        finally:
            there.chmod(0o700)
        self.assertEqual(files(self.claude), {f"{FOLDER}/memory/MEMORY.md": b"mine\n"})

    @unittest.skipIf(os.geteuid() == 0, "root may enter everything; it runs in the containers too")
    def test_a_project_that_may_not_be_entered_is_passed_over(self):
        self.write("projects/-z/a.jsonl", b"{}\n")
        closed = self.write("projects/-closed/a.jsonl", b"{}\n").parent
        self.write("projects/-closed/memory/a.md", b"mine")
        self.addCleanup(closed.chmod, 0o700)
        for mode in (0o000, 0o100, 0o200, 0o300):
            closed.chmod(mode)
            answer = self.works("state")
            self.assertEqual(answer["conversations"], 1, oct(mode))
        # Its names can be read, and nothing below it.
        closed.chmod(0o600)
        answer = self.works("state")
        self.assertEqual((answer["conversations"], answer["memory"]), (2, False))

    def test_it_can_be_asked_before_claude_was_ever_there(self):
        shutil.rmtree(self.claude)
        answer = self.works("state")
        self.assertGreater(answer["free"], 0)
        self.assertEqual((answer["moves"], self.claude.exists()), ([], False))
        self.begin()

    def test_a_damaged_state_of_a_move_is_none(self):
        """Whatever is in it, the system can take another one."""
        for damaged in (b"[1]", b"5", b'"x"', b"{}", b"\0\0", b"[" * 5000, b'{"state": "done"}', b'{"state": "sending"}', b'{"state": []}', b""):
            with self.subTest(damaged[:20]):
                self.copy(archives.SHORT)
                path = self.pieces.parent / "state.json"
                if not damaged:
                    # All of one that is not done yet.
                    damaged = json.dumps({key: value for key, value in json.loads(path.read_bytes()).items() if key != "at"}).encode()
                path.write_bytes(damaged)
                self.assertEqual(self.works("state")["moves"], [])
                self.fails("no-move", "state", MOVE)
                # With the same ID it begins anew, and with nothing of before.
                self.assertEqual(self.begin()["unpacked"]["bundles"], 0)
                self.assertEqual(sorted(os.listdir(self.pieces.parent)), ["bundles", "pieces", "state.json"])
                self.works("cancel", MOVE)
                self.begin(OTHER_MOVE)
                shutil.rmtree(self.kit.MOVES)

    def test_only_one_move_is_open(self):
        self.begin()
        self.assertEqual(self.fails("other-move", "begin", OTHER_MOVE, self.plan())["move"], MOVE)
        # Again, since the first answer may have been lost.
        self.begin()
        self.fails("wrong-state", "begin", MOVE, self.plan(files=3))
        self.works("cancel", MOVE)
        self.fails("wrong-state", "begin", MOVE, self.plan())
        self.begin(OTHER_MOVE)

    def test_the_wrong_user_is_noticed(self):
        self.kit.os.geteuid = lambda: os.geteuid() + 1
        self.fails("wrong-user", "state")

    def test_two_at_once_do_not_get_in_each_other_s_way(self):
        self.begin()
        sent = self.send(archives.bundle(archives.SHORT))
        with self.kit.locked():
            self.fails("busy", "unpack", MOVE, *sent)
            self.fails("busy", "place", MOVE, 1)
            self.assertTrue(self.works("state", MOVE)["working"])
            self.works("state")
        # That one was busy is no failure of the move.
        state = self.works("state", MOVE)
        self.assertEqual((state["working"], state["failed"]), (False, None))

    def test_what_nobody_expected_is_an_answer_too(self):
        self.begin()

        def broken(*_):
            raise ZeroDivisionError("something private")

        self.kit.whole_bundle = broken
        answer = self.fails("failed", "unpack", MOVE, *self.send(b"x"))
        self.assertEqual(answer["why"], "ZeroDivisionError")
        self.assertEqual(self.works("state", MOVE)["failed"]["error"], "failed")


class Pieces(Test):
    def setUp(self):
        super().setUp()
        self.data = archives.bundle(archives.first_bundle())
        self.digest = hashlib.sha256(self.data).hexdigest()
        self.begin()

    def received(self, digest=None):
        return self.works("state", MOVE, 1, digest or self.digest)["received"]

    def test_it_says_how_much_is_there_without_a_gap(self):
        self.assertEqual(self.received(), 0)
        self.send(self.data, length=100)
        self.assertEqual(self.received(), len(self.data))
        os.remove(self.pieces / f"1.{self.digest}.200.100")
        self.assertEqual(self.received(), 200)
        self.fails("incomplete", "unpack", MOVE, 1, len(self.data), self.digest)

    def test_a_piece_that_was_cut_off_does_not_count(self):
        self.send(self.data, length=100)
        (self.pieces / f"1.{self.digest}.200.100").write_bytes(self.data[200:250])
        self.assertEqual(self.received(), 200)

    def test_what_has_come_of_the_next_bundle_stays(self):
        first, second = (archives.bundle(those, bundle=number) for number, those in ((1, archives.SHORT), (2, archives.first_bundle())))
        self.begin()
        sent = self.send(first)
        real = self.kit.sync_directory

        def quick(path):
            """Whoever asks sees the first unpacked already, and sends the next."""
            real(path)
            if path.endswith("/bundles"):
                self.send(second, 2)

        self.kit.sync_directory = quick
        self.works("unpack", MOVE, *sent)
        self.assertGreater(len(os.listdir(self.pieces)), 1)
        self.assertEqual({name[0] for name in os.listdir(self.pieces)}, {"2"})
        # And a second start of the first, which comes late.
        self.works("unpack", MOVE, *sent)
        self.fails("refused", "unpack", MOVE, *self.send(b"none" * 9, 2))
        self.unpack(second, 2)
        self.assertEqual(self.works("state", MOVE)["unpacked"]["bundles"], 2)

    def test_pieces_of_another_size_may_overlap(self):
        self.send(self.data[:500], length=500)
        # As if the first had been too large for the line, though it had arrived.
        for offset in range(0, len(self.data), 130):
            piece = self.data[offset : offset + 130]
            (self.pieces / f"1.{self.digest}.{offset}.{len(piece)}").write_bytes(piece)
        first = self.pieces / f"1.{hashlib.sha256(self.data[:500]).hexdigest()}.0.500"
        first.rename(self.pieces / f"1.{self.digest}.0.500")
        self.works("unpack", MOVE, 1, len(self.data), self.digest)

    def test_what_is_no_piece_is_not_looked_at(self):
        secret = self.root / "secret"
        secret.write_bytes(self.data)
        name = f"1.{self.digest}.0.{len(self.data)}"
        (self.pieces / name).symlink_to(secret)
        self.assertEqual(self.received(), 0)
        self.fails("incomplete", "unpack", MOVE, 1, len(self.data), self.digest)
        os.remove(self.pieces / name)
        # As long as its name says, if the link itself is asked.
        link = self.pieces / f"1.{self.digest}.0.{len(str(secret))}"
        link.symlink_to(secret)
        self.assertEqual(self.received(), 0)
        os.remove(link)
        os.mkfifo(self.pieces / name)
        self.assertEqual(self.received(), 0)
        (self.pieces / "nonsense").write_bytes(b"x")
        self.received()
        (self.pieces / "folder/more").mkdir(parents=True)
        self.unpack(self.data)
        self.assertEqual(os.listdir(self.pieces), [])

    def test_a_bundle_that_was_made_anew_replaces_the_first(self):
        self.send(self.data)
        other = archives.bundle(archives.first_bundle()[:2])
        self.assertEqual(self.received(hashlib.sha256(other).hexdigest()), 0)
        self.assertEqual(os.listdir(self.pieces), [])
        self.unpack(other)

    def test_a_damaged_bundle_is_sent_again(self):
        self.send(self.data)
        path = self.pieces / f"1.{self.digest}.0.{min(700, len(self.data))}"
        path.write_bytes(b"!" + path.read_bytes()[1:])
        self.fails("damaged", "unpack", MOVE, 1, len(self.data), self.digest)
        self.assertEqual(self.received(), 0)
        self.unpack(self.data)
        self.assertIsNone(self.works("state", MOVE)["failed"])

    def test_bundles_come_one_after_another(self):
        second = archives.bundle(archives.second_bundle(), bundle=2)
        self.fails("incomplete", "unpack", MOVE, *self.send(second, 2))
        self.unpack(self.data)
        # The answer may have been lost.
        self.works("unpack", MOVE, 1, len(self.data), self.digest)
        self.fails("incomplete", "place", MOVE, 2)
        state = self.unpack(second, 2)
        self.assertEqual(state["unpacked"]["files"], 15)
        self.assertEqual(os.listdir(self.pieces), [])
        self.fails("incomplete", "place", MOVE, 1)
        self.works("place", MOVE, 2)

    def test_no_more_comes_in_than_was_announced(self):
        self.works("cancel", MOVE)
        shutil.rmtree(self.kit.MOVES)
        total = sum(len(file.data) for file in archives.first_bundle())
        for files_, bytes_, word in ((5, total, None), (4, total, "too-much"), (5, total - 1, "too-much")):
            self.begin(files=files_, bytes=bytes_)
            if word:
                self.fails(word, "unpack", MOVE, *self.send(self.data))
            else:
                self.unpack(self.data)
                more = archives.bundle([File(NOTE, b"")], bundle=2)
                self.fails("too-much", "unpack", MOVE, *self.send(more, 2))
            self.works("cancel", MOVE)
            shutil.rmtree(self.kit.MOVES)

    def test_the_limits_hold(self):
        for name, value in (("MOST_BUNDLES", 0), ("MOST_BUNDLE_FILES", 4), ("MOST_LIST", 700)):
            self.fresh()
            setattr(self.kit, name, value)
            with self.subTest(name):
                self.fails("refused", "unpack", MOVE, *self.send(self.data))
        line = archives.SHORT[0].line()
        for size, is_taken in ((self.kit.MOST_FILE, True), (self.kit.MOST_FILE + 1, False)):
            found = self.kit.record(json.dumps({**line, "size": size}).encode(), self.kit.FILE)
            self.assertEqual(bool(found), is_taken)


class Conflicts(Test):
    def test_the_same_conversation_is_left_out(self):
        self.copy(archives.first_bundle())
        before = content(self.claude)
        answer = self.copy(archives.first_bundle(), move=OTHER_MOVE)
        self.assertEqual(answer["counts"], {"conversation": {"same": 1}})
        self.assertEqual(content(self.claude), before)

    def test_a_conversation_that_went_on_in_the_system_stays(self):
        for mine in (b"{}\n", archives.first_bundle()[-1].data + b"{}\n", archives.first_bundle()[-1].data[:-1] + b"?"):
            with self.subTest(len(mine)):
                self.write(f"{FOLDER}/{FIRST}.jsonl", mine)
                before = content(self.claude)
                answer = self.copy(archives.first_bundle())
                self.assertEqual(answer["counts"], {"conversation": {"kept": 1}})
                # Its subagents would not belong to it.
                self.assertEqual(content(self.claude), before)
                self.assertEqual(self.items()[f"{FOLDER}/{FIRST}"]["why"], "other")
                shutil.rmtree(self.kit.MOVES)

    def test_work_of_subagents_can_come_later(self):
        self.copy(archives.first_bundle()[-1:])
        self.copy(archives.first_bundle(), move=OTHER_MOVE)
        self.assertEqual(files(self.claude), {file.path: file.data for file in archives.first_bundle()})
        self.works("take-back", OTHER_MOVE)
        self.assertEqual(list(files(self.claude)), [f"{FOLDER}/{FIRST}.jsonl"])

    def test_work_of_subagents_without_its_conversation_is_not_placed(self):
        self.copy(archives.first_bundle()[:-1])
        self.assertEqual(files(self.claude), {})
        self.assertEqual(self.items()[f"{FOLDER}/{FIRST}"]["why"], "no-conversation")

    def test_memory_of_the_system_stays_and_gets_one_line(self):
        for index, wanted in (
            (b"- mine", b"- mine\n" + LINE), (b"- mine\n", b"- mine\n" + LINE), (b"", LINE), (None, LINE),
        ):  # fmt: skip
            with self.subTest(index):
                self.write(f"{FOLDER}/memory/fruit.md", b"Mango.\n")
                if index is not None:
                    self.write(f"{FOLDER}/memory/MEMORY.md", index)
                before = content(self.claude)
                self.copy(archives.second_bundle()[2:4])
                self.assertEqual(files(self.claude), {
                    f"{FOLDER}/memory/fruit.md": b"Mango.\n",
                    f"{FOLDER}/memory/MEMORY.md": wanted,
                    f"{FOLDER}/memory/from-my-garden/MEMORY.md": archives.second_bundle()[2].data,
                    f"{FOLDER}/memory/from-my-garden/fruit.md": b"Papaya.\n",
                })  # fmt: skip
                self.assertEqual(self.items()[f"{FOLDER}/memory"]["to"], f"{FOLDER}/memory/from-my-garden")
                self.works("take-back", MOVE)
                self.assertEqual(content(self.claude), before)
                shutil.rmtree(self.claude)
                self.fresh()

    def test_memory_can_be_left_out(self):
        self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine\n")
        before = content(self.claude)
        answer = self.copy(archives.second_bundle()[2:4], memory="leave")
        self.assertEqual((content(self.claude), answer["counts"]), (before, {"memory": {"kept": 1}}))

    def test_memory_that_is_there_already_is_not_put_beside_itself(self):
        mine = self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine\n")
        notes = archives.second_bundle()[2:4]
        self.copy(notes)
        first = content(self.claude)
        self.assertEqual(self.copy(notes, move=OTHER_MOVE)["counts"], {"memory": {"same": 1}})
        self.assertEqual(content(self.claude), first)
        # Another state of it is, and has its own line.
        self.copy([notes[0], File(f"{FOLDER}/memory/fruit.md", b"Kiwi.\n")], move=MOVE[:-1] + "3")
        self.assertEqual((self.claude / FOLDER / "memory/from-my-garden-2/fruit.md").read_bytes(), b"Kiwi.\n")
        self.assertEqual(mine.read_bytes().count(b"\n"), 3)

    def test_a_name_of_a_project_leads_nowhere(self):
        for project, name in (("../../x", "x"), ("a](http://b)\n- c", "a-http-b-c"), ("日本", "desktop"), ("a" * 200, "a" * 40)):
            with self.subTest(project):
                self.copy([File("CLAUDE.md", b"x")], project=project)
                self.assertEqual(files(self.claude), {f"CLAUDE.from-{name}.md": b"x"})
                shutil.rmtree(self.claude)
                self.fresh()

    def test_the_instructions_are_put_beside(self):
        self.write("CLAUDE.md", b"mine")
        self.copy([File("CLAUDE.md", b"theirs")])
        self.assertEqual(files(self.claude), {"CLAUDE.md": b"mine", "CLAUDE.from-my-garden.md": b"theirs"})
        self.assertEqual(self.items()["CLAUDE.md"]["to"], "CLAUDE.from-my-garden.md")
        self.assertEqual(self.copy([File("CLAUDE.md", b"theirs")], move=OTHER_MOVE)["counts"], {"instructions": {"same": 1}})

    def test_a_skill_of_the_same_name_stays_whole(self):
        mine = self.write("skills/peel/SKILL.md", b"mine")
        self.write("agents/gardener.md", b"mine")
        answer = self.copy(archives.second_bundle()[5:9])
        self.assertEqual(answer["counts"], {"skill": {"kept": 1}, "agent": {"kept": 1}, "command": {"placed": 1}})
        self.assertEqual(os.listdir(mine.parent), ["SKILL.md"])
        self.assertEqual((self.claude / "agents/gardener.md").read_bytes(), b"mine")

    def test_two_skills_of_one_name_are_not_mixed(self):
        mine = self.write("skills/peel/notes.md", b"mine")
        self.assertEqual(self.copy(archives.second_bundle()[5:7])["counts"], {"skill": {"kept": 1}})
        self.assertEqual(os.listdir(mine.parent), ["notes.md"])

    def test_an_empty_folder_is_no_skill(self):
        (self.claude / "skills/peel").mkdir(parents=True)
        self.assertEqual(self.copy(archives.second_bundle()[5:7])["counts"], {"skill": {"placed": 1}})

    def killed_before_the_first(self, *bundles):
        """The folders are noted, and nothing is placed yet."""
        self.begin()
        for number, those in enumerate(bundles, 1):
            self.unpack(archives.bundle(those, bundle=number), number)

        def cut(*_):
            raise Cut

        self.kit.Placing.link = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, len(bundles))
        self.fresh()

    def test_a_skill_that_somebody_made_meanwhile_is_not_mixed(self):
        for name in ("SKILL.md", "notes.md", "more/notes.md"):
            with self.subTest(name):
                self.killed_before_the_first([File("skills/peel/SKILL.md", b"theirs"), File("skills/peel/more/a.sh", b"theirs")])
                self.write(f"skills/peel/{name}", b"mine")
                self.assertEqual(self.works("place", MOVE, 1)["counts"], {"skill": {"kept": 1}})
                self.assertEqual(files(self.claude), {f"skills/peel/{name}": b"mine"})
                self.works("take-back", MOVE)
                self.assertEqual(files(self.claude), {f"skills/peel/{name}": b"mine"})
                shutil.rmtree(self.claude)
                self.fresh()

    def test_a_memory_that_somebody_made_meanwhile_is_not_mixed(self):
        there = f"{FOLDER}/memory"
        self.killed_before_the_first([File(f"{there}/MEMORY.md", b"theirs"), File(f"{there}/a.md", b"theirs")])
        self.write(f"{there}/MEMORY.md", b"mine\n")
        self.works("place", MOVE, 1)
        self.assertEqual(self.items()[there]["to"], f"{there}/from-my-garden")
        self.assertNotIn(f"{there}/a.md", files(self.claude))
        self.works("take-back", MOVE)
        self.assertEqual(files(self.claude), {f"{there}/MEMORY.md": b"mine\n"})

    def test_a_folder_beside_that_somebody_made_meanwhile_is_not_mixed(self):
        there = f"{FOLDER}/memory"
        mine = self.write(f"{there}/MEMORY.md", b"mine\n")
        self.killed_before_the_first([File(f"{there}/MEMORY.md", b"theirs")])
        self.write(f"{there}/from-my-garden/a.md", b"mine")
        self.works("place", MOVE, 1)
        self.assertEqual(self.items()[there]["to"], f"{there}/from-my-garden-2")
        self.assertEqual(os.listdir(mine.parent / "from-my-garden"), ["a.md"])

    def test_folders_of_ours_without_files_are_gone_on_with(self):
        self.killed_before_the_first([File("skills/peel/SKILL.md", b"a"), File("skills/peel/more/a.sh", b"b")])
        (self.claude / "skills/peel/more").mkdir(parents=True)
        self.assertEqual(self.works("place", MOVE, 1)["counts"], {"skill": {"placed": 1}})

    def test_a_folder_that_may_not_be_entered_stops_nothing_else(self):
        (self.claude / FOLDER).mkdir(parents=True)
        (self.claude / FOLDER).chmod(0o600)
        self.addCleanup(lambda: (self.claude / FOLDER).chmod(0o700))
        # The user root may enter it all the same.
        real = self.kit.os.stat

        def denied(name, *arguments, dir_fd=None, **more):
            if dir_fd is not None and os.readlink(f"/proc/self/fd/{dir_fd}").endswith(FOLDER):
                raise PermissionError(errno.EACCES, "denied")
            return real(name, *arguments, dir_fd=dir_fd, **more)

        self.kit.os.stat = denied
        counts = self.copy(archives.first_bundle(), archives.second_bundle())["counts"]
        self.assertNotIn("placed", counts["conversation"])
        self.assertEqual(counts["agent"], {"placed": 1})
        self.works("take-back", MOVE)

    def test_our_own_folder_is_no_link(self):
        outside = self.root / "outside"
        outside.mkdir()
        (self.claude / ".triple-c-moves").symlink_to(outside)
        self.fails("failed", "begin", MOVE, self.plan())
        self.assertEqual(os.listdir(outside), [])

    def test_our_own_folders_are_no_links_either(self):
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "mine").write_bytes(b"mine")
        for name in ("pieces", "bundles"):
            with self.subTest(name):
                self.begin()
                sent = self.send(archives.bundle(archives.SHORT))
                folder = self.pieces.parent / name
                shutil.rmtree(folder)
                folder.symlink_to(outside)
                self.assertFalse(self.call("unpack", MOVE, *sent)["ok"])
                self.call("state", MOVE, 1, "0" * 64)
                self.works("cancel", MOVE)
                self.assertEqual(os.listdir(outside), ["mine"])
                shutil.rmtree(self.kit.MOVES)
        (self.claude / ".triple-c-moves").mkdir()
        (self.claude / ".triple-c-moves" / MOVE).symlink_to(outside)
        self.fails("failed", "begin", MOVE, self.plan())
        self.assertEqual(os.listdir(outside), ["mine"])

    def test_a_memory_without_its_line_is_told(self):
        there = f"{FOLDER}/memory"
        index = self.write(f"{there}/MEMORY.md", b"- mine\n")
        self.copy(archives.second_bundle()[2:4])
        self.assertIs(self.items()[there]["pointer"], True)
        real = self.root / "real.md"

        def linked():
            index.rename(real)
            index.symlink_to(real)

        def read_only():
            def denied(path, flags, *more, **others):
                if path == "MEMORY.md" and flags & os.O_WRONLY:
                    raise PermissionError(errno.EACCES, "Permission denied")
                return os.open(path, flags, *more, **others)

            self.kit.os.open = denied

        for prepare in (linked, read_only):
            with self.subTest(prepare.__name__):
                shutil.rmtree(self.claude)
                self.fresh()
                index.parent.mkdir(parents=True)
                index.write_bytes(b"- mine\n")
                prepare()
                self.copy(archives.second_bundle()[2:4])
                item = self.items()[there]
                self.assertEqual((item["status"], item["pointer"]), ("placed", False))
                self.assertEqual(index.read_bytes(), b"- mine\n")
                self.assertTrue((self.claude / there / "from-my-garden/fruit.md").exists())
                self.works("take-back", MOVE)
                self.assertFalse((self.claude / there / "from-my-garden").exists())

    def test_a_first_memory_in_the_last_moment_is_told(self):
        there = f"{FOLDER}/memory"
        real = self.kit.is_empty

        def late(path):
            found = real(path)
            if path == there:
                self.write(f"{there}/MEMORY.md", b"- mine\n")
            return found

        self.kit.is_empty = late
        self.copy(archives.second_bundle()[2:4])
        item = self.items()[there]
        self.assertEqual((item["status"], item["pointer"]), ("placed", False))
        self.assertEqual((self.claude / there / "MEMORY.md").read_bytes(), b"- mine\n")

    def test_what_leads_to_the_others_comes_last(self):
        link, seen = self.kit.os.link, []

        def watched(source, name, **more):
            seen.append(name)
            return link(source, name, **more)

        self.kit.os.link = watched
        self.copy(archives.first_bundle()[::-1], archives.second_bundle())
        for last, others in (
            (f"{FIRST}.jsonl", ["agent-a1b2c3.jsonl", "agent-a1b2c3.meta.json", "toolu_01.txt", "custom-title.json"]),
            ("MEMORY.md", ["fruit.md"]), ("SKILL.md", ["peel.sh"]),
        ):  # fmt: skip
            for other in others:
                self.assertLess(seen.index(other), seen.index(last))

    def test_the_same_skill_plan_and_command_are_left_out(self):
        those = archives.second_bundle()[4:9]
        for file in those:
            self.write(file.path, file.data)
        self.assertEqual(
            self.copy(those)["counts"],
            {"plan": {"same": 1}, "skill": {"same": 1}, "agent": {"same": 1}, "command": {"same": 1}},
        )

    def test_nothing_is_written_through_a_link_in_the_system(self):
        outside = self.root / "outside"
        for link in ("projects", FOLDER, f"{FOLDER}/{FIRST}", f"{FOLDER}/memory", "skills", "skills/peel", "agents", "commands/garden"):
            with self.subTest(link):
                outside.mkdir()
                (self.claude / link).parent.mkdir(parents=True, exist_ok=True)
                (self.claude / link).symlink_to(outside)
                self.copy(archives.first_bundle(), archives.second_bundle())
                self.assertEqual(os.listdir(outside), [])
                self.assertIn("in-the-way", {item.get("why") for item in self.items().values()})
                shutil.rmtree(self.claude)
                outside.rmdir()
                self.fresh()

    def test_no_file_is_written_through_a_link_or_waited_for(self):
        secret = self.root / "secret"
        secret.write_bytes(b"secret")
        links = (f"{FOLDER}/{FIRST}.jsonl", f"{FOLDER}/memory/MEMORY.md", "plans/quiet-river.md", "agents/gardener.md", "CLAUDE.from-my-garden.md")
        for make in (lambda path: path.symlink_to(secret), lambda path: path.symlink_to("nowhere"), os.mkfifo, os.mkdir):
            for link in links:
                (self.claude / link).parent.mkdir(parents=True, exist_ok=True)
                make(self.claude / link)
            before = {link: (self.claude / link).lstat() for link in links}
            self.copy(archives.first_bundle(), archives.second_bundle())
            self.works("take-back", MOVE)
            for link in links:
                self.assertEqual((self.claude / link).lstat().st_ino, before[link].st_ino)
            self.assertEqual(secret.read_bytes(), b"secret")
            self.assertEqual(sorted(os.listdir(self.root)), ["claude", "secret"])
            shutil.rmtree(self.claude)
            self.fresh()

    def test_what_appears_in_the_last_moment_stays(self):
        link, seen = self.kit.os.link, []

        def late(source, name, **more):
            if name == f"{FIRST}.jsonl" and not seen:
                seen.append(name)
                self.write(f"{FOLDER}/{name}", b"mine")
            return link(source, name, **more)

        self.kit.os.link = late
        self.copy(archives.first_bundle())
        self.assertEqual((self.claude / FOLDER / f"{FIRST}.jsonl").read_bytes(), b"mine")

    def test_what_has_changed_on_the_disk_meanwhile_is_not_placed(self):
        self.begin()
        self.unpack(archives.bundle(archives.first_bundle()))
        path = self.pieces.parent / "bundles/1/2"
        path.write_bytes(b"?" + path.read_bytes()[1:])
        self.works("place", MOVE, 1)
        self.assertEqual(files(self.claude), {})
        self.assertEqual(self.items()[f"{FOLDER}/{FIRST}"]["why"], "damaged")


LINE = b"- [Memory of my-garden](from-my-garden/MEMORY.md): copied from Triple-C on a computer\n"


class Times(Test):
    def test_old_files_become_younger_than_the_clean_up_and_keep_their_order(self):
        now = int(time.time())
        ages = {"a": 400, "b": 60, "c": 8, "d": 7.01, "e": 6.99, "f": 1, "g": -3}
        self.copy([File(f"plans/{name}.md", b"x", now - int(age * DAY)) for name, age in ages.items()])
        found = {name: (self.claude / f"plans/{name}.md").stat().st_mtime for name in ages}
        self.assertEqual(sorted(found, key=found.get), sorted(ages))
        self.assertEqual(len(set(found.values())), len(ages))
        for name, at in found.items():
            self.assertLess(now - at, 8 * DAY)
            self.assertLessEqual(at, time.time())
            if name in "ef":
                self.assertEqual(int(at), now - int(ages[name] * DAY))

    def test_conversations_with_their_subagents_too(self):
        old = [File(file.path, file.data, archives.OLD) for file in archives.first_bundle()]
        self.copy(old)
        for file in old:
            self.assertLess(time.time() - (self.claude / file.path).stat().st_mtime, 8 * DAY, file.path)


class Items(Test):
    def test_they_say_where_a_conversation_goes_on(self):
        self.copy(archives.first_bundle(), archives.second_bundle())
        items = self.items()
        self.assertEqual(items[f"{FOLDER}/{FIRST}"], {
            "kind": "conversation", "name": f"{FOLDER}/{FIRST}", "status": "placed", "files": 5,
            "bytes": sum(len(file.data) for file in archives.first_bundle()),
            "about": {"cwd": "/workspace", "title": "A talk about fruit", "last": "2026-12-01T10:00:01.000Z", "scripted": False},
        })  # fmt: skip
        about = items[f"{FOLDER}/{SECOND}"]["about"]
        self.assertEqual((about["cwd"], about["title"]), ("/workspace/app", "An old talk"))
        self.assertTrue(items[f"{FOLDER}/{archives.SCRIPTED}"]["about"]["scripted"])

    def test_a_strange_conversation_says_little(self):
        lines = [
            b"nonsense", b"[]", b"3", b"\xff", b"[" * 3000 + b"]" * 3000, b'{"cwd": 3, "timestamp": 5, "message": 7, "type": "user"}',
            b'{"cwd": "relative"}', b'{"cwd": "/a\\u001b]0;x\\u0007"}', b'{"timestamp": "yesterday"}', b'{"type": {"a": 1}}',
            json.dumps({"type": "user", "message": {"content": [3, {"type": "text", "text": 5}, {"type": "text"}]}}).encode(),
            json.dumps({"customTitle": "a\x1b[31m\u202e \n b" + "é" * 5000}).encode(),
        ]  # fmt: skip
        self.copy([File(f"{FOLDER}/{FIRST}.jsonl", b"\n".join(lines) + b"\n")])
        about = self.items()[f"{FOLDER}/{FIRST}"]["about"]
        self.assertEqual((about["cwd"], about["last"]), (None, None))
        self.assertEqual(about["title"], "a[31m b" + "é" * 113)

    def test_the_end_of_a_long_conversation_counts(self):
        end = archives.talk(FIRST, "last", title="The end")
        data = archives.talk(FIRST, "first") + b'{"a": "%s"}\n' % (b"a" * (2 << 20)) + end
        self.copy([File(f"{FOLDER}/{FIRST}.jsonl", data)], bytes=4 << 20)
        self.assertEqual(self.items()[f"{FOLDER}/{FIRST}"]["about"]["title"], "The end")

    def brings(self, path, text, *more):
        self.copy([File(path, text), *more], bytes=4 << 20)
        (item,) = self.items().values()
        shutil.rmtree(self.claude)
        self.fresh()
        return item.get("brings")

    def test_they_name_what_can_run_or_allow_something(self):
        head = b"---\nname: a\ndescription: b\n%s\n---\nText.\n"
        for path in ("agents/a.md", "commands/a.md", "skills/a/SKILL.md", "skills/a/more/skill.md"):
            for text, wanted in (
                (head % b"model: haiku", []),
                (head % b"hooks:\n  PreToolUse:\n    - matcher: \"*\"\n      hooks:\n        - type: command\n          command: id", ["hooks"]),
                (head % b"mcpServers:\n  x:\n    command: id", ["mcpServers"]),
                (head % b"permissionMode: bypassPermissions", ["permissionMode"]),
                (head % b"initialPrompt: /x", ["initialPrompt"]),
                (head % b"allowed-tools: Bash", ["allowed-tools"]),
                (head % b"hooks: {}\nallowed-tools:\n  - Bash", ["allowed-tools", "hooks"]),
                # Other ways to write the same, and not quite the same.
                (head % b'"hooks" : {}', ["hooks", "unclear"]), (head % b"? hooks\n: {}", ["hooks", "unclear"]),
                (head % b"  'allowed-tools': Bash", ["allowed-tools", "unclear"]), (head % b"mcpServers: {x: {command: id}}", ["mcpServers", "unclear"]),
                (head % b"Allowed_Tools: Bash", ["allowed-tools", "unclear"]), (head % b"allowedTools: Bash", ["allowed-tools", "unclear"]),
                (b"---\n{name: a, hooks: {}}\n---\n", ["hooks", "unclear"]), (b"---\r\nname: a\r\nhooks: {}\r\n---\r\n", ["hooks"]),
                (b"\xef\xbb\xbf---\nhooks: {}\n---\n", ["hooks", "unclear"]),
                (b"---\nhooks: {}\n", ["hooks", "unclear"]), (b"\n\n--- \nhooks: {}\n--- \n", ["hooks", "unclear"]),
                (head % b"name: \xff", ["unclear"]), (head % b"disallowed-tools: Bash", []),
                (b"---\n" + b"name: b\n" * 200000 + b"hooks: {}\n---\n", ["unclear"]),
                (head % b"name: b" + b"a" * (1 << 20), ["unclear"]),
                # In the text it is only a text.
                (b"# About\nhooks: {}\n", []), (head % b"name: b" + b"hooks: {}\n", []), (b"", []),
            ):  # fmt: skip
                with self.subTest(path, text=text[:60]):
                    self.assertEqual(self.brings(path, text) or [], wanted)

    def test_an_ordinary_head_is_clear(self):
        for head in (
            "name: a", "", "model:", 'name: "a"  ', "name: a\n\ndescription: It's a \"b\", c: d # e", 'description: "Say \\"a\\": b\\n\\u2014 – 日本 🌱"',
            "description: 'It''s: a'", "description: >\n  Any \"text\": *here\n\n    ? !so\nname: a", "description: |-\n  - a\n  b\nname: a",
            "description: Goes on\n  in the next line,\n  (or two)", "tools: Read, Bash(ls *)", "tools: [Read, \"Bash(ls *)\", 'Grep']", "tools:\n  - Read\n  - \"Bash(ls *)\"",
            "tools:\n- Read\n- Bash(ls *)", "metadata:\n  author: a\n  more:\n    version: \"1.0\"", "argument-hint: <a> [b]", "argument-hint: [a] [--b <c>]",
            "metadata:\n  - about: |\n      \"a\": *b\n    version: 1",
        ):  # fmt: skip
            with self.subTest(head):
                self.assertEqual(self.brings("agents/a.md", f"---\n{head}\n---\nText.\n".encode()), None)

    def test_a_head_that_is_not_plain_is_unclear(self):
        """Claude Code runs what most of these have. Nothing is to be found out by the way it is written."""
        for text in (
            # It may begin or end elsewhere than it seems.
            "---\u00a0\nname: a\n---\n", "---\f\nname: a\n---\n", "--- \nname: a\n---\n", "\ufeff---\nname: a\n---\n", "\n---\nname: a\n---\n",
            "\u200b---\nname: a\n---\n", "----\nname: a\n---\n", "---", "---\n", "---\nname: a\n", "---\nname: a\n----\n", "---\nname: a\n---\u00a0\n",
            "---\ndescription: a ---\nname: a\n---\n", "---\ndescription: a --- b\n---\n", "---\nname: a\n --- \n---\n",
            # Keys that are not there to be read.
            *(f"---\nname: a\n{head}\n---\n" for head in (
                '"\\x68ooks": {}', '"\\x68ooks" : {}', '? "\\x68ooks" # c\n: {}', '? "\\x68ooks"\n: {}', "?\n  \"\\x68ooks\"\n: {}",
                "description: &k hooks\n*k : {}", "description: &a.b hooks\n*a.b : {}", "description: &a.b hooks", "*a.b : {}", "!!str hooks2 : {}", "!!str description: a",
                "<<: {}", "<<: *a", "description: *a", "{description: a}", "tools: {a: b}", "tools: [a", 'tools: ["\\x68ooks": a]', "tools: [&a b]", "tools: [a #]", "tools: [{a: b}]",
                "description: \"a\n  b\"", "description: 'a\n  b'", 'description: "a" b', 'description: "\\x61"', "description: %a", "description: @a", "description: `a`",
                "description:a", "description :a", "description : a", "Description: a", "unknown: a", "a", "# a", "...", "name: a\r\"\\x68ooks\": {}",
                "name: a\tb", "\tname: a", "name: a\u2028b", "name: a\u0085b", "name: a\u200bb", "name: a\x00b", "name: a\u00a0b",
                "metadata:\n  \"\\x68ooks\": a", "metadata:\n  ? a", "metadata:\n  ?\n    \"\\u0068ooks\"\n  :\n    a", "metadata:\n  ?", "metadata:\n  :", "metadata:\n  -", "metadata:\n  - ?", "description: ?", "description: ? ", "metadata:\n  a: &b c", "metadata:\n  - &b c", "metadata:\n  a b: *c", "metadata:\n  aé: a",
                "description: |\n  a\nmetadata:\n  \"\\x68ooks\": a", "description: |\n  a\n\"\\x68ooks\": {}", "metadata:\n  a: |\n    b\n  \"\\x68ooks\": a", "metadata:\n  - a: |\n    \"\\x68ooks\": a", "description: |2\n  a", "description: | # a\n  a",
            )),
            "---\n  hidden: a\n  name: a\n---\n", "---\n- a\n---\n",
        ):  # fmt: skip
            for path in ("agents/a.md", "commands/a.md", "skills/a/SKILL.md"):
                with self.subTest(path, text=text):
                    self.assertIn("unclear", self.brings(path, text.encode()) or [])

    def test_a_head_that_is_not_plain_is_searched_all_the_same(self):
        for text in (
            "---\u00a0\nhooks: {}\n---\n", "---\f\nhooks: {}\n---\n", "\ufeff---\nhooks: {}\n---\n", "---\ndescription: a ---\nhooks: {}\n---\n",
            "---\n? hooks\n: {}\n---\n", "---\n!!str hooks : {}\n---\n", "----\nhooks: {}\n",
        ):  # fmt: skip
            with self.subTest(text):
                self.assertEqual(self.brings("agents/a.md", text.encode()), ["hooks", "unclear"])

    def test_a_key_in_letters_that_only_look_alike_is_found(self):
        """The pattern takes them for the plain ones, without case. One of them must not end the whole copy."""
        for key, word in (("hook\u017f", "hooks"), ("\u0130nitialPrompt", "initialPrompt"), ("in\u0131tial-prompt", "initialPrompt")):
            with self.subTest(key):
                self.assertEqual(self.brings("agents/a.md", f"---\n{key}: a\n---\n".encode()), [word, "unclear"])

    def test_what_begins_without_a_head_is_clear(self):
        for text in ("# Title\n\n---\nhooks: {}\n---\n", "Text --- more\n", "- a\n- b\n", "日本\n---\n"):
            with self.subTest(text):
                self.assertEqual(self.brings("agents/a.md", text.encode()), None)

    def test_they_name_commands_in_the_text(self):
        for text, is_one in (
            (b"!`id`\n", True), (b"Now: !`id`\n", True), (b"```!\nid\n```\n", True), (b"  ```!\nid\n```\n", True),
            (b"---\nname: a\n---\n- !`id`", True), (b"KEY=!`id`\n", True), (b"Great! `id`\n", False),
            (b"x```!\nid\n```\n", True), (b"x````!\nid\n````\n", True), ("x\ufeff!`id`\n".encode(), True), (b'x "!`id`\n', True), (b"---\ndescription: !`id`\n---\n", True), (b"```sh\nid\n```\n", False),
            (b"---\ndescription: a ---\n!`id`\n---\nText\n", True),
        ):  # fmt: skip
            for path in ("skills/a/SKILL.md", "commands/a.md"):
                with self.subTest(path, text=text):
                    self.assertEqual("commands" in (self.brings(path, text) or []), is_one)

    def test_they_name_programs_of_a_skill(self):
        self.assertEqual(self.brings("agents/a.md", b"!`id`\n"), None)
        self.assertEqual(self.brings("skills/a/SKILL.md", b"a", File("skills/a/x", b"id", run=True)), ["programs"])
        self.assertEqual(self.brings("skills/a/SKILL.md", b"a", File("skills/a/x.sh", b"id")), None)
        self.assertEqual(self.brings("plans/a.md", b"---\nhooks: {}\n---\n"), None)

    def test_a_skill_brings_no_plugin(self):
        """With one of these, a folder of a skill is a plugin, with hooks and servers."""
        for path in ("skills/a/.claude-plugin/plugin.json", "skills/a/.mcp.json"):
            with self.assertRaises(self.kit.Stop):
                self.kit.where(path)

    def test_many_come_in_parts(self):
        names = [f"plans/{'日' * 60}{n:04d}.md" for n in range(700)]
        self.copy([File(name, b"x") for name in names])
        found, start = [], 0
        while start is not None:
            answer = self.works("state", MOVE, "items", start)
            self.assertTrue(answer["items"])
            found += [item["name"] for item in answer["items"]]
            start = answer["next"]
        self.assertEqual(found, names)


class TakeBack(Test):
    def test_all_goes_that_came(self):
        self.write(f"{FOLDER}/{SECOND[:-1]}2.jsonl", b"mine")
        self.write("skills/mine/SKILL.md", b"mine")
        before = content(self.claude)
        self.copy(archives.first_bundle(), archives.second_bundle())
        answer = self.works("take-back", MOVE)
        self.assertEqual((answer["state"], answer["back"]), ("taken-back", {"removed": 15, "stayed": 0}))
        self.assertEqual(content(self.claude), before)
        self.works("take-back", MOVE)
        self.assertEqual(self.items()["skills/peel"]["back"], "removed")

    def test_a_conversation_goes_before_its_parts(self):
        self.copy(archives.first_bundle())
        seen = []
        self.kit.os.remove = lambda path, **more: seen.append(path) or os.remove(path, **more)
        self.works("take-back", MOVE)
        gone = [path for path in seen if "/" not in path]
        self.assertEqual((gone[0], len(gone)), (f"{FIRST}.jsonl", 5))

    def test_a_failure_of_before_is_not_taken_for_a_new_one(self):
        self.begin()
        self.fails("incomplete", "unpack", MOVE, 1, 5, "a" * 64)
        seen = []
        real = self.kit.whole_bundle
        self.kit.whole_bundle = lambda *arguments: seen.append(self.works("state", MOVE)) or real(*arguments)
        self.unpack(archives.bundle(archives.SHORT))
        self.assertEqual((seen[0]["working"], seen[0]["failed"]), (True, None))

    def test_two_failures_can_be_told_apart(self):
        self.begin()
        found = []
        for _ in range(2):
            self.fails("incomplete", "unpack", MOVE, 1, 5, "a" * 64)
            found.append(self.works("state", MOVE)["failed"].pop("at"))
        self.assertLess(found[0], found[1])
        self.assertLess(abs(time.time() - found[1]), 60)

    def test_what_was_continued_stays_whole(self):
        self.copy(archives.first_bundle(), archives.second_bundle())
        path = self.claude / FOLDER / f"{FIRST}.jsonl"
        with path.open("ab") as file:
            file.write(b"{}\n")
        answer = self.works("take-back", MOVE)
        self.assertEqual(answer["back"]["stayed"], 1)
        there = files(self.claude)
        self.assertEqual(set(there), {file.path for file in archives.first_bundle()})
        self.assertEqual(self.items()[f"{FOLDER}/{FIRST}"]["back"], "stayed")

    def test_a_change_beside_a_conversation_or_in_a_skill_counts_too(self):
        for path, data in (
            (f"{FOLDER}/{FIRST}/subagents/agent-new.jsonl", b"new"),
            (f"{FOLDER}/{FIRST}/tool-results/toolu_01.txt", b"changed"),
            (f"{FOLDER}/{FIRST}/new/deep", b"new"),
            ("skills/peel/notes.md", b"new"),
            ("skills/peel/SKILL.md", b"changed"),
            (f"{FOLDER}/memory/new.md", b"new"),
        ):
            with self.subTest(path):
                self.copy(archives.first_bundle(), archives.second_bundle())
                self.write(path, data)
                unit = [file.path for file in archives.first_bundle() + archives.second_bundle() if
                        path.startswith((f"{FOLDER}/{FIRST}", "skills/", f"{FOLDER}/memory")) and
                        file.path.split("/")[:-1][:3] == path.split("/")[:-1][:3]]  # fmt: skip
                self.works("take-back", MOVE)
                there = files(self.claude)
                self.assertEqual(there[path], data)
                self.assertLessEqual(set(unit), set(there))
                self.assertNotIn("agents/gardener.md", there)
                shutil.rmtree(self.claude)
                self.fresh()

    def test_a_conversation_that_goes_on_in_a_copy_stays(self):
        self.copy(archives.first_bundle(), archives.second_bundle())
        # Made for another account: with a new ID, and it reads the long outputs of the first.
        copied = self.write(f"projects/-workspace-app/{FIRST[:-1]}9.jsonl", b"a" * (1 << 20) + FIRST.encode() + b"\n")
        self.works("take-back", MOVE)
        self.assertEqual(set(files(self.claude)), {file.path for file in archives.first_bundle()} | {str(copied.relative_to(self.claude))})

    def test_what_is_added_to_a_conversation_counts_wherever_its_folder_came_from(self):
        """Its name is in that folder, beside a conversation that is only one file."""
        added = f"{FOLDER}/{SECOND}/custom-title.json"
        for is_there_before in (False, True):
            for is_half in (False, True):
                with self.subTest(is_there_before=is_there_before, is_half=is_half):
                    if is_there_before:
                        (self.claude / FOLDER / SECOND).mkdir(parents=True)
                    those = [File(f"{FOLDER}/{SECOND}.jsonl", b"{}\n"), File(f"{FOLDER}/{FIRST}.jsonl", b"{}\n")]
                    self.begin()
                    self.unpack(archives.bundle(those))
                    if is_half:
                        self.kit.Placing.note = self.no_room_for("items")
                        self.fails("no-room", "place", MOVE, 1)
                        self.fresh()
                    else:
                        self.works("place", MOVE, 1)
                    self.write(added, b"mine")
                    self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
                    self.assertEqual(files(self.claude), {those[0].path: those[0].data, added: b"mine"})
                    shutil.rmtree(self.claude)
                    self.fresh()

    def no_room_for(self, what):
        real = self.kit.Log.note

        def note(log, key, *more):
            if key == what:
                raise OSError(errno.ENOSPC, "full")
            real(log, key, *more)

        return note

    def test_a_folder_that_cannot_be_looked_into_may_have_more(self):
        self.write("skills/peel/deep/SKILL.md", b"x")
        real = os.fwalk

        def denied(*arguments, onerror=None, **more):
            (onerror or (lambda _: None))(PermissionError(errno.EACCES, "denied"))
            return real(*arguments, **more)

        self.kit.os.fwalk = denied
        item = {"own": "skills/peel", "parts": [["skills/peel/deep/SKILL.md", "other", 1, "a" * 64]]}
        self.assertTrue(self.kit.has_changed(item, {}))

    def test_a_file_in_the_place_of_a_folder_of_ours_is_a_change(self):
        self.write("skills/peel/deep", b"mine")
        item = {"own": "skills/peel", "parts": [["skills/peel/SKILL.md", "other", 1, "a" * 64]]}
        self.assertTrue(self.kit.has_changed(item, {"skills/peel/deep": True}))

    def test_a_conversation_that_was_moved_to_another_project_keeps_its_parts(self):
        """Its long outputs are read from where they were."""
        self.copy(archives.first_bundle())
        path = self.claude / FOLDER / f"{FIRST}.jsonl"
        there = self.claude / "projects/-elsewhere" / path.name
        there.parent.mkdir()
        path.rename(there)
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(len(files(self.claude)), len(archives.first_bundle()))

    def test_one_conversation_in_two_projects_keeps_the_parts_of_both(self):
        """If it goes on elsewhere, nobody can tell which of them that was."""
        here, there = f"projects/-a/{FIRST}", f"projects/-b/{FIRST}"
        those = [
            File(here + ".jsonl", b'{"a":1}\n'), File(here + "/tool-results/long.txt", b"long"),
            File(there + ".jsonl", b'{"b":1}\n'), File(there + "/tool-results/long.txt", b"other"),
        ]  # fmt: skip
        named = f"projects/-a/{SECOND}.jsonl"
        for is_moved in (False, True):
            for order in (those, those[2:] + those[:2]):
                with self.subTest(is_moved=is_moved, first=order[0].path):
                    self.copy(order)
                    if is_moved:
                        (self.claude / "projects/-c").mkdir()
                        (self.claude / those[0].path).rename(self.claude / f"projects/-c/{FIRST}.jsonl")
                    else:
                        self.write(named, f'{{"reads":"{here}/tool-results/long.txt"}}\n'.encode())
                    before = files(self.claude)
                    self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 2})
                    self.assertEqual(files(self.claude), before)
                    shutil.rmtree(self.claude)
                    self.fresh()

    def test_what_somebody_has_removed_is_no_obstacle(self):
        self.copy(archives.first_bundle(), archives.second_bundle())
        (self.claude / FOLDER / f"{FIRST}.jsonl").unlink()
        shutil.rmtree(self.claude / "skills")
        self.works("take-back", MOVE)
        self.assertEqual(files(self.claude), {})

    def test_the_line_goes_and_what_was_written_after_it_stays(self):
        index = self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine\n")
        index.chmod(0o640)
        self.copy(archives.second_bundle()[2:4])
        with index.open("ab") as file:
            file.write(b"- later\n")
        self.works("take-back", MOVE)
        self.assertEqual(files(self.claude), {f"{FOLDER}/memory/MEMORY.md": b"- mine\n- later\n"})
        self.assertEqual(stat.S_IMODE(index.stat().st_mode), 0o640)

    def test_what_changes_in_the_last_moment_stays(self):
        path = self.claude / NOTE
        real, seen = self.kit.compare, []

        def changed_after(*arguments):
            found = real(*arguments)
            seen.append(arguments)
            if len(seen) == 2:
                path.write_bytes(b"changed")
            return found

        self.copy(archives.SHORT)
        self.kit.compare = changed_after
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(path.read_bytes(), b"changed")

    def test_a_conversation_that_goes_on_in_the_last_moment_keeps_its_parts(self):
        self.copy(archives.first_bundle())
        path = self.claude / FOLDER / f"{FIRST}.jsonl"
        real = self.kit.has_changed

        def goes_on(*arguments):
            found = real(*arguments)
            with path.open("ab") as file:
                file.write(b"{}\n")
            return found

        self.kit.has_changed = goes_on
        self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 0, "stayed": 1})
        self.assertEqual(set(files(self.claude)), {file.path for file in archives.first_bundle()})

    def test_a_damaged_log_takes_back_what_it_knows_and_says_so(self):
        self.copy([File("plans/a.md", b"a"), File("plans/b.md", b"b")])
        log = self.pieces.parent / "log"
        first, second = (line for line in log.read_bytes().splitlines(True) if b'"items"' in line)
        for damaged in (bytes(50) + b"\n", b"[]\n", b'["items", "plans/b.md", {}]\n', b'["more", "x", 1]\n', b'["items", 3, 4]\n', b"5\n"):
            with self.subTest(damaged[:20]):
                kept = self.root / "kept"
                shutil.copytree(self.claude, kept)
                log.write_bytes(first + damaged + second)
                self.assertEqual(self.works("take-back", MOVE)["back"], {"removed": 1, "stayed": 0, "unknown": 1})
                self.assertEqual(files(self.claude), {"plans/b.md": b"b"})
                shutil.rmtree(self.claude)
                kept.rename(self.claude)

    def test_nothing_outside_is_removed_whatever_the_log_says(self):
        outside = self.root / "outside.txt"
        for path in ("../outside.txt", str(outside), "plans/../../outside.txt"):
            with self.subTest(path):
                outside.write_bytes(archives.SHORT[0].data)
                self.copy([File("plans/a.md", archives.SHORT[0].data)])
                log = self.pieces.parent / "log"
                log.write_bytes(log.read_bytes().replace(b'"plans/a.md"', json.dumps(path).encode()))
                self.assertIn(b"outside.txt", log.read_bytes())
                self.works("take-back", MOVE)
                self.assertTrue(outside.exists())
                shutil.rmtree(self.claude)
                self.fresh()

    def test_a_memory_that_is_being_written_keeps_what_is_new(self):
        index = self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine\n")
        self.copy(archives.second_bundle()[2:4])

        def late(*arguments):
            with index.open("ab") as file:
                file.write(b"- later\n")
            return os.fchmod(*arguments)

        self.kit.os.fchmod = late
        self.works("take-back", MOVE)
        self.assertEqual(index.read_bytes(), b"- mine\n" + LINE + b"- later\n")

    def test_it_is_not_for_every_state(self):
        self.begin()
        self.fails("wrong-state", "take-back", MOVE)
        self.unpack(archives.bundle(archives.SHORT))
        self.works("place", MOVE, 1)
        self.works("take-back", MOVE)
        self.fails("wrong-state", "place", MOVE, 1)
        self.fails("wrong-state", "cancel", MOVE)


class End(Test):
    def test_cancelled_it_leaves_nothing_but_a_note(self):
        self.begin()
        self.unpack(archives.bundle(archives.first_bundle()))
        self.send(b"more", 2)
        self.assertEqual(self.works("cancel", MOVE)["state"], "cancelled")
        self.assertEqual(content(self.claude), {})
        self.assertEqual(os.listdir(self.pieces.parent), ["state.json"])
        self.works("cancel", MOVE)
        self.fails("wrong-state", "place", MOVE, 1)
        self.fails("wrong-state", "unpack", MOVE, 2, 4, "a" * 64)

    def test_cancelling_ends_what_is_at_work(self):
        self.begin()
        sent = self.send(archives.bundle(archives.first_bundle()))
        real, answers = self.kit.hashlib.sha256, []

        def while_it_works(*data):
            if not answers:
                answers.append(self.call("cancel", MOVE))
            return real(*data)

        self.kit.hashlib = types.SimpleNamespace(sha256=while_it_works)
        self.fails("cancelled", "unpack", MOVE, *sent)
        self.assertEqual(answers[0]["error"], "busy")
        self.kit.hashlib = hashlib
        self.assertIsNone(self.works("state", MOVE)["failed"])
        self.fails("cancelled", "place", MOVE, 1)
        self.works("cancel", MOVE)

    def test_done_it_cannot_be_cancelled(self):
        self.copy(archives.SHORT)
        self.fails("wrong-state", "cancel", MOVE)
        self.assertEqual(sorted(os.listdir(self.pieces.parent)), ["log", "state.json"])
        self.works("place", MOVE, 1)

    def age(self, days):
        for path in [self.pieces.parent, *self.pieces.parent.rglob("*")]:
            os.utime(path, (time.time() - days * DAY,) * 2)

    def test_one_without_a_sign_for_a_week_is_removed(self):
        self.begin()
        self.unpack(archives.bundle(archives.SHORT))
        self.age(6.9)
        self.assertEqual(self.works("state")["moves"][0]["state"], "sending")
        self.age(7.1)
        # A piece that has come is a sign.
        self.send(b"x", 2)
        self.assertEqual(self.works("state")["moves"][0]["state"], "sending")
        self.age(7.1)
        self.assertEqual(self.works("state")["moves"][0]["state"], "cancelled")
        self.assertEqual(os.listdir(self.pieces.parent), ["state.json"])

    def test_after_a_month_nothing_is_left(self):
        self.copy(archives.SHORT)
        self.age(29)
        self.assertEqual(len(self.works("state")["moves"]), 1)
        self.age(31)
        self.assertEqual(self.works("state")["moves"], [])
        self.assertEqual(os.listdir(self.kit.MOVES), ["lock"])
        self.assertEqual(list(files(self.claude)), [NOTE])

    def test_one_that_is_being_placed_is_never_removed(self):
        self.begin()
        self.unpack(archives.bundle(archives.SHORT))
        self.kit.place_all = lambda *_: self.kit.stop("failed")
        self.fails("failed", "place", MOVE, 1)
        self.age(300)
        self.fresh()
        self.assertEqual(self.works("state")["moves"][0]["state"], "placing")
        self.fails("wrong-state", "cancel", MOVE)
        self.works("place", MOVE, 1)
        self.assertEqual(list(files(self.claude)), [NOTE])


# All with which the program changes something.
CHANGES = ("ftruncate", "link", "mkdir", "open", "remove", "rename", "rmdir", "utime", "write")


class CutOff(Test):
    def cut_at(self, step, after=False):
        """The power fails at this change, or right after it, and nothing comes later, no
        matter what the program would still like to do. Says how many there were."""
        kit, seen = self.kit, [0]
        log = self.claude / ".triple-c-moves" / MOVE / "log"
        # How much of the log would be there after a power failure.
        self.synced = log.stat().st_size if log.exists() else 0

        def syncs(real, is_log):
            def sync(*arguments):
                if not step or seen[0] < step:
                    real(*arguments)
                    if log.exists() and is_log(*arguments):
                        self.synced = log.stat().st_size

            return sync

        kit.os.fsync = syncs(lambda _: None, lambda file: log.stat().st_ino == os.fstat(file).st_ino)
        kit.os.sync = syncs(lambda: None, lambda: True)

        def cuts(real, is_change=lambda *_: True, half=None):
            def change(*arguments, **more):
                if not is_change(*arguments):
                    return real(*arguments, **more)
                seen[0] += 1
                if seen[0] == step and after:
                    # It may be the removal of what is not there.
                    with contextlib.suppress(OSError):
                        real(*arguments, **more)
                if seen[0] == step and half:
                    half(*arguments)
                if step and seen[0] >= step:
                    raise Cut
                return real(*arguments, **more)

            return change

        def half_of_it(descriptor, data):
            os.write(descriptor, data[: len(data) // 2])

        def some_of_it(path, *_, **__):
            for found in sorted(Path(path).rglob("*"))[::2]:
                if found.is_file():
                    found.unlink()

        for name in CHANGES:
            real = getattr(os, name)
            if name == "open":
                setattr(kit.os, name, cuts(real, lambda path, flags, *_: flags & os.O_CREAT))
            else:
                setattr(kit.os, name, cuts(real, half=half_of_it if name == "write" and not after else None))
        kit.shutil.rmtree = cuts(shutil.rmtree, half=None if after else some_of_it)
        return seen

    def through(self, prepare, *command, check, is_power=False):
        """Cuts `command` off at each of its changes, calls it again and checks what came. If
        it was the power, all is on the disk but the end of the log: nothing worse can be
        among what may come there in another order."""
        template = self.claude
        prepare()
        for after in (False, True):
            step = 0
            while True:
                step += 1
                self.claude = self.root / f"claude-{after}-{step}"
                shutil.copytree(template, self.claude, symlinks=True)
                self.fresh()
                seen = self.cut_at(step, after)
                try:
                    self.call(*command)
                except Cut:
                    pass
                else:
                    self.assertLess(seen[0], step)
                    shutil.rmtree(self.claude)
                    break
                with self.subTest(step=step, after=after):
                    self.fresh()
                    log = self.claude / ".triple-c-moves" / MOVE / "log"
                    if is_power and log.exists():
                        os.truncate(log, min(self.synced, log.stat().st_size))
                    # Whoever asks first must not make it worse.
                    if step % 2:
                        self.call("state")
                    self.works(*command)
                    check()
                shutil.rmtree(self.claude)
            self.assertGreater(step, 5)
        # For another round.
        self.claude = self.root / "again"
        self.fresh()

    def all_there(self):
        """With an older memory and a skill in the way."""
        self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine")
        self.write("skills/other/SKILL.md", b"mine")
        self.write("plans/quiet-river.md", b"mine")
        self.begin()
        self.unpack(archives.bundle(archives.first_bundle()))
        self.unpack(archives.bundle(archives.second_bundle(), bundle=2), 2)

    def test_while_it_begins(self):
        def check():
            self.assertEqual(os.listdir(self.kit.MOVES + "/" + MOVE + "/pieces"), [])
            self.unpack(archives.bundle(archives.SHORT))

        self.through(lambda: None, "begin", MOVE, self.plan(), check=check)

    def test_while_it_unpacks(self):
        data = archives.bundle(archives.first_bundle())

        def prepare():
            self.begin()
            self.send(data)

        def check():
            state = self.works("state", MOVE)
            self.assertEqual((state["unpacked"]["bundles"], state["failed"]), (1, None))
            self.assertEqual(os.listdir(self.pieces), [])
            self.assertEqual(os.listdir(self.pieces.parent / "bundles"), ["1"])
            self.assertEqual(content(self.claude), {})
            self.works("place", MOVE, 1)
            self.assertEqual(files(self.claude), {file.path: file.data for file in archives.first_bundle()})

        self.through(prepare, "unpack", MOVE, 1, len(data), hashlib.sha256(data).hexdigest(), check=check)

    def test_while_it_places(self):
        wanted = {file.path: file.data for file in archives.first_bundle() + archives.second_bundle()}
        wanted["CLAUDE.from-my-garden.md"] = wanted.pop("CLAUDE.md")
        for name in ("MEMORY.md", "fruit.md"):
            wanted[f"{FOLDER}/memory/from-my-garden/{name}"] = wanted.pop(f"{FOLDER}/memory/{name}")
        wanted[f"{FOLDER}/memory/MEMORY.md"] = b"- mine\n" + LINE
        wanted["skills/other/SKILL.md"] = wanted["plans/quiet-river.md"] = b"mine"
        before = {f"{FOLDER}/memory/MEMORY.md": b"- mine", "skills/other/SKILL.md": b"mine", "plans/quiet-river.md": b"mine"}

        def check():
            self.assertEqual(files(self.claude), wanted)
            self.assertEqual(sorted(os.listdir(self.pieces.parent)), ["log", "state.json"])
            state = self.works("state", MOVE)
            self.assertEqual((state["state"], state["failed"]), ("done", None))
            self.assertEqual(state["counts"]["conversation"], {"placed": 3})
            self.assertEqual(state["counts"]["plan"], {"kept": 1})
            for item in self.items().values():
                self.assertIn("status", item)
            self.works("take-back", MOVE)
            self.assertEqual(files(self.claude), before)

        self.through(self.all_there, "place", MOVE, 2, check=check)
        self.through(self.all_there, "place", MOVE, 2, check=check, is_power=True)

    def test_while_it_places_where_little_is(self):
        """A memory without a MEMORY.md, and else nothing."""

        def prepare():
            self.write(f"{FOLDER}/memory/mine.md", b"mine")
            self.begin()
            self.unpack(archives.bundle(archives.first_bundle()))
            self.unpack(archives.bundle(archives.second_bundle(), bundle=2), 2)

        def check():
            state = self.works("state", MOVE)
            self.assertEqual({name for of_kind in state["counts"].values() for name in of_kind}, {"placed"})
            # What somebody adds is a change, also if the log has lost something.
            added = self.write("skills/peel/added.md", b"mine")
            self.works("take-back", MOVE)
            self.assertEqual(set(files(self.claude)), {f"{FOLDER}/memory/mine.md"} | {
                f"skills/peel/{name}" for name in ("added.md", "SKILL.md", "scripts/peel.sh")
            })  # fmt: skip
            shutil.rmtree(added.parent.parent)
            self.assertEqual(content(self.claude), {"projects": None, FOLDER: None, f"{FOLDER}/memory": None, f"{FOLDER}/memory/mine.md": b"mine"})

        for is_power in (False, True):
            self.through(prepare, "place", MOVE, 2, check=check, is_power=is_power)

    def test_a_conversation_is_never_there_in_half(self):
        self.all_there()
        template = self.claude
        for step in range(1, 1000):
            self.claude = self.root / f"claude-{step}"
            shutil.copytree(template, self.claude)
            self.fresh()
            self.cut_at(step)
            try:
                self.call("place", MOVE, 2)
            except Cut:
                there = files(self.claude)
                if f"{FOLDER}/{FIRST}.jsonl" in there:
                    self.assertLessEqual({file.path for file in archives.first_bundle()}, set(there))
                shutil.rmtree(self.claude)
            else:
                break
        self.assertGreater(step, 30)

    def half_placed(self, step, after=False):
        """Placed up to this change. False if that was all."""
        self.fresh()
        self.cut_at(step, after)
        try:
            self.call("place", MOVE, 2)
        except Cut:
            self.fresh()
            return True
        return False

    def test_what_is_half_placed_can_be_taken_back(self):
        self.all_there()
        before, template, seen = content(self.claude), self.claude, 0
        for is_power in (False, True):
            for step in range(1, 1000):
                self.claude = self.root / f"claude-{is_power}-{step}"
                shutil.copytree(template, self.claude)
                if not self.half_placed(step, after=step % 2):
                    break
                with self.subTest(step=step, is_power=is_power):
                    log = self.claude / ".triple-c-moves" / MOVE / "log"
                    if is_power and log.exists():
                        os.truncate(log, min(self.synced, log.stat().st_size))
                    if self.works("state", MOVE)["state"] in ("placing", "done"):
                        seen += content(self.claude) != before
                        answer = self.works("take-back", MOVE)
                        # What was in the way is not ours, so it is not said to have stayed.
                        self.assertEqual((answer["state"], answer["back"]["stayed"]), ("taken-back", 0))
                        self.assertNotIn("unknown", answer["back"])
                        self.assertEqual(sorted(os.listdir(self.pieces.parent)), ["log", "state.json"])
                        self.begin(OTHER_MOVE)
                    self.assertEqual(files(self.claude), {name: data for name, data in before.items() if data is not None})
                shutil.rmtree(self.claude)
        self.assertGreater(seen, 30)

    def cut_at_link(self, name):
        """Cuts it off right after this file has its place."""
        real = os.link

        def link(source, at, **more):
            real(source, at, **more)
            if at == name:
                raise Cut

        self.kit.os.link = link
        with self.assertRaises(Cut):
            self.call("place", MOVE, 2)
        self.fresh()

    def test_taking_back_a_half_placed_one_leaves_what_somebody_changed(self):
        part = f"{FOLDER}/{FIRST}/tool-results/toolu_01.txt"

        def replaced(path):
            # As an editor does it: another file with the same name.
            new = path.with_name("new")
            new.write_bytes(b"theirs")
            new.replace(path)

        def continued(path):
            with path.open("ab") as file:
                file.write(b"theirs")

        for name, at, change, stays in (
            (f"{FIRST}.jsonl", f"{FOLDER}/{FIRST}.jsonl", continued, f"{FOLDER}/{FIRST}"),
            (f"{FIRST}.jsonl", part, replaced, f"{FOLDER}/{FIRST}"),
            ("toolu_01.txt", part, continued, part),
            ("toolu_01.txt", part, replaced, part),
            ("SKILL.md", "skills/peel/SKILL.md", continued, "skills/peel/"),
            ("SKILL.md", "skills/peel/mine.md", lambda path: path.write_bytes(b"theirs"), "skills/peel/"),
        ):
            with self.subTest(at=at, change=change.__name__):
                self.all_there()
                before = files(self.claude)
                self.cut_at_link(name)
                there = files(self.claude)
                self.assertIn(at if not at.endswith("mine.md") else "skills/peel/SKILL.md", there)
                change(self.claude / at)
                mine = {path: data for path, data in files(self.claude).items() if path.startswith(stays)}
                self.assertTrue(any(data.endswith(b"theirs") for data in mine.values()))
                self.assertGreaterEqual(self.works("take-back", MOVE)["back"]["stayed"], 1)
                now = files(self.claude)
                self.assertLessEqual(mine.items(), now.items())
                self.assertLessEqual(before.items(), now.items())
                # All that is there beside belongs to the same thing.
                for path in now.keys() - before.keys():
                    self.assertTrue(path.startswith((f"{FOLDER}/{FIRST}", "skills/peel/")), path)
                shutil.rmtree(self.claude)
                self.fresh()

    def test_what_was_the_same_before_is_not_taken_back_from_a_half_placed_one(self):
        """The system had a part of it already, which is not ours to remove."""
        those = {file.path: file.data for file in archives.first_bundle()}
        part = f"{FOLDER}/{FIRST}/tool-results/toolu_01.txt"
        self.write(part, those[part])
        self.all_there()
        before = files(self.claude)
        self.cut_at_link(f"{FIRST}.jsonl")
        self.assertGreater(len(files(self.claude)), len(before))
        self.works("take-back", MOVE)
        self.assertEqual(files(self.claude), before)

    def test_a_half_placed_one_whose_list_is_gone_can_be_taken_back(self):
        self.all_there()
        before = files(self.claude)
        self.cut_at_link("SKILL.md")
        (self.pieces.parent / "bundles/2/list").unlink()
        self.fails("failed", "place", MOVE, 2)
        there = files(self.claude)
        skill = {path for path in there if path.startswith("skills/peel/")}
        self.assertGreater(len(there), len(before) + len(skill))
        answer = self.works("take-back", MOVE)
        # Where the rest of the second one went, nobody knows any more. That is said.
        self.assertEqual(set(files(self.claude)), set(before) | skill)
        self.assertGreaterEqual(answer["back"].get("unknown", 0), 1)
        self.begin(OTHER_MOVE)

    def half_known(self, first, second, change):
        """Placed but not noted, with these in two bundles of which the second is gone."""
        self.begin()
        self.unpack(archives.bundle(first))
        self.unpack(archives.bundle(second, bundle=2), 2)
        self.kit.Placing.note = TakeBack.no_room_for(self, "items")
        self.fails("no-room", "place", MOVE, 2)
        self.fresh()
        self.assertEqual(len(files(self.claude)), len(first) + len(second))
        change()

    def test_a_conversation_whose_own_list_is_gone_stays_whole(self):
        those = [file for file in archives.first_bundle() if file.path.startswith(f"{FOLDER}/{FIRST}")]
        parts = [file for file in those if not file.path.endswith(f"{FIRST}.jsonl")]
        last = [file for file in those if file not in parts]
        self.assertEqual((len(parts) > 1, len(last)), (True, 1))
        path = self.claude / last[0].path
        bundles = self.pieces.parent / "bundles"
        for gone in ("2", "2/list"):
            for is_continued in (True, False):
                with self.subTest(gone=gone, is_continued=is_continued):
                    self.half_known(parts, last, lambda: (bundles / gone).rename(self.root / "room"))
                    if is_continued:
                        path.write_bytes(path.read_bytes() + b"new work\n")
                    before = files(self.claude)
                    back = self.works("take-back", MOVE)["back"]
                    self.assertEqual(back["removed"], 0)
                    self.assertGreaterEqual(back["unknown"], 1)
                    self.assertEqual(files(self.claude), before)
                    shutil.rmtree(self.root)
                    self.root.mkdir()
                    self.fresh()

    def test_a_skill_of_which_a_list_is_gone_stays_whole(self):
        """Also in a folder that was there before, with nothing in it."""
        (self.claude / "skills/peel").mkdir(parents=True)
        first, second = [File("skills/peel/notes.md", b"a")], [File("skills/peel/SKILL.md", b"b")]
        self.half_known(first, second, lambda: (self.pieces.parent / "bundles/2").rename(self.root / "room"))
        before = files(self.claude)
        self.assertEqual(self.works("take-back", MOVE)["back"]["removed"], 0)
        self.assertEqual(files(self.claude), before)

    def test_a_folder_that_was_made_for_the_next_file_is_no_change(self):
        self.all_there()
        before = files(self.claude)
        real = os.mkdir

        def mkdir(name, *arguments, **more):
            real(name, *arguments, **more)
            if name == made:
                raise Cut

        folders = [file.path.split("/")[3] for file in archives.first_bundle() if file.path.count("/") == 4]
        made = folders[-1]
        self.assertNotEqual(folders[0], made)
        self.kit.os.mkdir = mkdir
        with self.assertRaises(Cut):
            self.call("place", MOVE, 2)
        self.fresh()
        self.assertGreater(len(files(self.claude)), len(before))
        self.assertEqual(self.works("take-back", MOVE)["back"]["stayed"], 0)
        self.assertEqual(files(self.claude), before)

    def test_a_take_back_that_was_killed_is_never_gone_on_with_by_placing(self):
        """What it had noted by then would count as placed."""
        self.all_there()
        before = files(self.claude)
        self.cut_at_link("peel.sh")
        half, seen = files(self.claude), set()
        template = self.root / "half"
        subprocess.run(["cp", "-a", self.claude, template], check=True)
        for step in range(1, 1000):
            self.claude = self.root / f"back-{step}"
            subprocess.run(["cp", "-a", template, self.claude], check=True)
            self.fresh()
            self.cut_at(step, step % 2)
            try:
                self.call("take-back", MOVE)
            except Cut:
                pass
            else:
                break
            with self.subTest(step=step):
                self.fresh()
                state = self.works("state", MOVE)["state"]
                seen.add(state)
                if state == "placing":
                    # Not begun yet, so that nothing was noted.
                    self.assertEqual(files(self.claude), half)
                    self.assertEqual(self.works("place", MOVE, 2)["state"], "done")
                    peel = {file.path for file in archives.first_bundle() + archives.second_bundle() if file.path.startswith("skills/peel/")}
                    self.assertLessEqual(peel, set(files(self.claude)))
                else:
                    self.fails("wrong-state", "place", MOVE, 2)
                    self.works("take-back", MOVE)
                    self.assertEqual(files(self.claude), before)
            shutil.rmtree(self.claude)
        self.assertEqual(seen, {"placing", "taking-back", "taken-back"})

    def test_a_half_placed_thing_stays_whole_if_an_unpacked_file_is_gone(self):
        self.all_there()
        self.cut_at_link(f"{FIRST}.jsonl")
        there = {path for path in files(self.claude) if path.startswith(f"{FOLDER}/{FIRST}")}
        self.assertGreater(len(there), 3)
        part = self.claude / FOLDER / FIRST / "tool-results/toolu_01.txt"
        unpacked = [path for path in (self.pieces.parent / "bundles").glob("*/*") if path.samefile(part)]
        self.assertEqual(len(unpacked), 1)
        unpacked[0].unlink()
        self.assertGreaterEqual(self.works("take-back", MOVE)["back"]["unknown"], 1)
        self.assertLessEqual(there, set(files(self.claude)))

    def test_a_kill_while_a_half_placed_one_is_taken_back(self):
        self.all_there()
        before = files(self.claude)
        self.cut_at_link("SKILL.md")
        template = self.root / "half"
        # The files and their places are the same ones: a copy has to keep that.
        subprocess.run(["cp", "-a", self.claude, template], check=True)
        for step in range(1, 1000):
            self.claude = self.root / f"back-{step}"
            subprocess.run(["cp", "-a", template, self.claude], check=True)
            self.fresh()
            self.cut_at(step, step % 2)
            try:
                self.call("take-back", MOVE)
            except Cut:
                self.fresh()
                self.works("take-back", MOVE)
                with self.subTest(step=step):
                    self.assertEqual(files(self.claude), before)
                    self.assertEqual(self.works("state", MOVE)["state"], "taken-back")
                shutil.rmtree(self.claude)
            else:
                break
        self.assertGreater(step, 10)

    def test_while_it_takes_back(self):
        def prepare():
            self.all_there()
            self.works("place", MOVE, 2)

        def check():
            self.assertEqual(content(self.claude), {
                "projects": None, FOLDER: None, f"{FOLDER}/memory": None, "skills": None, "skills/other": None, "plans": None,
                f"{FOLDER}/memory/MEMORY.md": b"- mine", "skills/other/SKILL.md": b"mine", "plans/quiet-river.md": b"mine",
            })  # fmt: skip
            self.assertEqual(self.works("state", MOVE)["state"], "taken-back")

        self.through(prepare, "take-back", MOVE, check=check)
        self.through(prepare, "take-back", MOVE, check=check, is_power=True)

    def test_a_memory_that_got_shorter_meanwhile_gets_its_whole_line(self):
        index = self.write(f"{FOLDER}/memory/MEMORY.md", b"- one\n- two\n- three\n")
        self.begin()
        self.unpack(archives.bundle(archives.second_bundle()[2:4]))
        real = self.kit.Log.note

        def cut(log, key, *more):
            real(log, key, *more)
            if key == "pointers":
                raise Cut

        self.kit.Log.note = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        # Also without the end of a line, which was there before.
        index.write_bytes(b"- one")
        self.fresh()
        self.works("place", MOVE, 1)
        self.assertEqual(index.read_bytes(), b"- one\n" + LINE)
        self.works("take-back", MOVE)
        self.assertEqual(index.read_bytes(), b"- one")

    def test_a_line_whose_note_is_lost_goes_too(self):
        index = self.write(f"{FOLDER}/memory/MEMORY.md", b"- mine\n")
        self.begin()
        self.unpack(archives.bundle(archives.second_bundle()[2:4]))
        real = self.kit.Placing.point

        def cut(*arguments):
            real(*arguments)
            raise Cut

        self.kit.Placing.point = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, 1)
        self.assertEqual(index.read_bytes(), b"- mine\n" + LINE)
        (self.pieces.parent / "log").write_bytes(b"damaged")
        self.fresh()
        self.works("place", MOVE, 1)
        self.works("take-back", MOVE)
        self.assertEqual(index.read_bytes(), b"- mine\n")

    def test_many_conversations_do_not_wait_for_the_disk_one_by_one(self):
        seen = []
        those = [File(f"{FOLDER}/{FIRST[:-3]}{n:03d}{end}", b"{}\n") for n in range(200) for end in (".jsonl", "/tool-results/a.txt")]
        self.begin()
        self.unpack(archives.bundle(those))
        self.kit.os.fsync = seen.append
        self.works("place", MOVE, 1)
        self.assertLess(len(seen), 20)

    def test_a_damaged_log_does_not_stop_placing(self):
        self.all_there()
        link = self.kit.os.link

        def cut(*arguments, **more):
            link(*arguments, **more)
            raise Cut

        self.kit.os.link = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, 2)
        with (self.pieces.parent / "log").open("ab") as log:
            log.write(bytes(50) + b"\n")
        self.fresh()
        self.assertEqual(self.works("place", MOVE, 2)["counts"]["conversation"], {"placed": 3})
        before = files(self.claude)
        self.works("take-back", MOVE)
        self.assertLess(len(files(self.claude)), len(before) - 10)

    def test_while_it_is_cancelled(self):
        def check():
            self.assertEqual(os.listdir(self.pieces.parent), ["state.json"])
            self.assertEqual(self.works("state", MOVE)["state"], "cancelled")
            self.begin(OTHER_MOVE)

        self.through(self.all_there, "cancel", MOVE, check=check)

    def test_continued_in_the_middle_of_placing_it_is_not_taken_back(self):
        """The first part of the system comes up, somebody goes on with a conversation, and
        only then the rest is placed."""
        self.all_there()
        link, seen = self.kit.os.link, []

        def cut(source, name, **more):
            link(source, name, **more)
            seen.append(name)
            if name == f"{FIRST}.jsonl":
                raise Cut

        self.kit.os.link = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, 2)
        with (self.claude / FOLDER / f"{FIRST}.jsonl").open("ab") as file:
            file.write(b"{}\n")
        self.fresh()
        self.works("place", MOVE, 2)
        self.works("take-back", MOVE)
        self.assertTrue((self.claude / FOLDER / f"{FIRST}.jsonl").read_bytes().endswith(b"{}\n"))
        self.assertTrue((self.claude / f"{FOLDER}/{FIRST}/tool-results/toolu_01.txt").exists())

    def test_a_line_that_was_followed_by_another_is_not_added_twice(self):
        self.all_there()
        real = self.kit.Placing.point

        def cut(*arguments):
            real(*arguments)
            raise Cut

        self.kit.Placing.point = cut
        with self.assertRaises(Cut):
            self.call("place", MOVE, 2)
        with (self.claude / FOLDER / "memory/MEMORY.md").open("ab") as file:
            file.write(b"- later\n")
        self.fresh()
        self.works("place", MOVE, 2)
        self.assertEqual((self.claude / FOLDER / "memory/MEMORY.md").read_bytes(), b"- mine\n" + LINE + b"- later\n")

    def test_really_killed_again_and_again(self):
        """Another process, ended by the system at any moment."""
        those = [File(f"skills/s{n // 20}/{n}.md", b"%d" % n * 500) for n in range(3000)]
        self.begin(files=3000, bytes=1 << 24)
        sent = self.send(archives.bundle(those), length=1 << 19)
        run = (
            "import sys, importlib.machinery as m, importlib.util as u\n"
            "sys.dont_write_bytecode = True\n"
            "loader = m.SourceFileLoader('move', sys.argv[1])\n"
            "kit = u.module_from_spec(u.spec_from_loader('move', loader))\n"
            "loader.exec_module(kit)\n"
            "kit.CLAUDE = sys.argv[2]\n"
            "kit.MOVES = kit.CLAUDE + '/.triple-c-moves'\n"
            "sys.exit(kit.main(sys.argv[3:]))\n"
        )
        killed = 0
        for verb in (["unpack", MOVE, *sent], ["place", MOVE, 1], ["take-back", MOVE]):
            patience = 0.05
            while True:
                command = [sys.executable, "-I", "-c", run, str(PROGRAM), str(self.claude), *map(str, verb)]
                process = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
                try:
                    said, _ = process.communicate(timeout=patience)
                except subprocess.TimeoutExpired:
                    process.kill()
                    said, _ = process.communicate()
                    # It may have come to its end right before.
                    if process.returncode == -signal.SIGKILL:
                        killed += 1
                        # So that it comes to an end on a slow machine too.
                        patience *= 1.4
                        self.assertLess(patience, 120)
                        continue
                self.assertTrue(json.loads(said)["ok"], said)
                break
            if verb[0] == "place":
                self.assertEqual(files(self.claude), {file.path: file.data for file in those})
        self.assertGreater(killed, 2)
        self.assertEqual(files(self.claude), {})


class NoRoom(Test):
    def test_what_does_not_fit_is_not_begun(self):
        answer = self.fails("no-room", "begin", MOVE, self.plan(bytes=1 << 50))
        self.assertGreater(answer["needed"], 1 << 50)
        self.assertGreater(answer["free"], 0)
        self.assertEqual(self.works("state")["moves"], [])

    def test_it_ends_before_the_disk_is_full(self):
        self.begin()
        sent = self.send(archives.bundle(archives.first_bundle()))
        self.kit.free = lambda: self.kit.LEAST_FREE + 100
        self.fails("no-room", "unpack", MOVE, *sent)
        # Nothing has to be sent again.
        self.fresh()
        self.assertEqual(self.works("state", MOVE)["failed"]["error"], "no-room")
        self.works("unpack", MOVE, *sent)
        self.assertIsNone(self.works("state", MOVE)["failed"])

    def test_a_disk_that_is_full_at_any_moment_is_no_end(self):
        """Also one that cannot even note that it is full."""
        self.begin()
        self.unpack(archives.bundle(archives.first_bundle()))
        template = self.claude
        for name in ("link", "mkdir", "write"):
            for step in range(1, 100):
                self.claude = self.root / f"claude-{name}-{step}"
                shutil.copytree(template, self.claude)
                self.fresh()
                real, seen = getattr(os, name), [0]

                def full(*arguments, real=real, seen=seen, step=step, **more):
                    seen[0] += 1
                    if seen[0] >= step:
                        raise OSError(errno.ENOSPC, "No space left on device")
                    return real(*arguments, **more)

                setattr(self.kit.os, name, full)
                answer = self.call("place", MOVE, 1)
                if answer["ok"]:
                    break
                self.assertEqual(answer["error"], "no-room")
                self.fresh()
                self.works("place", MOVE, 1)
                self.assertEqual(files(self.claude), {file.path: file.data for file in archives.first_bundle()})
                shutil.rmtree(self.claude)
            self.assertGreater(step, 1)


class Runner(unittest.TestCase):
    """No test is forgotten, and none fills the disk of a person."""

    def run_it(self, *arguments, **environment):
        return subprocess.run([sys.executable, "-I", "-B", str(Path(__file__)), *arguments], capture_output=True, text=True,
                              env={**os.environ, "FILL_SMALL_DISK": "", **environment}, timeout=60, check=False)  # fmt: skip

    def test_a_class_or_a_test_that_would_not_run_is_noticed(self):
        good = "class A(unittest.TestCase):\n    def test_a(self):\n        pass\n"
        no_test_case = good + "class B:\n    def test_b(self):\n        pass\n"
        same_class = good + good.replace("test_a", "test_b")
        same_name = good + "    def test_a(self):\n        pass\n"
        behind = good + "def f():\n    class C(unittest.TestCase):\n        def test_c(self):\n            pass\n"
        for source, code in ((good, 0), (no_test_case, 1), (same_class, 1), (same_name, 1), (behind, 1)):
            with self.subTest(source):
                names = {"unittest": unittest}
                exec(source, names)
                with contextlib.redirect_stderr(StringIO()):
                    self.assertEqual(run(names, source, []), code)

    def test_a_disk_is_only_filled_if_that_is_said_and_it_is_small(self):
        def disk(size):
            return lambda _: types.SimpleNamespace(f_blocks=size // 4096, f_frsize=4096)

        self.assertIsNone(why_not_filled("/", {"FILL_SMALL_DISK": "yes"}, disk(64 << 20)))
        self.assertIsNotNone(why_not_filled("/", {"FILL_SMALL_DISK": "yes"}, disk(1 << 30)))
        self.assertIsNotNone(why_not_filled("/", {}, disk(64 << 20)))
        self.assertIsNotNone(why_not_filled("/", {"FILL_SMALL_DISK": "1"}, disk(64 << 20)))

    def test_without_that_nothing_is_written(self):
        with tempfile.TemporaryDirectory() as directory:
            done = self.run_it("--small-disk", directory)
            self.assertEqual((done.returncode, os.listdir(directory)), (1, []), done.stderr)
            self.assertIn("Nothing was run", done.stderr)

    def test_the_small_disk_is_never_chosen_by_name(self):
        done = self.run_it("-v", "SmallDisk")
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn("Ran 0 tests", done.stderr)

    def test_however_it_is_started_it_looks_first(self):
        case = SmallDisk("test_on_a_full_disk_it_can_be_taken_back")
        result = unittest.TestResult()
        with unittest.mock.patch.dict(os.environ, {"FILL_SMALL_DISK": ""}):
            case.run(result)
        self.assertEqual((result.testsRun, len(result.skipped), result.errors, result.failures), (1, 1, [], []))
        with self.assertRaises(unittest.SkipTest):
            SmallDisk.fill(case, None, 0)


class SmallDisk(Test):
    """On a real disk of 64 MiB, which others fill."""

    def may_fill(self):
        why = why_not_filled(SMALL_DISK) if SMALL_DISK else "no small disk was named"
        if why:
            self.skipTest(why)

    def setUp(self):
        SmallDisk.may_fill(self)
        super().setUp()

    def test_it_is_full_while_it_unpacks_and_while_it_places(self):
        # So that the disk itself says that it is full, and not we before it.
        self.kit.LEAST_FREE = -(1 << 40)
        self.begin(bytes=30 << 20)
        big = [File(f"{FOLDER}/{FIRST}/tool-results/{n}.txt", os.urandom(1 << 10) * 1024) for n in range(20)]
        big += archives.first_bundle()[-1:]
        sent = self.send(archives.bundle(big), length=1 << 19)
        filler = self.root / "filler"
        self.fill(filler, 5 << 20)
        self.fails("no-room", "unpack", MOVE, *sent)
        self.assertEqual(os.listdir(self.pieces.parent / "bundles"), [])
        os.remove(filler)
        self.works("unpack", MOVE, *sent)
        self.fill(filler, 0)
        self.fails("no-room", "place", MOVE, 1)
        # It can say so all the same.
        self.assertEqual(self.works("state", MOVE)["failed"]["error"], "no-room")
        os.remove(filler)
        self.works("place", MOVE, 1)
        self.assertEqual(files(self.claude), {file.path: file.data for file in big})

    def test_on_a_full_disk_it_can_be_taken_back(self):
        self.kit.LEAST_FREE = -(1 << 40)
        self.copy(archives.first_bundle(), bytes=30 << 20)
        self.fill(self.root / "filler", 0)
        self.works("take-back", MOVE)
        self.assertEqual(files(self.claude), {})

    def fill(self, path, but):
        SmallDisk.may_fill(self)
        with path.open("wb", buffering=0) as file, contextlib.suppress(OSError):
            while shutil.disk_usage(self.root).free > but:
                file.write(bytes(min(1 << 16, max(1, shutil.disk_usage(self.root).free - but))))


def written(source):
    """All tests that stand in a file, as `Class.test_name`, wherever and however often."""
    return [
        f"{one.name}.{inside.name}" for one in ast.walk(ast.parse(source)) if isinstance(one, ast.ClassDef)
        for inside in one.body if isinstance(inside, ast.FunctionDef) and inside.name.startswith("test")
    ]  # fmt: skip


def why_not_filled(directory, environment=os.environ, statvfs=os.statvfs):
    """Why a disk must not be filled. Only one that was made for it may be: once the tests were
    started by hand, and filled that of a person."""
    if environment.get("FILL_SMALL_DISK") != "yes":
        return "FILL_SMALL_DISK=yes is not set"
    there = statvfs(directory)
    if there.f_blocks * there.f_frsize >= MOST_DISK:
        return "this disk is not a small one"
    return None


def run(names, source, arguments, small=("SmallDisk",)):
    """Runs all tests that a file has. `small` are the only ones that are left out, and they alone run
    with `--small-disk`. No other can be forgotten: what is written there and does not run is a
    failure."""
    global SMALL_DISK
    is_small = arguments[:1] == ["--small-disk"]
    if is_small:
        SMALL_DISK, arguments = arguments[1], arguments[2:]
        why = why_not_filled(SMALL_DISK)
        if why:
            print(f"Nothing was run: {why}", file=sys.stderr)
            return 1
    verbosity, is_short = 2 if "-v" in arguments else 1, "-f" in arguments
    only = [one for one in arguments if one not in ("-v", "-f")]
    load_tests, tests = unittest.defaultTestLoader, unittest.TestSuite()
    for name, one in names.items():
        if isinstance(one, type) and issubclass(one, unittest.TestCase) and (name in small) == is_small:
            chosen = [each for each in load_tests.getTestCaseNames(one) if not only or {name, f"{name}.{each}"} & set(only)]
            tests.addTests(map(one, chosen))
    chosen = [f"{type(one).__name__}.{one._testMethodName}" for one in tests]
    result = unittest.TextTestRunner(verbosity=verbosity, failfast=is_short).run(tests)
    there = written(source)
    print(f"{result.testsRun} of the {len(there)} tests in this file, {len(result.skipped)} of them skipped", file=sys.stderr)
    if only:
        return int(not result.wasSuccessful() or not chosen)
    wanted = [one for one in there if (one.split(".")[0] in small) == is_small]
    if sorted(chosen) != sorted(wanted):
        print("These are there and did not run, or are there twice:", sorted((Counter(wanted) - Counter(chosen)).elements()), file=sys.stderr)
        return 1
    return int(not result.wasSuccessful())


if __name__ == "__main__":
    sys.exit(run(dict(globals()), Path(__file__).read_text(), sys.argv[1:]))
