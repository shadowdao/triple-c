"""Tests of server.py: most with a model that is none, some with the real one.

They run in the image, as root since they stand in for the name server:

    docker build -t tts-test tts-container
    docker create --name tts-test --user 0 --network none tts-test python -m unittest -v app.test_server
    docker cp tts-container/test_server.py tts-test:/app/ && docker start -a tts-test
"""

import http.client
import io
import json
import logging
import os
import pathlib
import socket
import subprocess
import sys
import threading
import time
import unittest
import unittest.mock

import numpy
import soundfile
import uvicorn

from app import server

PATIENCE = 20
TOKEN = "not-a-real-secret"
SAID = "The heron has landed."


class Model:
    """Gives a second of sound for each word, for each of which it waits for `go_on`."""

    def __init__(self):
        self.spoken = []
        self.ended = []
        self.at_once = 0
        self.most_at_once = 0
        self.go_on = threading.Semaphore(0)
        self.fails = False

    def get_voices(self):
        return ["am_fenrir", "ef_dora", "jf_alpha", "zm_yunxi", "bf_emma"]

    def create(self, text, voice, lang):
        if text == "Ready.":
            return numpy.zeros(2400, "float32"), 24000
        self.spoken.append((text, voice, lang))
        self.at_once += 1
        self.most_at_once = max(self.most_at_once, self.at_once)
        try:
            if self.fails:
                raise ValueError(f"nothing can be made of {text!r}")
            for _ in text.split():
                while not self.go_on.acquire(timeout=0.02):
                    # As the real one does it.
                    if server.Session.of_thread.options.terminate:
                        self.ended.append(text)
                        raise RuntimeError("it was ended")
            seconds = numpy.arange(24000 * len(text.split())) / 24000
            return (0.5 * numpy.sin(seconds * 2000)).astype("float32"), 24000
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

    def __init__(self, port, method, path, body=None, token=None):
        self.connection = http.client.HTTPConnection("127.0.0.1", port, timeout=3 * PATIENCE)
        headers = {"Authorization": f"Bearer {token}"} if token else {}
        self.connection.request(method, path, body, headers)

    def answer(self):
        response = self.connection.getresponse()
        body = response.read()
        self.connection.close()
        return response.status, response.headers["content-type"], body

    def leave(self):
        self.connection.close()


class Lines(logging.Handler):
    def __init__(self):
        super().__init__()
        self.all = []

    def emit(self, record):
        self.all.append(self.format(record))


class Server(unittest.TestCase):
    settings = {}

    def load(self, threads):
        self.model = Model()
        return self.model

    def setUp(self):
        environment = unittest.mock.patch.dict(os.environ, self.settings)
        environment.start()
        self.addCleanup(environment.stop)
        loading = unittest.mock.patch.object(server, "load", self.load)
        loading.start()
        self.addCleanup(loading.stop)
        self.lines = Lines()
        logging.getLogger().addHandler(self.lines)
        self.addCleanup(logging.getLogger().removeHandler, self.lines)
        config = uvicorn.Config(server.app, host="127.0.0.1", port=0, log_config=None)
        self.server = uvicorn.Server(config)
        self.thread = threading.Thread(target=self.server.run)
        self.thread.start()
        until("it serves", lambda: self.server.started)
        self.port = self.server.servers[0].sockets[0].getsockname()[1]

    def tearDown(self):
        self.lets_go_on(1000)
        self.server.should_exit = True
        self.thread.join(PATIENCE)

    def lets_go_on(self, count):
        for _ in range(count):
            self.model.go_on.release()

    def says(self, text=SAID, voice="am_fenrir", token=None):
        return Asked(self.port, "POST", "/speech", json.dumps({"text": text, "voice": voice}), token)

    def gets(self, path, token=None):
        status, _, body = Asked(self.port, "GET", path, token=token).answer()
        return status, json.loads(body)


