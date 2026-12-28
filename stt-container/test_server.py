"""Tests of server.py, with a model that is none: nothing is fetched.

They run in the image, since they are about what is installed there:

    docker build -t stt-test stt-container
    docker create --name stt-test stt-test python -m unittest -v app.test_server
    docker cp stt-container/test_server.py stt-test:/app/ && docker start -a stt-test
"""

import asyncio
import http.client
import json
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
import unittest.mock

import uvicorn

from app import server

SOUND = b"RIFF, or so"
PATIENCE = 20


class Model:
    """Gives `segments` pieces, for each of which it waits for `go_on`."""

    def __init__(self, segments=2):
        self.segments = segments
        self.calls = []
        self.heard = []
        self.given = 0
        self.at_once = 0
        self.most_at_once = 0
        self.go_on = threading.Semaphore(0)
        self.fails = False
        # Like noise: it works on each piece, and has nothing to say of any.
        self.is_noise = False
        # How often each piece says the same, as Whisper measures it.
        self.repeats = [1.2]

    def encode(self, features):
        return features

    def transcribe(self, sound, **how):
        self.calls.append(how)
        self.heard.append(sound.read())
        if self.fails:
            raise ValueError("this is no sound")
        info = types.SimpleNamespace(language=how.get("language", "de"))
        return self.pieces(), info

    def pieces(self):
        self.at_once += 1
        self.most_at_once = max(self.most_at_once, self.at_once)
        try:
            for number in range(self.segments):
                # Longer than any test waits, or it would look as if the work was given up.
                if not self.go_on.acquire(timeout=3 * PATIENCE):
                    raise TimeoutError("the test let nobody go on")
                self.encode(number)
                self.given += 1
                if self.is_noise:
                    continue
                repeats = self.repeats[number % len(self.repeats)]
                yield types.SimpleNamespace(text=f" word{number}", compression_ratio=repeats)
        finally:
            self.at_once -= 1


def until(what, true):
    end = time.monotonic() + PATIENCE
    while not true():
        if time.monotonic() > end:
            raise AssertionError(f"it never was so: {what}")
        time.sleep(0.02)


class Asked:
    """A request whose answer can be waited for, or not."""

    def __init__(self, port, fields, sound=SOUND, token=None):
        parts = [
            f'--edge\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode()
            for name, value in fields.items()
        ]
        parts.append(
            b'--edge\r\nContent-Disposition: form-data; name="file"; filename="a.wav"\r\n'
            b"Content-Type: audio/wav\r\n\r\n" + sound + b"\r\n--edge--\r\n"
        )
        self.connection = http.client.HTTPConnection("127.0.0.1", port, timeout=PATIENCE)
        kind = {"Content-Type": "multipart/form-data; boundary=edge"}
        if token:
            kind["Authorization"] = f"Bearer {token}"
        self.connection.request("POST", "/transcribe", b"".join(parts), kind)

    def answer(self):
        response = self.connection.getresponse()
        body = response.read()
        self.connection.close()
        return response.status, json.loads(body) if response.status == 200 else body

    def leave(self):
        self.connection.close()


