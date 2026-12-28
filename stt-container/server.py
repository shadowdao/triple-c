import asyncio
import hashlib
import hmac
import io
import os
import pathlib
import threading
import time

from faster_whisper import WhisperModel, download_model
from fastapi import FastAPI, File, Form, Request, UploadFile
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import JSONResponse, Response

# How often it is looked at whether somebody still waits for the text, in seconds.
LOOK = 0.5
# How long one recording may be worked on, in seconds, for whoever asks with `vad`: the web
# service, which gives up a little before that. For the desktop it is as it was.
LONGEST = 120
# From here on Whisper itself says of a piece that it may have failed: it repeats a few words, as
# it does with many voices at once or with noise. But so does somebody who says a list of similar
# things, and no limit tells the two apart. So nothing is left out: whoever asks with `vad` is
# told, and a person decides.
REPEATS = 2.4

VOCABULARY = "34ce3fe1c5041027b3f8d42912270993f986dbc4bb34cf27f951e34a1e453913"
TOKENIZER = "fb7b63191e9bb045082c79fd742a3106a12c99513ab30df4a0d47fa6cb6fd0ab"
# For WHISPER_PINNED: which revision of a model is fetched, and the SHA-256 of its files.
PINNED = {
    "tiny": (
        "d90ca5fe260221311c53c58e660288d3deb8d356",
        {
            "model.bin": "dcb76c6586fc06cbdac6dd21f14cfd129cc4cdd9dce19bf4ffa62e59cbe6e6d1",
            "config.json": "a73a28cdfe1c43ccc7202fa333d1f89c202477271407ae9a7f19afa52039cac8",
            "tokenizer.json": TOKENIZER,
            "vocabulary.txt": VOCABULARY,
        },
    ),
    "base": (
        "ebe41f70d5b6dfa9166e2c581c45c9c0cfc57b66",
        {
            "model.bin": "d01c3014881c9c6f3133c182f3d2887eb6ca1c789a7538c5c007196857a0a6a9",
            "config.json": "56a6d8110d311f19c8f0471e562832c7527f146b567275bfca59fcf7c184da9a",
            "tokenizer.json": TOKENIZER,
            "vocabulary.txt": VOCABULARY,
        },
    ),
    "small": (
        "536b0662742c02347bc0e980a01041f333bce120",
        {
            "model.bin": "3e305921506d8872816023e4c273e75d2419fb89b24da97b4fe7bce14170d671",
            "config.json": "b55496ac7940a7ae47d2c01eab40edfd8701feec1229d9cce3b40014383fb828",
            "tokenizer.json": TOKENIZER,
            "vocabulary.txt": VOCABULARY,
        },
    ),
    "turbo": (
        "0a363e9161cbc7ed1431c9597a8ceaf0c4f78fcf",
        {
            "model.bin": "e76620f83d5f5b69efd3d87e3dc180c1bd21df9fbebacfd4335e5e1efcc018da",
            "config.json": "b0253ea6c0d3bea6b1e19e91a02acfd3b53f4467362efcb5a3e6b16c9b3a9b7e",
            "preprocessor_config.json": "7ccc62c6f2765af1f3b46c00c9b5894426835a05021c8b9c01eecb6dfb542711",
            "tokenizer.json": "297b13372ac43916285644fb9687add3cc62ee2a1adb60da3dc25cc94c1871fd",
            "vocabulary.json": "c69260f2ab26d659b7c398f9a2b2b48ed0df16c3b47d7326782fd9cba71690c1",
        },
    ),
}

# Whoever is to use it from another machine has to say this. Without one everybody may who
# reaches it, as the desktop app does.
TOKEN = os.environ.get("STT_TOKEN", "")
if TOKEN and len(TOKEN) < 16:
    raise RuntimeError("STT_TOKEN must have 16 characters or more")


def is_let_in(headers) -> bool:
    given = dict(headers).get(b"authorization", b"")
    return not TOKEN or hmac.compare_digest(given, b"Bearer " + TOKEN.encode())


