"""Tests of the program that carries the sound of a call, with stand-ins for the sound programs.

  python3 -I web/calls/tests/test_voice.py

It needs no sound card and no PulseAudio, and runs with any Python from 3.9 on: run.sh does that.
What it does with the real ones is measured by web/e2e/calls/measure.sh.
"""

import fcntl
import json
import os
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import uuid
from pathlib import Path

PROGRAM = Path(__file__).resolve().parents[2] / "server/src/calls/triple-c-voice"
STARTER = 'import os; exec(compile(os.environ.pop("VOICE"), "triple-c-voice", "exec"))'
SOUND, TEXT = 1, 2
PIECE = 1920
# Longer than anything takes, unless it hangs, also on a slow and busy machine.
HANGS = 60

sys.dont_write_bytecode = True

# Each stand-in is this, and does what its name says. They speak through the same socket as the
# real ones: whoever has it open ends when PulseAudio does.
STAND_IN = r'''
import json, os, signal, socket, sys, time
rate = int(([one[7:] for one in sys.argv if one.startswith("--rate=")] or ["48000"])[0])
me, here = os.path.basename(sys.argv[0]), os.path.dirname(os.path.abspath(sys.argv[0]))
place = os.environ["PULSE_SERVER"].partition(":")[2]
def is_so(name):
    return os.path.exists(os.path.join(here, name))
def note(what):
    with open(os.path.join(here, "calls"), "a") as file:
        file.write(json.dumps([me, os.getpid(), what]) + "\n")
def connect():
    server = socket.socket(socket.AF_UNIX)
    try:
        server.connect(place)
    except OSError:
        sys.exit(1)
    return server
if me == "pulseaudio":
    note(sys.argv[1:])
    if is_so("fails"):
        sys.exit(1)
    if os.path.exists(place):
        os.unlink(place)
    server = socket.socket(socket.AF_UNIX)
    server.bind(place)
    server.listen(50)
    clients = []
    while True:
        clients.append(server.accept())
elif me == "pactl":
    connect()
    if "list" in sys.argv:
        try:
            print(open(os.path.join(here, sys.argv[-1])).read())
        except OSError:
            print("[]")
elif me == "pacat":
    note(sys.argv[1:])
    server = connect()
    while is_so("full"):
        time.sleep(0.02)
    with open(os.path.join(here, "mic"), "ab", buffering=0) as file:
        while True:
            data = os.read(0, rate // 25)
            if not data:
                break
            file.write(data)
elif me == "parec":
    note(sys.argv[1:])
    server = connect()
    server.setblocking(False)
    count = 0
    while is_so("deaf"):
        time.sleep(0.02)
    while True:
        try:
            if not server.recv(1):
                sys.exit(1)
        except BlockingIOError:
            pass
        count += 1
        os.write(1, count.to_bytes(4, "big") * (rate // 100))
        time.sleep(0.02)
'''


def until(is_so, what):
    end = time.monotonic() + HANGS
    while not is_so():
        if time.monotonic() > end:
            raise AssertionError(f"it does not come: {what}")
        time.sleep(0.01)


def stop(pid):
    os.kill(pid, signal.SIGSTOP)
    # On a slow computer that takes a moment, in which it would still do something.
    until(lambda: Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] == "T", "it stands still")


def record(kind, data):
    return struct.pack(">BH", kind, len(data)) + data


def text(**what):
    return record(TEXT, json.dumps(what).encode())