class Serves(unittest.TestCase):
    def setUp(self):
        os.environ.pop("WHISPER_MODEL", None)
        os.environ.pop("WHISPER_PINNED", None)
        # Each test has an event loop of its own.
        server.work = asyncio.Lock()
        self.model = Model()
        self.loaded = []

        def load(*given, **how):
            self.loaded.append((given, how))
            return self.model

        server.WhisperModel = load
        config = uvicorn.Config(server.app, host="127.0.0.1", port=0, log_level="warning")
        self.server = uvicorn.Server(config)
        self.thread = threading.Thread(target=self.server.run)
        self.thread.start()
        until("it serves", lambda: self.server.started)
        self.port = self.server.servers[0].sockets[0].getsockname()[1]

    def tearDown(self):
        for _ in range(1000):
            self.model.go_on.release()
        self.server.should_exit = True
        self.thread.join(PATIENCE)

    def ask(self, sound=SOUND, **fields):
        return Asked(self.port, fields, sound)

    def lets_go_on(self, count):
        for _ in range(count):
            self.model.go_on.release()

    def health(self, token=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=PATIENCE)
        connection.request("GET", "/health", headers={"Authorization": f"Bearer {token}"} if token else {})
        body = connection.getresponse().read()
        connection.close()
        return json.loads(body)

    def test_the_desktop_request_is_answered_as_before(self):
        self.lets_go_on(4)
        self.assertEqual(self.ask().answer(), (200, {"text": "word0  word1", "language": "de"}))
        status, answer = self.ask(language="en").answer()
        self.assertEqual((status, answer["language"]), (200, "en"))
        # Without anything that it did not ask for.
        self.assertEqual(self.model.calls, [{}, {"language": "en"}])
        self.assertEqual(self.model.heard, [SOUND, SOUND])

    def test_without_a_name_the_model_is_tiny(self):
        self.assertEqual(self.loaded, [(("tiny",), {"device": "cpu", "compute_type": "int8"})])

    def test_vad_is_passed_on(self):
        self.lets_go_on(4)
        self.assertEqual(self.ask(vad="true").answer()[0], 200)
        self.assertEqual(self.ask(vad="false").answer()[0], 200)
        # One try for each piece: with noise the others would take most of the time.
        self.assertEqual(self.model.calls, [{"vad_filter": True, "temperature": 0}, {}])

    def test_what_repeats_itself_is_not_left_out_but_marked(self):
        self.model.segments = 3
        whole = {"text": "word0  word1  word2", "language": "de"}
        for repeats, is_doubtful in [([1.2, 9.0, 1.2], True), ([28.0], True), ([1.2, 2.4, 1.2], False)]:
            self.model.repeats = repeats
            self.lets_go_on(6)
            self.assertEqual(self.ask(vad="true").answer(), (200, {**whole, "doubtful": is_doubtful}))
            # The desktop gets what it always got.
            self.assertEqual(self.ask().answer(), (200, whole))

    def test_a_recording_is_in_no_file_that_could_be_left(self):
        # Larger than what the server itself keeps in memory of a request.
        sound = SOUND * 300_000
        before = set(os.listdir(tempfile.gettempdir()))
        asked = self.ask(sound)
        until("it works", lambda: self.model.at_once == 1)
        self.assertEqual(self.model.heard, [sound])
        self.assertEqual(set(os.listdir(tempfile.gettempdir())), before)
        self.lets_go_on(2)
        self.assertEqual(asked.answer()[0], 200)

    def test_after_a_recording_that_is_none_it_goes_on(self):
        self.model.fails = True
        self.assertEqual(self.ask().answer()[0], 500)
        self.model.fails = False
        self.lets_go_on(2)
        self.assertEqual(self.ask().answer()[0], 200)

    def test_health_answers_while_it_works(self):
        asked = self.ask()
        until("it works", lambda: self.model.at_once == 1)
        self.assertEqual(self.health(), {"status": "ok", "model": "tiny"})
        self.assertEqual(self.model.given, 0)
        self.lets_go_on(2)
        self.assertEqual(asked.answer()[0], 200)

    def test_two_are_worked_on_one_after_the_other(self):
        first = self.ask()
        until("it works", lambda: self.model.at_once == 1)
        second = self.ask()
        time.sleep(1)
        self.assertEqual(len(self.model.calls), 1)
        self.lets_go_on(4)
        self.assertEqual((first.answer()[0], second.answer()[0]), (200, 200))
        self.assertEqual(self.model.most_at_once, 1)

    def test_nobody_waits_so_the_work_ends(self):
        self.model.segments = 100
        first = self.ask()
        self.lets_go_on(2)
        until("two are there", lambda: self.model.given == 2)
        waits, last = self.ask(b"waits"), self.ask(b"last")
        time.sleep(0.5)
        first.leave()
        waits.leave()
        time.sleep(3)
        # Whoever comes next has not to wait for the other 98.
        self.lets_go_on(2)
        until("the last is worked on", lambda: b"last" in self.model.heard)
        self.assertLessEqual(self.model.given, 4)
        self.assertNotIn(b"waits", self.model.heard)
        self.model.segments = 1
        last.leave()

    def test_noise_ends_with_its_sender_too(self):
        self.model.segments = 1000
        self.model.is_noise = True
        first = self.ask(vad="true")
        self.lets_go_on(2)
        until("two are there", lambda: self.model.given == 2)
        first.leave()
        time.sleep(3)
        # Two more would be enough to notice. The next one needs no more than its own.
        self.lets_go_on(2)
        until("nothing is worked on", lambda: self.model.at_once == 0)
        self.assertLessEqual(self.model.given, 4)
        self.model.segments = 1
        self.lets_go_on(1)
        self.assertEqual(self.ask(vad="true").answer()[1]["text"], "")

    def test_one_that_takes_too_long_is_given_up(self):
        self.model.segments = 1000
        self.model.is_noise = True
        with unittest.mock.patch.object(server, "LONGEST", 2):
            asked = self.ask(vad="true")
            self.lets_go_on(1)
            until("one is there", lambda: self.model.given == 1)
            time.sleep(2.5)
            self.lets_go_on(2)
            self.assertEqual(asked.answer()[0], 504)
            # The desktop has asked for no such thing, and its recordings can be longer.
            self.model.segments = 3
            asked = self.ask()
            until("it works", lambda: self.model.at_once == 1)
            time.sleep(2.5)
            self.lets_go_on(3)
            self.assertEqual(asked.answer()[0], 200)

    def test_a_caller_that_stays_gets_all_of_it(self):
        self.model.segments = 20
        asked = self.ask()
        for _ in range(20):
            self.lets_go_on(1)
            time.sleep(0.1)
        self.assertEqual(len(asked.answer()[1]["text"].split()), 20)

    def test_with_a_secret_only_whoever_has_it_is_let_in(self):
        good = "not-a-real-secret"
        with unittest.mock.patch.object(server, "TOKEN", good):
            for token in (None, "another-made-up-one", good[:-1], good + "x", good.upper()):
                asked = Asked(self.port, {}, token=token)
                self.assertEqual(asked.answer()[0], 401)
                self.assertEqual(self.health(token), {"status": "ok", "model": "tiny", "token": "wrong"})
            self.assertEqual(self.model.calls, [])
            # Nothing of the recording is waited for.
            with socket.create_connection(("127.0.0.1", self.port), timeout=PATIENCE) as wire:
                wire.sendall(b"POST /transcribe HTTP/1.1\r\nHost: stt\r\nContent-Length: 500\r\n\r\n")
                self.assertIn(b" 401 ", wire.recv(100))
            self.lets_go_on(2)
            self.assertEqual(Asked(self.port, {}, token=good).answer()[0], 200)
            self.assertEqual(self.health(good)["token"], "good")

    def test_a_short_secret_is_refused_at_the_start(self):
        environment = {**os.environ, "STT_TOKEN": "too-short"}
        started = subprocess.run([sys.executable, "-c", "from app import server"], env=environment, capture_output=True, text=True)
        self.assertNotEqual(started.returncode, 0)
        self.assertIn("STT_TOKEN must have", started.stderr)
        self.assertNotIn("too-short", started.stderr)