class Guard:
    """Asks for the secret before anything of a recording is read."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        is_open = scope["type"] != "http" or scope["path"] == "/health"
        if is_open or is_let_in(scope["headers"]):
            return await self.app(scope, receive, send)
        refused = JSONResponse(status_code=401, content={"error": "The secret is wrong"})
        await refused(scope, receive, send)


app = FastAPI()
app.add_middleware(Guard)
model: WhisperModel | None = None
model_name = ""
# One recording at a time: each takes all processors.
work = asyncio.Lock()
# Ends the work that is being done if it is to end, by raising something.
look = None


class Left(Exception):
    """Nobody waits for the text any more."""


class TooLong(Exception):
    """It was worked on for longer than it may be."""


def fetched(name: str) -> str:
    """The folder of a model that is the one written down above."""
    if name not in PINNED:
        raise RuntimeError(f"WHISPER_MODEL must be one of {', '.join(PINNED)} with WHISPER_PINNED")
    revision, files = PINNED[name]
    folder = pathlib.Path(download_model(name, revision=revision))
    for path in folder.iterdir():
        with path.open("rb") as file:
            if hashlib.file_digest(file, "sha256").hexdigest() != files.get(path.name):
                raise RuntimeError(f"{path.name} of the model {name} is not the one that was expected")
    return str(folder)


@app.on_event("startup")
def load_model():
    global model, model_name
    model_name = os.environ.get("WHISPER_MODEL", "tiny")
    is_pinned = os.environ.get("WHISPER_PINNED") == "1"
    model = WhisperModel(fetched(model_name) if is_pinned else model_name, device="cpu", compute_type="int8")
    listen = model.encode

    # Called for each half minute of sound, also where nothing is said: then no segment
    # comes, and it is the only thing that is heard of the work.
    def encode(features):
        look()
        return listen(features)

    model.encode = encode


async def notice(request: Request, is_gone: threading.Event):
    while not await request.is_disconnected():
        await asyncio.sleep(LOOK)
    is_gone.set()


def write_down(sound: bytes, how: dict, is_gone: threading.Event, longest: float):
    """The text, and whether some of it may be none. Only one at a time."""
    global look
    end = time.monotonic() + longest

    def is_wanted():
        if is_gone.is_set():
            raise Left
        if time.monotonic() > end:
            raise TooLong

    look = is_wanted

    # Not by way of a file: whoever kills the container would leave it there.
    segments, info = model.transcribe(io.BytesIO(sound), **how)
    texts = []
    is_doubtful = False
    # The work is done here, segment by segment.
    for segment in segments:
        texts.append(segment.text)
        is_doubtful = is_doubtful or segment.compression_ratio > REPEATS
    return {"text": " ".join(texts).strip(), "language": info.language}, is_doubtful


@app.post("/transcribe")
async def transcribe(
    request: Request,
    file: UploadFile = File(...),
    language: str = Form(None),
    vad: bool = Form(False),
):
    if model is None:
        return JSONResponse(status_code=503, content={"error": "Model not loaded"})

    how = {}
    if language:
        how["language"] = language
    longest = float("inf")
    if vad:
        # At first each piece of which nothing can be made is tried six times. With noise
        # that is most of the work, and gives nothing.
        how |= {"vad_filter": True, "temperature": 0}
        longest = LONGEST
    is_gone = threading.Event()
    noticing = asyncio.create_task(notice(request, is_gone))
    try:
        async with work:
            if is_gone.is_set() or await request.is_disconnected():
                raise Left
            sound = await file.read()
            said, is_doubtful = await run_in_threadpool(write_down, sound, how, is_gone, longest)
            # The desktop knows of no such thing.
            return {**said, "doubtful": is_doubtful} if vad else said
    except Left:
        # To nobody.
        return Response(status_code=499)
    except TooLong:
        return JSONResponse(status_code=504, content={"error": "It took too long"})
    finally:
        noticing.cancel()


@app.get("/health")
async def health(request: Request):
    about = {"status": "ok", "model": model_name}
    # Without a secret it is as it was.
    if TOKEN:
        about["token"] = "good" if is_let_in(request.scope["headers"]) else "wrong"
    return about