class Serves(Server):
    def test_a_text_becomes_an_mp3(self):
        self.lets_go_on(4)
        status, kind, sound = self.says().answer()
        self.assertEqual((status, kind), (200, "audio/mpeg"))
        self.assertEqual(self.model.spoken, [(SAID, "am_fenrir", "en-us")])
        made, rate = soundfile.read(io.BytesIO(sound))
        self.assertEqual(soundfile.info(io.BytesIO(sound)).format, "MP3")
        # With the pause that a sentence ends with, for which nobody sees the next one here.
        self.assertAlmostEqual(len(made) / rate, 4.25, delta=0.1)
        self.assertGreater(abs(made).max(), 0.4)
        self.assertLess(abs(made[-int(rate * 0.15) :]).max(), 0.05)
        # Within a sentence it is shorter.
        self.lets_go_on(1)
        made, rate = soundfile.read(io.BytesIO(self.says("So,").answer()[2]))
        self.assertAlmostEqual(len(made) / rate, 1.1, delta=0.1)

    def test_only_voices_whose_language_is_read_well_are_offered(self):
        voices = [
            {"id": "am_fenrir", "name": "Fenrir", "language": "en-US"},
            {"id": "bf_emma", "name": "Emma", "language": "en-GB"},
            {"id": "ef_dora", "name": "Dora", "language": "es-ES"},
        ]
        self.assertEqual(self.gets("/voices"), (200, {"voices": voices}))
        self.assertEqual(self.says(voice="jf_alpha").answer()[0], 404)
        self.lets_go_on(1)
        self.assertEqual(self.says("Hola.", "ef_dora").answer()[0], 200)
        self.assertEqual(self.model.spoken, [("Hola.", "ef_dora", "es")])

    def test_what_is_no_text_is_refused(self):
        wrong = [b"", b"{", b"[]", b"3", b'{"text": "a"}', b'{"text": 3, "voice": "am_fenrir"}', b'{"text": "a", "voice": []}']
        # So deep that Python gives up.
        wrong.append(b"[" * 16_000)
        for body in wrong:
            self.assertEqual(Asked(self.port, "POST", "/speech", body).answer()[0], 422, body[:20])
        self.assertEqual(self.says("a" * 1001).answer()[0], 413)
        long = b" " * 20_000 + b'{"text": "a", "voice": "am_fenrir"}'
        self.assertEqual(Asked(self.port, "POST", "/speech", long).answer()[0], 413)
        self.assertEqual(self.model.spoken, [])
        self.assertEqual(self.lines.all, [])

    def test_health_answers_while_it_works(self):
        asked = self.says()
        until("it works", lambda: self.model.at_once == 1)
        about = {"status": "ok", "model": "kokoro-v1.0.int8", "api": 1, "token": "none", "at_once": 1}
        status, found = self.gets("/health")
        self.assertEqual((status, {**found, **about}), (200, found))
        self.assertGreaterEqual(found["threads"], 1)
        self.lets_go_on(4)
        self.assertEqual(asked.answer()[0], 200)

    def test_two_are_worked_on_one_after_the_other(self):
        first = self.says("one")
        until("it works", lambda: self.model.at_once == 1)
        second = self.says("two")
        time.sleep(0.5)
        self.assertEqual(len(self.model.spoken), 1)
        self.lets_go_on(2)
        self.assertEqual((first.answer()[0], second.answer()[0]), (200, 200))
        self.assertEqual(self.model.most_at_once, 1)

    def test_nobody_listens_so_the_work_ends(self):
        first = self.says("one two three")
        until("it works", lambda: self.model.at_once == 1)
        waits, last = self.says("waits"), self.says("last")
        speaks = server.app.state.speaks
        until("both wait", lambda: speaks.waiting == 2)
        waits.leave()
        until("one does not wait any more", lambda: speaks.waiting == 1)
        first.leave()
        # In the middle of a word.
        until("the last is worked on", lambda: [one[0] for one in self.model.spoken][1:] == ["last"])
        self.assertEqual(self.model.ended, ["one two three"])
        self.lets_go_on(1)
        self.assertEqual(last.answer()[0], 200)

    def test_too_many_do_not_wait_and_nobody_waits_for_long(self):
        with unittest.mock.patch.object(server, "WAIT", 4):
            first = self.says("one")
            until("it works", lambda: self.model.at_once == 1)
            speaks = server.app.state.speaks
            waiting = []
            for count in range(1, 9):
                waiting.append(self.says("waits"))
                until("it waits", lambda: speaks.waiting == count)
            self.assertEqual(self.says("one too many").answer()[0], 503)
            # At once.
            self.assertEqual(speaks.waiting, 8)
            self.assertEqual([one.answer()[0] for one in waiting], [503] * 8)
            self.assertEqual(speaks.waiting, 0)
            self.lets_go_on(2)
            self.assertEqual(first.answer()[0], 200)
            self.assertEqual(self.says("next").answer()[0], 200)
        self.assertEqual([one[0] for one in self.model.spoken], ["one", "next"])

    def test_one_that_takes_too_long_is_given_up(self):
        with unittest.mock.patch.object(server, "LONGEST", 1):
            self.assertEqual(self.says().answer()[0], 504)
            self.assertEqual(self.model.ended, [SAID])
        self.lets_go_on(1)
        self.assertEqual(self.says("next").answer()[0], 200)

    def test_what_is_said_is_in_no_log(self):
        self.model.fails = True
        self.assertEqual(self.says().answer()[0], 500)
        self.model.fails = False
        left = self.says()
        until("it works", lambda: self.model.at_once == 1)
        left.leave()
        until("it was ended", lambda: self.model.ended == [SAID])
        self.lets_go_on(4)
        self.assertEqual(self.says().answer()[0], 200)
        lines = "\n".join(self.lines.all)
        self.assertIn("could not be spoken: ValueError", lines)
        self.assertNotIn("heron", lines)