class Pinned(unittest.TestCase):
    """What is fetched for WHISPER_PINNED."""

    def setUp(self):
        place = tempfile.TemporaryDirectory()
        self.addCleanup(place.cleanup)
        self.place = pathlib.Path(place.name)
        self.asked = []

        def download(name, revision):
            self.asked.append((name, revision))
            return str(self.place)

        (self.place / "model.bin").write_bytes(b"model")
        good = "9372c470eeadd5ecd9c3c74c2b3cb633f8e2f2fad799250a0f70d652b6b825e4"
        for name, value in [
            ("download_model", download),
            ("PINNED", {"small": ("0123abcd", {"model.bin": good})}),
        ]:
            patch = unittest.mock.patch.object(server, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def test_a_model_comes_by_revision_and_is_compared(self):
        self.assertEqual(server.fetched("small"), str(self.place))
        self.assertEqual(self.asked, [("small", "0123abcd")])

    def test_one_that_is_another_is_refused(self):
        (self.place / "model.bin").write_bytes(b"another")
        with self.assertRaisesRegex(RuntimeError, "model.bin"):
            server.fetched("small")

    def test_a_file_that_nobody_compared_is_refused(self):
        (self.place / "vocabulary.json").write_bytes(b"more")
        with self.assertRaisesRegex(RuntimeError, "vocabulary.json"):
            server.fetched("small")

    def test_one_without_a_pin_is_refused(self):
        with self.assertRaisesRegex(RuntimeError, "WHISPER_MODEL"):
            server.fetched("somebody/else")
        self.assertEqual(self.asked, [])


class Names:
    """Stands in for the name server: notes what is asked for, and says that all of it is
    this machine itself, where nobody answers."""

    PLACE = pathlib.Path("/etc/resolv.conf")

    def __enter__(self):
        self.asked = set()
        self.before = self.PLACE.read_text()
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(("127.0.0.1", 53))
        self.thread = threading.Thread(target=self.answer)
        self.thread.start()
        self.PLACE.write_text("nameserver 127.0.0.1\n")
        return self

    def __exit__(self, *_):
        self.PLACE.write_text(self.before)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as last:
            last.sendto(b"", ("127.0.0.1", 53))
        self.thread.join(PATIENCE)
        self.socket.close()

    def answer(self):
        while True:
            question, whoever = self.socket.recvfrom(512)
            if not question:
                return
            at, words = 12, []
            while question[at]:
                words.append(question[at + 1 : at + 1 + question[at]].decode())
                at += 1 + question[at]
            self.asked.add(".".join(words))
            is_v4 = question[at + 1 : at + 3] == b"\0\1"
            head = question[:2] + b"\x81\x80\0\1" + bytes([0, is_v4]) + bytes(4)
            found = b"\xc0\x0c\0\1\0\1" + bytes(4) + b"\0\4\x7f\0\0\1" if is_v4 else b""
            self.socket.sendto(head + question[12 : at + 5] + found, whoever)


def others():
    """The addresses that connections of this container lead to, but for itself."""
    found = set()
    for name, here in [("tcp", ("0100007F",)), ("tcp6", ("0" * 24 + "01000000",))]:
        for line in pathlib.Path("/proc/net", name).read_text().splitlines()[1:]:
            address = line.split()[2].split(":")[0]
            if address.strip("0") and address not in here and not address.endswith("0100007F"):
                found.add(address)
    return found


class SpeaksToNobody(unittest.TestCase):
    """What looks for speech is really used here: the one that would tell its maker."""

    WORK = """
import numpy, sys, time
from faster_whisper.vad import get_speech_timestamps
noise = numpy.random.default_rng(1).normal(0, 0.1, 16000 * 20).astype("float32")
get_speech_timestamps(noise)
assert "onnxruntime" in sys.modules
time.sleep(float(sys.argv[1]))
"""

    def spoken_to(self, seconds, **more):
        """Which names it asks for, and which addresses it speaks to."""
        addresses = set()
        with Names() as names:
            command = [sys.executable, "-c", self.WORK, str(seconds)]
            work = subprocess.Popen(command, env={**os.environ, **more})
            end = time.monotonic() + seconds + 60
            while work.poll() is None and time.monotonic() < end:
                addresses |= others()
                time.sleep(0.1)
            work.kill()
            self.assertEqual(work.wait(), 0)
        return names.asked, addresses

    def test_a_question_would_be_noticed(self):
        with Names() as names:
            ask = "import socket; print(socket.gethostbyname('somebody.example'))"
            said = subprocess.check_output([sys.executable, "-c", ask], text=True)
        self.assertEqual((said.strip(), names.asked), ("127.0.0.1", {"somebody.example"}))

    def test_nobody_is_told_that_it_works(self):
        self.assertEqual(self.spoken_to(40), (set(), set()))


if __name__ == "__main__":
    unittest.main()
