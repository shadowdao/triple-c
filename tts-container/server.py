"""Turns text into sound, for the web service of Triple-C. See "This server's own voice" in
web/README.md.

No text is logged, nor anything made of it: of what goes wrong only what kind it was.
"""

import asyncio
import contextlib
import hmac
import io
import json
import logging
import math
import os
import pathlib
import re
import threading

import numpy
import onnxruntime
import soundfile
from kokoro_onnx import Kokoro
from starlette.applications import Starlette
from starlette.concurrency import run_in_threadpool
from starlette.responses import JSONResponse, Response
from starlette.routing import Route

# What the web service has to know of the requests here. Another number when one changes.
API = 1
MODEL = "kokoro-v1.0.int8"
FOLDER = pathlib.Path(os.environ.get("TTS_MODEL_FOLDER", "/model"))
# How often it is looked at whether somebody still listens, in seconds.
LOOK = 0.25
# How long somebody waits for others, and how many do at once. The web service gives a piece 45
# seconds in all: what is left is enough for one that needs a second for each of speech.
WAIT = 20
MOST_WAITING = 8
# How long one text may be worked on. The web service gives up before that.
LONGEST = 60
MOST_CHARACTERS = 1000
# With more processors for one text it is hardly faster.
MOST_THREADS = 8
# More than such a text takes as JSON, whatever its characters are.
MOST_BYTES = 16 * 1024

# By the first letter of a voice: its language as a browser calls it, and as espeak does. Those
# for Japanese and Chinese are not offered, since espeak does not know how these are read.
LANGUAGES = {
    "a": ("en-US", "en-us"),
    "b": ("en-GB", "en-gb"),
    "e": ("es-ES", "es"),
    "f": ("fr-FR", "fr-fr"),
    "h": ("hi-IN", "hi"),
    "i": ("it-IT", "it"),
    "p": ("pt-BR", "pt-br"),
}

# How long it is silent after a sentence and within one, in seconds: Kokoro's own silence is cut
# off, and the next text follows at once.
AFTER_SENTENCE, WITHIN = 0.25, 0.1

# These would say what they work on.
for name in ("kokoro_onnx", "phonemizer"):
    logging.getLogger(name).setLevel(logging.CRITICAL)
log = logging.getLogger("uvicorn.error")


class Refused(Exception):
    def __init__(self, status, why):
        self.answer = JSONResponse({"error": why}, status)


class Broken(Exception):
    """With the kind of what went wrong, whose own words can have the text in them."""


class Session(onnxruntime.InferenceSession):
    """One whose work can be ended from outside: by the options of the thread that asks."""

    of_thread = threading.local()

    def run(self, output_names, input_feed, run_options=None):
        options = run_options or getattr(self.of_thread, "options", None)
        return super().run(output_names, input_feed, options)


def processors():
    """How many this container may use: also if Docker gives it only a share of them."""
    count = len(os.sched_getaffinity(0))
    with contextlib.suppress(OSError, ValueError):
        quota, period = pathlib.Path("/sys/fs/cgroup/cpu.max").read_text().split()
        count = min(count, math.ceil(int(quota) / int(period)))
    return max(count, 1)


def number(name, usual):
    given = os.environ.get(name) or str(usual)
    if not given.isdecimal() or not 1 <= int(given) <= 64:
        raise RuntimeError(f"{name} must be a whole number from 1 to 64")
    return int(given)


def secret():
    token = os.environ.get("TTS_TOKEN", "")
    if token and len(token) < 16:
        raise RuntimeError("TTS_TOKEN must have 16 characters or more")
    return token.encode()


def load(threads):
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = threads
    # Threads that wait for more would take the processors from others.
    options.add_session_config_entry("session.intra_op.allow_spinning", "0")
    session = Session(str(FOLDER / "model.onnx"), options, providers=["CPUExecutionProvider"])
    return Kokoro.from_session(session, str(FOLDER / "voices.bin"))


