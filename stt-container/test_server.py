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

    def transcribe(self, path, **how):
        self.calls.append(how)
        self.path = path
        self.heard.append(pathlib.Path(path).read_bytes())
        if self.fails:
            raise ValueError("this is no sound")
        info = types.SimpleNamespace(language=how.get("language", "de"))
        return self.pieces(), info

    def pieces(self):
        self.at_once += 1
        self.most_at_once = max(self.most_at_once, self.at_once)
        try:
            for number in range(self.segments):
                if not self.go_on.acquire(timeout=PATIENCE):
                    raise TimeoutError("the test let nobody go on")
                self.given += 1
                yield types.SimpleNamespace(text=f" word{number}")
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

    def __init__(self, port, fields, sound=SOUND):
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

    def health(self):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=PATIENCE)
        connection.request("GET", "/health")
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
        self.assertEqual(self.model.calls, [{"vad_filter": True}, {}])

    def test_the_file_is_gone_afterwards(self):
        self.lets_go_on(2)
        self.ask().answer()
        self.assertFalse(os.path.exists(self.model.path))
        self.model.fails = True
        self.assertEqual(self.ask().answer()[0], 500)
        self.assertFalse(os.path.exists(self.model.path))
        # And it goes on.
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

    def test_a_caller_that_stays_gets_all_of_it(self):
        self.model.segments = 20
        asked = self.ask()
        for _ in range(20):
            self.lets_go_on(1)
            time.sleep(0.1)
        self.assertEqual(len(asked.answer()[1]["text"].split()), 20)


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


if __name__ == "__main__":
    unittest.main()