class ServesTwo(Server):
    settings = {"TTS_AT_ONCE": "2", "TTS_THREADS": "3"}

    def test_as_many_at_once_as_are_set(self):
        found = self.gets("/health")[1]
        self.assertEqual((found["at_once"], found["threads"]), (2, 3))
        asked = [self.says(one) for one in ("one", "two", "three")]
        until("two are worked on", lambda: self.model.at_once == 2)
        time.sleep(0.5)
        self.assertEqual(len(self.model.spoken), 2)
        self.lets_go_on(3)
        self.assertEqual([one.answer()[0] for one in asked], [200] * 3)
        self.assertEqual(self.model.most_at_once, 2)


class Guarded(Server):
    settings = {"TTS_TOKEN": TOKEN}

    def test_only_whoever_has_the_secret_is_let_in(self):
        wrong = (None, "another-made-up-one", TOKEN[:-1], TOKEN + "x", TOKEN.upper(), "\xe4" * 17)
        for token in wrong:
            self.assertEqual(self.says(token=token).answer()[0], 401)
            self.assertEqual(self.gets("/voices", token)[0], 401)
            # Docker asks without one. Nothing here is worth hiding.
            status, found = self.gets("/health", token)
            self.assertEqual((status, found["token"]), (200, "wrong"))
        self.assertEqual(self.model.spoken, [])
        self.lets_go_on(4)
        self.assertEqual(self.says(token=TOKEN).answer()[0], 200)
        self.assertEqual(self.gets("/voices", TOKEN)[0], 200)
        self.assertEqual(self.gets("/health", TOKEN)[1]["token"], "good")

    def test_nothing_is_read_from_whoever_is_not_let_in(self):
        with socket.create_connection(("127.0.0.1", self.port), timeout=PATIENCE) as wire:
            wire.sendall(b"POST /speech HTTP/1.1\r\nHost: tts\r\nContent-Length: 500\r\n\r\n")
            self.assertIn(b" 401 ", wire.recv(100))


class Settings(unittest.TestCase):
    def test_what_cannot_be_is_refused_at_the_start(self):
        for name, value in [("TTS_THREADS", "0"), ("TTS_THREADS", "many"), ("TTS_AT_ONCE", "-1"), ("TTS_AT_ONCE", "65")]:
            with unittest.mock.patch.dict(os.environ, {name: value}):
                with self.assertRaisesRegex(RuntimeError, name):
                    server.number(name, 1)
        with unittest.mock.patch.dict(os.environ, {"TTS_TOKEN": "too-short"}):
            with self.assertRaisesRegex(RuntimeError, "TTS_TOKEN") as refused:
                server.secret()
        self.assertNotIn("too-short", str(refused.exception))

    def test_on_a_large_machine_it_takes_only_some_processors(self):
        # Nobody has set it, so nothing is wrong. More would hardly make it faster.
        with unittest.mock.patch.object(server, "processors", lambda: 96):
            with unittest.mock.patch.object(server, "load", lambda threads: Model()):
                self.assertEqual(server.Speaks().threads, 8)

    def test_docker_can_give_it_only_some_processors(self):
        with unittest.mock.patch.object(os, "sched_getaffinity", lambda _: range(8)):
            for given, count in [("max 100000", 8), ("200000 100000", 2), ("150000 100000", 2), ("50000 100000", 1), ("", 8)]:
                with unittest.mock.patch.object(pathlib.Path, "read_text", lambda _: given):
                    self.assertEqual(server.processors(), count, given)