class Speaks:
    """The model, and who has it now."""

    def __init__(self):
        self.token = secret()
        self.threads = number("TTS_THREADS", min(processors(), MOST_THREADS))
        self.at_once = number("TTS_AT_ONCE", 1)
        self.places = asyncio.Semaphore(self.at_once)
        self.waiting = 0
        self.model = load(self.threads)
        self.voices = sorted(one for one in self.model.get_voices() if one[0] in LANGUAGES)
        # The first text takes longer: that is done here.
        self.sound("Ready.", self.voices[0], onnxruntime.RunOptions())

    def let_in(self, request):
        given = request.headers.get("authorization", "").encode()
        return hmac.compare_digest(given, b"Bearer " + self.token) if self.token else True

    def sound(self, text, voice, options):
        """An MP3. Whoever sets `options.terminate` ends it with an error."""
        Session.of_thread.options = options
        try:
            made, rate = self.model.create(text, voice, lang=LANGUAGES[voice[0]][1])
            pause = AFTER_SENTENCE if re.search(r"[.!?\u2026\u0964][^\w\s]*$", text.strip()) else WITHIN
            made = numpy.append(made, numpy.zeros(int(rate * pause), made.dtype))
            file = io.BytesIO()
            soundfile.write(file, numpy.clip(made, -1, 1), rate, format="MP3")
            return file.getvalue()
        except Exception as error:
            kind = type(error).__name__
        finally:
            Session.of_thread.options = None
        raise Broken(kind)

    @contextlib.asynccontextmanager
    async def place(self):
        if self.places.locked() and self.waiting >= MOST_WAITING:
            raise Refused(503, "too many wait")
        self.waiting += 1
        try:
            await asyncio.wait_for(self.places.acquire(), WAIT)
        except TimeoutError:
            raise Refused(503, "others are read to") from None
        finally:
            self.waiting -= 1
        try:
            yield
        finally:
            self.places.release()


async def asked(request, speaks):
    body = bytearray()
    async for piece in request.stream():
        body += piece
        if len(body) > MOST_BYTES:
            raise Refused(413, "the text is too long")
    try:
        asked = json.loads(body)
        text, voice = asked["text"], asked["voice"]
        if not isinstance(text, str) or not isinstance(voice, str):
            raise TypeError
    except (ValueError, KeyError, TypeError, RecursionError):
        raise Refused(422, "text and voice are needed") from None
    if len(text) > MOST_CHARACTERS:
        raise Refused(413, "the text is too long")
    if voice not in speaks.voices:
        raise Refused(404, "there is no such voice")
    return text, voice


async def gone(request):
    while not await request.is_disconnected():
        await asyncio.sleep(LOOK)


async def make(speaks, text, voice):
    async with speaks.place():
        options = onnxruntime.RunOptions()
        work = asyncio.create_task(run_in_threadpool(speaks.sound, text, voice, options))
        try:
            return await asyncio.wait_for(asyncio.shield(work), LONGEST)
        except TimeoutError:
            raise Refused(504, "it took too long") from None
        finally:
            # The place is free only when nothing is worked on any more.
            options.terminate = True
            while not work.done():
                with contextlib.suppress(asyncio.CancelledError, Exception):
                    await asyncio.shield(work)


async def speech(request):
    speaks = request.app.state.speaks
    try:
        if not speaks.let_in(request):
            raise Refused(401, "the secret is wrong")
        text, voice = await asked(request, speaks)
        making = asyncio.create_task(make(speaks, text, voice))
        leaving = asyncio.create_task(gone(request))
        try:
            await asyncio.wait({making, leaving}, return_when=asyncio.FIRST_COMPLETED)
            if not making.done():
                # To nobody.
                return Response(status_code=499)
            return Response(making.result(), media_type="audio/mpeg")
        finally:
            leaving.cancel()
            making.cancel()
    except Refused as refused:
        return refused.answer
    except Broken as broken:
        log.error("a text could not be spoken: %s", broken)
        return JSONResponse({"error": "it could not be spoken"}, 500)


async def voices(request):
    speaks = request.app.state.speaks
    if not speaks.let_in(request):
        return JSONResponse({"error": "the secret is wrong"}, 401)
    all = [
        {"id": one, "name": one.split("_", 1)[-1].capitalize(), "language": LANGUAGES[one[0]][0]}
        for one in speaks.voices
    ]
    return JSONResponse({"voices": all})


async def health(request):
    speaks = request.app.state.speaks
    token = "none" if not speaks.token else "good" if speaks.let_in(request) else "wrong"
    about = {"model": MODEL, "api": API, "token": token}
    return JSONResponse({"status": "ok", **about, "at_once": speaks.at_once, "threads": speaks.threads})


@contextlib.asynccontextmanager
async def starting(app):
    app.state.speaks = Speaks()
    yield


app = Starlette(
    routes=[
        Route("/health", health),
        Route("/voices", voices),
        Route("/speech", speech, methods=["POST"]),
    ],
    lifespan=starting,
)