def piece(number, size=PIECE):
    """No silence, and no other one."""
    return (number + 1).to_bytes(4, "big") * (size // 4)


class Page:
    """The program, and what a page does with it."""

    def __init__(self, world, changes=(), more=()):
        source = PROGRAM.read_text()
        for before, after in changes:
            assert source.count(before) == 1, before
            source = source.replace(before, after)
        self.program = subprocess.Popen(
            [sys.executable, "-I", "-c", STARTER, str(world.folder), *more],
            env={**world.env, "VOICE": source},
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self.said, self.pieces = [], []
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        world.addCleanup(self.close)

    def close(self):
        self.program.kill()
        self.program.wait()
        self.reader.join(HANGS)
        for one in (self.program.stdin, self.program.stdout, self.program.stderr):
            try:
                one.close()
            except OSError:
                # What was still to be written.
                pass

    def read(self):
        while True:
            head = self.program.stdout.read(3)
            if len(head) < 3:
                return
            kind, size = struct.unpack(">BH", head)
            data = self.program.stdout.read(size)
            if kind == SOUND:
                self.pieces.append(data)
            else:
                self.said.append(json.loads(data))

    def of(self, what):
        return [one for one in list(self.said) if one["type"] == what]

    def ready(self):
        until(lambda: self.of("ready") or self.of("problem"), "ready")
        assert self.of("ready"), self.said
        return self

    def sends(self, data):
        try:
            self.program.stdin.write(data)
            self.program.stdin.flush()
        except BrokenPipeError:
            code = self.program.wait(HANGS)
            raise AssertionError(f"it has ended with {code}: {self.said[-3:]}, {self.program.stderr.read()}") from None

    def ends(self):
        """Its code, and nothing that it complained about."""
        code = self.program.wait(HANGS)
        self.reader.join(HANGS)
        # What stays has none of its pipes open: the agent waits for their end.
        assert not self.reader.is_alive()
        assert self.program.stderr.read() == b""
        return code


class Case(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.folder, self.bin, home = (self.root / name for name in ("folder", "bin", "home"))
        self.folder.mkdir(mode=0o700)
        self.bin.mkdir()
        home.mkdir()
        for name in ("pulseaudio", "pacat", "parec", "pactl"):
            (self.bin / name).write_text(f"#!{sys.executable} -I\n{STAND_IN}")
            (self.bin / name).chmod(0o755)
        # By which all that this test starts is found again.
        self.mark = f"TRY={uuid.uuid4().hex}"
        self.env = {"PATH": str(self.bin), "HOME": str(home), "TRY": self.mark[4:], "PULSE_SINK": "theirs"}
        self.addCleanup(self.end_all)

    def running(self):
        """What this test has started and still runs, by its number: how it was started."""
        found = {}
        for one in Path("/proc").iterdir():
            if not one.name.isdigit() or int(one.name) == os.getpid():
                continue
            try:
                if self.mark.encode() in (one / "environ").read_bytes().split(b"\0"):
                    found[int(one.name)] = (one / "cmdline").read_bytes().replace(b"\0", b" ").decode()
            except OSError:
                pass
        return found

    def end_all(self):
        for pid in self.running():
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass

    def calls(self, name):
        """Each start of a stand-in: its number and its arguments."""
        try:
            lines = (self.bin / "calls").read_text().splitlines()
        except OSError:
            return []
        return [one[1:] for one in map(json.loads, lines) if one[0] == name]

    def mic(self):
        try:
            data = (self.bin / "mic").read_bytes()
        except OSError:
            return []
        return [data[at : at + PIECE] for at in range(0, len(data) // PIECE * PIECE, PIECE)]

    def sound(self):
        """What the microphone got besides silence."""
        return [one for one in self.mic() if any(one)]

    def stops(self, name):
        """The stand-in that was started last does nothing any more."""
        pid = self.calls(name)[-1][0]
        stop(pid)
        return pid


SHORT = [("KEEPS, IDLE = 30, 60", "KEEPS, IDLE = 2, 60")]


class Carrying(Case):
    def test_sound_goes_both_ways_as_it_is(self):
        page = Page(self).ready()
        # In parts that fit no record, and slowly enough that nothing is late.
        for number in range(12):
            data = record(SOUND, piece(number))
            for part in (data[:1], data[1:700], data[700:]):
                page.sends(part)
            until(lambda: len(self.sound()) > number, "a piece")
        self.assertEqual(self.sound(), [piece(number) for number in range(12)])
        until(lambda: len(page.pieces) > 5, "sound from Claude")
        self.assertEqual({len(one) for one in page.pieces}, {PIECE})
        numbers = [int.from_bytes(one[:4], "big") for one in page.pieces]
        self.assertTrue(all(one == number.to_bytes(4, "big") * 480 for one, number in zip(page.pieces, numbers)))
        self.assertEqual(numbers, sorted(set(numbers)))

    def test_a_phone_has_half_of_the_data(self):
        page = Page(self, more=["24000"]).ready()
        size = PIECE // 2
        # Of the other size there is nothing.
        page.sends(record(SOUND, piece(50)))
        for number in range(12):
            page.sends(record(SOUND, piece(number, size)))
            # Or the next ones could be late, and left out.
            until(lambda: piece(number, size) in (self.bin / "mic").read_bytes(), "the piece")
        until(lambda: self.heard_of_12(size), "all of them")
        until(lambda: len(page.pieces) > 5, "sound from Claude")
        self.assertEqual({len(one) for one in page.pieces}, {size})
        for name in ("pacat", "parec"):
            self.assertIn("--rate=24000", self.calls(name)[0][1])
        # Claude finds the same as ever.
        given = " ".join(self.calls("pulseaudio")[0][1])
        self.assertEqual((given.count("rate=48000"), given.count("24000")), (2, 0))

    def heard_of_12(self, size):
        """Whether the microphone had these pieces, each once and in their order."""
        data = (self.bin / "mic").read_bytes()
        pieces = [data[at : at + size] for at in range(0, len(data) // size * size, size)]
        return [one for one in pieces if any(one)] == [piece(number, size) for number in range(12)]

    def test_no_more_waits_for_a_phone_than_for_a_computer(self):
        held = {}
        for rate, size in ((48000, PIECE), (24000, PIECE // 2)):
            page = Page(self, more=[str(rate)]).ready()
            page.sends(record(SOUND, piece(0, size)))
            until(lambda: any((self.bin / "mic").read_bytes()), "the first piece")
            pid = self.stops("pacat")
            for number in range(60):
                page.sends(record(SOUND, piece(number, size)))
            page.sends(text(type="echo", at=1))
            until(lambda: page.of("echo"), "all is read")
            before = (self.bin / "mic").stat().st_size
            os.kill(pid, signal.SIGCONT)
            last = piece(59, size)
            until(lambda: (self.bin / "mic").read_bytes().endswith(last), "the last piece")
            held[rate] = ((self.bin / "mic").stat().st_size - before) / (2 * rate)
            page.close()
            (self.bin / "mic").unlink()
        self.assertLess(held[24000], 0.12)
        self.assertLess(held[24000], held[48000] + 0.02)

    def test_no_other_rate(self):
        page = Page(self, more=["8000"])
        self.assertNotEqual(page.program.wait(HANGS), 0)
        self.assertEqual(self.calls("pulseaudio"), [])

    def test_two_records_at_once_are_two(self):
        page = Page(self).ready()
        page.sends(record(SOUND, piece(0)) + record(SOUND, piece(1)) + text(type="echo", at=5))
        until(lambda: len(self.sound()) == 2 and page.of("echo"), "both and the echo")

    def test_it_is_ready_once_the_microphone_takes_silence(self):
        (self.bin / "full").touch()
        page = Page(self)
        until(lambda: self.calls("pacat"), "pacat")
        # It says nothing for as long as nothing is taken. This is no wait for something to happen.
        time.sleep(1)
        self.assertEqual(page.of("ready"), [])
        self.assertEqual(self.mic(), [])
        (self.bin / "full").unlink()
        page.ready()
        self.assertFalse(any(map(any, self.mic())))
        self.assertGreater(len(self.mic()), 3)

    def test_it_is_ready_once_it_hears_the_speaker(self):
        (self.bin / "deaf").touch()
        page = Page(self)
        until(lambda: len(self.mic()) > 40, "much silence")
        self.assertEqual(page.said, [])
        (self.bin / "deaf").unlink()
        page.ready()

    def test_sound_before_it_is_ready_is_left_out(self):
        page = Page(self)
        page.sends(record(SOUND, piece(7)) * 20)
        page.ready()
        page.sends(record(SOUND, piece(1)))
        until(self.sound, "the piece")
        self.assertEqual(self.sound(), [piece(1)])

    def test_silence_goes_on_only_until_the_page_sends(self):
        page = Page(self).ready()
        had, begin = len(self.mic()), time.monotonic()
        until(lambda: len(self.mic()) > had + 50, "more silence")
        # Not as quickly as it is taken here: no more than twice as much as is played.
        self.assertGreater(time.monotonic() - begin, 0.4)
        page.sends(record(SOUND, piece(0)))
        until(self.sound, "the piece")
        after = len(self.mic())
        time.sleep(0.5)
        self.assertLessEqual(len(self.mic()), after + 1)

    def test_all_input_is_read_and_late_sound_is_dropped_while_the_microphone_is_stuck(self):
        page = Page(self).ready()
        page.sends(record(SOUND, piece(0)))
        until(self.sound, "the first piece")
        pid = self.stops("pacat")
        # 20 MB: far more than all pipes hold. If it were not read, this would never end.
        many = 10_000
        sent = threading.Thread(
            target=lambda: page.sends(b"".join(record(SOUND, piece(n)) for n in range(1, many)) + text(type="echo", at=1)),
            daemon=True,
        )
        sent.start()
        sent.join(HANGS)
        self.assertFalse(sent.is_alive())
        until(lambda: page.of("echo"), "the echo")
        os.kill(pid, signal.SIGCONT)
        until(lambda: piece(many - 1) in self.sound(), "the last piece")
        # A pipe with two pieces, one that is half in it, and three that wait.
        self.assertLessEqual(len(self.sound()), 1 + 6)
        self.assertEqual(self.sound()[-3:], [piece(many - 3), piece(many - 2), piece(many - 1)])

    def test_what_waits_for_long_without_need_is_made_shorter(self):
        page = Page(self, [("STANDS = 10", "STANDS = 1")]).ready()
        page.sends(record(SOUND, piece(0)))
        until(self.sound, "the first piece")
        pid = self.stops("pacat")
        # From the third on one has waited all the time, which takes two of these times to be seen.
        for number in range(1, 4):
            page.sends(record(SOUND, piece(number)) + text(type="echo", at=number))
            until(lambda: len(page.of("echo")) == number, "it has been read")
            time.sleep(1.2)
        os.kill(pid, signal.SIGCONT)
        until(lambda: len(self.sound()) == 3, "what waited")
        page.sends(record(SOUND, piece(4)))
        until(lambda: piece(4) in self.sound(), "the next one")
        self.assertEqual(self.sound(), [piece(0), piece(1), piece(2), piece(4)])

    def test_a_page_that_takes_nothing_holds_up_nothing_and_gets_no_late_sound(self):
        page = Page(self).ready()
        until(lambda: page.pieces, "sound")
        goes_on = self.stops_reading(page)
        begin = int.from_bytes(page.pieces[-1][:4], "big")
        time.sleep(3)
        for number in range(3):
            page.sends(record(SOUND, piece(number)))
            until(lambda: piece(number) in self.sound(), "the microphone goes on")
        had = len(page.pieces)
        goes_on.set()
        until(lambda: len(page.pieces) > had + 20, "more sound")
        numbers = [int.from_bytes(one[:4], "big") for one in page.pieces]
        # Before the one that comes after what was left out: the pipes, and three.
        hole = next(n for n in range(1, len(numbers)) if numbers[n] > numbers[n - 1] + 1)
        self.assertGreater(numbers[hole], begin)
        self.assertLessEqual(numbers[hole - 1] - begin, 12)

    def test_echoes_do_not_pile_up_for_a_page_that_reads_none(self):
        page = Page(self).ready()
        goes_on = self.stops_reading(page)
        until(lambda: page.pieces, "sound")
        many = 20_000
        for _ in range(many // 100):
            page.sends(text(type="echo", at=1) * 100)
        # All of that is read, and the microphone goes on.
        page.sends(record(SOUND, piece(1)))
        until(self.sound, "the piece")
        goes_on.set()
        until(lambda: page.of("echo"), "some of them")
        page.program.stdin.close()
        self.assertEqual(page.ends(), 0)
        # The pipes hold some hundreds, on both sides.
        self.assertLess(len(page.of("echo")), many / 4)

    def stops_reading(self, page):
        """What lets it go on, when it is set."""
        goes_on = threading.Event()

        class Held(list):
            def append(self, one):
                super().append(one)
                goes_on.wait()

        self.addCleanup(goes_on.set)
        page.pieces = Held(page.pieces)
        return goes_on

    def test_the_echo_comes_back_and_what_is_unknown_is_left_out(self):
        page = Page(self).ready()
        page.sends(record(9, b"what") + record(TEXT, b"{") + record(TEXT, b"[1]") + record(TEXT, b"") + record(TEXT, b"\xff"))
        for at in (b"1e999", b"-1e999", b"NaN", b"1" + b"0" * 400):
            page.sends(record(TEXT, b'{"type": "echo", "at": ' + at + b"}"))
        page.sends(record(TEXT, b"[" * 60000) + text(type="used") + text(type="echo", at="now") + text(type="echo", at=True))
        page.sends(record(SOUND, b"x" * 960) + record(SOUND, b"") + record(SOUND, bytes(PIECE + 2)) + text(type="echo", at=12.5))
        until(lambda: page.of("echo"), "the echo")
        self.assertEqual(page.of("echo"), [{"type": "echo", "at": 12.5}])
        self.assertEqual(self.sound(), [])
        page.program.stdin.close()
        self.assertEqual(page.ends(), 0)

    def test_the_sound_programs_get_what_they_need_and_no_setting_of_others(self):
        Page(self).ready()
        (_, server), = self.calls("pulseaudio")
        self.assertIn("--disable-shm=yes", server)
        self.assertIn("-n", server)
        self.assertEqual(sum("norewinds=1" in one for one in server), 2)
        (_, mic), (_, ear) = self.calls("pacat")[0], self.calls("parec")[0]
        self.assertEqual((mic[2], ear[1]), ("mic_in", "speaker.monitor"))
        for one in (mic, ear):
            self.assertIn("--latency-msec=20", one)
        pid = self.calls("pacat")[0][0]
        env = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        self.assertEqual([one for one in env if one.startswith((b"PULSE_SINK", b"VOICE"))], [])

    def test_nothing_of_the_sound_is_written_anywhere(self):
        page = Page(self).ready()
        for number in range(5):
            page.sends(record(SOUND, piece(number)))
            until(lambda: len(self.sound()) > number, "a piece")
        until(lambda: len(page.pieces) > 5, "sound")
        files = [one for one in self.folder.rglob("*") if one.is_file()]
        self.assertEqual({one.name for one in files}, {"voice", "keeper"})
        self.assertLess(max(one.stat().st_size for one in files), 40)
        page.program.stdin.close()
        self.assertEqual(page.ends(), 0)


class Ending(Case):
    def servers(self):
        return [pid for pid, how in self.running().items() if "/pulseaudio" in how]

    def test_without_a_page_the_microphone_stays_for_a_while_and_then_all_is_gone(self):
        page = Page(self, SHORT).ready()
        server = self.servers()
        page.program.stdin.close()
        self.assertEqual(page.ends(), 0)
        left = self.running()
        self.assertTrue(set(server) <= set(left))
        self.assertFalse(any("/pacat" in how or "/parec" in how for how in left.values()), left)
        until(lambda: not self.running(), "all is gone")
        self.assertFalse((self.folder / "native").exists())

    def test_a_page_in_time_finds_the_same_microphone(self):
        first = Page(self).ready()
        server = self.servers()
        first.program.stdin.close()
        self.assertEqual(first.ends(), 0)
        second = Page(self).ready()
        self.assertEqual(self.servers(), server)
        second.sends(record(SOUND, piece(3)))
        until(self.sound, "its sound")

    def test_end_takes_the_microphone_away_at_once(self):
        page = Page(self).ready()
        page.sends(text(type="end"))
        self.assertEqual(page.ends(), 0)
        until(lambda: not self.running(), "all is gone")
        self.assertEqual(page.of("problem"), [])

    def test_a_program_that_is_killed_leaves_nothing(self):
        for how in (signal.SIGKILL, signal.SIGTERM):
            with self.subTest(how=how):
                page = Page(self, SHORT).ready()
                page.program.send_signal(how)
                page.program.wait(HANGS)
                until(lambda: not self.running(), "all is gone")

    def test_a_page_that_is_gone_ends_it(self):
        page = Page(self, SHORT).ready()
        # Only what it says is not read any more.
        nothing = os.open(os.devnull, os.O_RDONLY)
        os.dup2(nothing, page.program.stdout.fileno())
        os.close(nothing)
        self.assertEqual(page.program.wait(HANGS), 0)

    def test_microphone_and_speaker_go_with_what_keeps_them(self):
        page = Page(self).ready()
        keeper = int((self.folder / "keeper").read_text().split()[0])
        os.kill(keeper, signal.SIGKILL)
        self.assertEqual(page.ends(), 1)
        self.assertEqual(page.of("problem"), [{"type": "problem", "word": "sound"}])
        until(lambda: not self.running(), "all is gone")

    def test_a_sound_program_that_ends_is_a_problem(self):
        for name in ("pulseaudio", "pacat", "parec"):
            with self.subTest(name=name):
                page = Page(self, SHORT).ready()
                os.kill(self.calls(name)[-1][0], signal.SIGKILL)
                self.assertEqual(page.ends(), 1)
                self.assertEqual(page.of("problem"), [{"type": "problem", "word": "sound"}])
                until(lambda: not self.running(), "all is gone")

    def test_a_microphone_that_ends_with_something_left_in_its_pipe_is_a_problem(self):
        page = Page(self, SHORT).ready()
        pid = self.stops("pacat")

        def waits():
            pipe = os.open(f"/proc/{pid}/fd/0", os.O_RDONLY | os.O_NONBLOCK)
            try:
                return int.from_bytes(fcntl.ioctl(pipe, 0x541B, bytes(4)), sys.byteorder)
            finally:
                # Or it would have a reader still.
                os.close(pipe)

        until(waits, "a piece in the pipe")
        os.kill(pid, signal.SIGKILL)
        self.assertEqual(page.ends(), 1)
        self.assertEqual(page.of("problem"), [{"type": "problem", "word": "sound"}])

    def test_a_server_that_hangs_is_replaced_also_if_its_keeper_does(self):
        for both in (False, True):
            with self.subTest(both=both):
                page = Page(self).ready()
                stuck = self.servers()
                page.program.stdin.close()
                self.assertEqual(page.ends(), 0)
                # As one that hangs: it does not end when it is asked to either.
                stop(stuck[0])
                if both:
                    stop(int((self.folder / "keeper").read_text().split()[0]))
                (self.folder / "native").unlink()
                Page(self).ready()
                self.assertNotEqual(self.servers(), stuck)
                self.assertEqual(len(self.servers()), 1)


class TakingOver(Case):
    def test_a_new_one_ends_the_one_before(self):
        first = Page(self).ready()
        server = self.calls("pulseaudio")
        second = Page(self).ready()
        self.assertEqual(first.ends(), 1)
        self.assertEqual(first.said[-1], {"type": "problem", "word": "taken"})
        self.assertEqual(self.calls("pulseaudio"), server)
        second.sends(record(SOUND, piece(2)))
        until(self.sound, "its sound")
        until(lambda: len(self.running()) == 5, "one of each, and the keeper")

    def test_one_that_hangs_is_ended_too(self):
        first = Page(self).ready()
        stop(first.program.pid)
        Page(self).ready()
        self.assertEqual(first.program.wait(HANGS), -signal.SIGKILL)

    def test_of_many_at_once_one_stays(self):
        # On a slow machine they need longer than one has: that is not what is looked at.
        pages = [Page(self, [("LONGEST = 15", "LONGEST = 50")]) for _ in range(5)]
        until(lambda: sum(page.program.poll() is None for page in pages) == 1, "one stays")
        stays, = (page for page in pages if page.program.poll() is None)
        stays.ready()
        for page in pages:
            if page is not stays:
                self.assertEqual(page.ends(), 1)
                self.assertEqual(page.said[-1], {"type": "problem", "word": "taken"})
        self.assertEqual(sum("/pulseaudio" in how for how in self.running().values()), 1)

    def test_a_number_that_somebody_else_has_now_is_left_alone(self):
        other = subprocess.Popen(["sleep", "600"])
        self.addCleanup(other.wait)
        self.addCleanup(other.kill)
        first = Page(self).ready()
        (self.folder / "voice").write_text(f"{other.pid} 12345\n")
        second = Page(self, [("LONGEST = 15", "LONGEST = 4")])
        until(lambda: second.of("problem"), "it gives up")
        self.assertEqual(second.of("problem"), [{"type": "problem", "word": "busy"}])
        self.assertIsNone(other.poll())
        self.assertIsNone(first.program.poll())


class Users(Case):
    def program(self, name, env=None):
        """One that is called so, as far as others can see."""
        code = f"import ctypes, time; ctypes.CDLL(None).prctl(15, {name!r}.encode()); print(flush=True); time.sleep(600)"
        program = subprocess.Popen([sys.executable, "-I", "-c", code], stdout=subprocess.PIPE, env=env)
        self.addCleanup(program.stdout.close)
        self.addCleanup(program.wait)
        self.addCleanup(program.kill)
        program.stdout.readline()
        return program.pid

    def has(self, what, *pids):
        streams = [{"index": n, "client": "4", "properties": {"application.process.id": str(pid)}} for n, pid in enumerate(pids)]
        streams.append({"index": 90, "client": None, "properties": {}})
        put = self.bin / "put"
        put.write_text(json.dumps(streams))
        put.rename(self.bin / what)

    def test_it_says_who_has_the_sound_open_when_that_changes(self):
        page = Page(self).ready()
        said = []

        def comes(claude, others):
            said.append({"type": "users", "claude": claude, "others": others, "terminals": []})
            until(lambda: page.of("users") == said, f"{said[-1]}, and not {page.of('users')}")

        comes(0, 0)
        # It has looked again by then.
        time.sleep(2.5)
        nowhere = {}
        claude, second, one, two = (self.program(name, nowhere) for name in ("claude", "claude", "arecord", "sox"))
        self.has("sink-inputs", claude)
        comes(1, 0)
        # Its own two are never others, and one with two streams is one.
        self.has("source-outputs", claude, one, one, two, self.calls("parec")[0][0], self.calls("pacat")[0][0])
        comes(1, 2)
        # One that has both open is one.
        self.has("source-outputs", claude)
        comes(1, 0)
        self.has("source-outputs", claude, second)
        comes(2, 0)
        self.has("sink-inputs", one)
        self.has("source-outputs", two)
        comes(0, 1)
        (self.bin / "source-outputs").write_text("no JSON")
        time.sleep(2.5)
        self.has("source-outputs")
        comes(0, 0)

    def test_it_says_in_which_terminals_these_claudes_run(self):
        page = Page(self).ready()
        one, two = (f"{n}0000000-0000-4000-8000-00000000000{n}" for n in "ab")

        def claude(tmux):
            return self.program("claude", {"TMUX": tmux})

        def comes(claudes, *terminals):
            now = {"type": "users", "claude": claudes, "others": 0, "terminals": list(terminals)}
            until(lambda: page.of("users")[-1:] == [now], f"{now}, and not {page.of('users')}")

        first, second = claude(f"/tmp/tmux-1000/triple-c-{one},12,0"), claude(f"/tmp/tmux-1000/triple-c-{two},13,0")
        self.has("source-outputs", second, first)
        comes(2, one, two)
        # As many, but another one.
        self.has("source-outputs", first)
        comes(1, one)
        self.has("source-outputs", second)
        comes(1, two)
        # In a tmux that somebody has started there, or nowhere, as in an editor. Two in one count once.
        others = [claude(f"/tmp/tmux-1000/{name},14,0") for name in ("default", "triple-c-1", f"triple-c-{one.upper()}")]
        self.has("source-outputs", second, claude(f"/tmp/tmux-1000/triple-c-{two},13,1"), self.program("claude", {}), *others)
        comes(6, two)
        # Another program in a terminal is no Claude of it.
        self.has("source-outputs", self.program("sox", {"TMUX": f"/tmp/tmux-1000/triple-c-{one},12,0"}))
        until(lambda: page.of("users")[-1] == {"type": "users", "claude": 0, "others": 1, "terminals": []}, "no Claude")
        # Not more than there is room for.
        many = [f"{n:08x}-0000-4000-8000-000000000000" for n in range(12)]
        self.has("source-outputs", *(claude(f"/tmp/tmux-1000/triple-c-{one},12,0") for one in many))
        comes(12, *many[:8])

    def test_it_says_which_claude_is_installed(self):
        self.assertIsNone(Page(self).ready().of("ready")[0]["claude"])
        home = Path(self.env["HOME"])
        program = home / ".local/share/claude/versions/9.8.76"
        program.parent.mkdir(parents=True)
        program.touch()
        (home / ".local/bin").mkdir()
        (home / ".local/bin/claude").symlink_to(program)
        self.assertEqual(Page(self).ready().of("ready")[0]["claude"], "9.8.76")


class Problems(Case):
    def ends_with(self, word, changes=()):
        page = Page(self, changes)
        self.assertEqual(page.ends(), 1)
        self.assertEqual(page.said, [{"type": "problem", "word": word}])
        until(lambda: not self.running(), "all is gone")

    def test_programs_that_are_missing(self):
        (self.bin / "parec").unlink()
        self.ends_with("missing")

    def test_a_folder_that_is_not_its_own(self):
        for change in (lambda: self.folder.chmod(0o750), self.folder.rmdir, lambda: self.folder.symlink_to(self.bin)):
            change()
            self.ends_with("folder")

    def test_a_server_that_does_not_start(self):
        (self.bin / "fails").touch()
        self.ends_with("sound", [("LONGEST = 15", "LONGEST = 3")])


if __name__ == "__main__":
    unittest.main(verbosity=2)