class Real(unittest.TestCase):
    """The model that is in the image."""

    @classmethod
    def setUpClass(cls):
        cls.speaks = server.Speaks()

    def seconds(self, text, voice):
        sound = self.speaks.sound(text, voice, server.onnxruntime.RunOptions())
        made, rate = soundfile.read(io.BytesIO(sound))
        self.assertGreater(abs(made).max(), 0.05, voice)
        return len(made) / rate

    def test_each_language_has_a_voice_that_speaks_it(self):
        texts = {
            "am_fenrir": "The build is green, and all of the tests pass.",
            "bf_emma": "The build is green, and all of the tests pass.",
            "ef_dora": "La compilación funciona y todas las pruebas pasan.",
            "ff_siwis": "La compilation fonctionne et tous les tests passent.",
            "hf_alpha": "सभी परीक्षण सफल रहे और निर्माण तैयार है।",
            "if_sara": "La compilazione funziona e tutti i test passano.",
            "pf_dora": "A compilação funciona e todos os testes passam.",
        }
        self.assertEqual({voice[0] for voice in texts}, set(server.LANGUAGES))
        for voice, text in texts.items():
            self.assertIn(voice, self.speaks.voices)
            self.assertTrue(1.5 < self.seconds(text, voice) < 8, voice)

    def test_the_longest_text_and_odd_ones_do_no_harm(self):
        long = "So it goes on and on, " * 45
        self.assertGreater(self.seconds(long[:1000], "am_fenrir"), 30)
        for text in ["", " ", "\n", "...", "\U0001f600", "\0", "漢字", "a" * 300, "1,234.5 % & <b>"]:
            try:
                self.speaks.sound(text, "am_fenrir", server.onnxruntime.RunOptions())
            except server.Broken as broken:
                self.assertEqual(str(broken), "ValueError")
        self.assertGreater(self.seconds("It still works.", "am_fenrir"), 0.5)

    def test_the_libraries_say_nothing_of_a_text(self):
        root, lines = logging.getLogger(), Lines()
        before = root.level
        root.addHandler(lines)
        self.addCleanup(root.removeHandler, lines)
        self.addCleanup(root.setLevel, before)
        root.setLevel(logging.DEBUG)
        self.seconds("The heron has landed. " * 40, "am_fenrir")
        self.assertEqual(lines.all, [])

    def test_it_can_be_ended_in_the_middle(self):
        long = "So it goes on and on without a comma " * 12
        began = time.monotonic()
        self.seconds(long, "am_fenrir")
        whole = time.monotonic() - began
        options = server.onnxruntime.RunOptions()
        ends = threading.Timer(whole / 5, setattr, (options, "terminate", True))
        ends.start()
        began = time.monotonic()
        with self.assertRaises(server.Broken):
            self.speaks.sound(long, "am_fenrir", options)
        self.assertLess(time.monotonic() - began, whole * 0.7)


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


class SpeaksToNobody(unittest.TestCase):
    """The real one, in a program of its own that ends as the container does."""

    WORK = """
import sys, time
from app import server
speaks = server.Speaks()
speaks.sound("Nobody is told of this.", "am_fenrir", server.onnxruntime.RunOptions())
time.sleep(float(sys.argv[1]))
"""

    def asked_for(self, code, *given):
        with Names() as names:
            subprocess.run([sys.executable, "-c", code, *given], check=True, timeout=120)
        return names.asked

    def test_a_question_would_be_noticed(self):
        ask = "import socket; socket.gethostbyname('somebody.example')"
        self.assertEqual(self.asked_for(ask), {"somebody.example"})

    def test_nobody_is_told_that_it_works(self):
        self.assertEqual(self.asked_for(self.WORK, "40"), set())


if __name__ == "__main__":
    unittest.main()
