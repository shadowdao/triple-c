import asyncio
import hashlib
import os
import pathlib
import tempfile
import threading

from faster_whisper import WhisperModel, download_model
from fastapi import FastAPI, File, Form, Request, UploadFile
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import JSONResponse, Response

# How often it is looked at whether somebody still waits for the text, in seconds.
LOOK = 0.5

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

app = FastAPI()
model: WhisperModel | None = None
model_name = ""
# One recording at a time: each takes all processors.
work = asyncio.Lock()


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


async def notice(request: Request, is_gone: threading.Event):
    while not await request.is_disconnected():
        await asyncio.sleep(LOOK)
    is_gone.set()


def write_down(sound: bytes, how: dict, is_gone: threading.Event):
    """The text, or nothing if nobody waits for it any more."""
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=True) as tmp:
        tmp.write(sound)
        tmp.flush()
        segments, info = model.transcribe(tmp.name, **how)
        texts = []
        # The work is done here, segment by segment.
        for segment in segments:
            if is_gone.is_set():
                return None
            texts.append(segment.text)
    return {"text": " ".join(texts).strip(), "language": info.language}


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
    if vad:
        how["vad_filter"] = True
    is_gone = threading.Event()
    noticing = asyncio.create_task(notice(request, is_gone))
    try:
        async with work:
            answer = None
            if not is_gone.is_set() and not await request.is_disconnected():
                answer = await run_in_threadpool(write_down, await file.read(), how, is_gone)
    finally:
        noticing.cancel()
    # To nobody.
    return answer or Response(status_code=499)


@app.get("/health")
async def health():
    return {"status": "ok", "model": model_name}
