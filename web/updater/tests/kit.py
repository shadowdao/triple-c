"""What both test files need: the updater as a module, a forge, and releases with real
signatures. The keys are made anew each time."""

import contextlib
import datetime
import http.server
import importlib.machinery
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
NAME = "registry.example/tcw"
DIGEST = "@sha256:" + "a1" * 32


class Case(unittest.TestCase):
    """The updater is for Python 3.10 too, whose tests cannot enter a context yet."""

    if sys.version_info < (3, 11):

        def enterContext(self, context):
            entered = context.__enter__()
            self.addCleanup(context.__exit__, None, None, None)
            return entered

        @classmethod
        def enterClassContext(cls, context):
            entered = context.__enter__()
            cls.addClassCleanup(context.__exit__, None, None, None)
            return entered


@contextlib.contextmanager
def chdir(directory):
    before = os.getcwd()
    os.chdir(directory)
    try:
        yield
    finally:
        os.chdir(before)


def load(directory):
    """A new copy, with everything it writes in `directory`."""
    loader = importlib.machinery.SourceFileLoader("updater", str(HERE.parent / "triple-c-web-updater"))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader("updater", loader))
    loader.exec_module(module)
    state = directory / "state"
    state.mkdir(exist_ok=True)
    module.STATE = str(state)
    module.CONFIG = str(directory / "updater.conf")
    module.FILE, module.LOCK, module.GO = (str(state / name) for name in ("state.json", "lock", "go"))
    module.RESERVE = str(state / "reserve")
    module.TRIAL_COMPOSE = str(state / "trial.yml")
    module.REBOOT, module.RELEASE = str(directory / "reboot-required"), str(directory / "os-release")
    module.PROC, module.BOOT_ID = str(directory / "proc"), str(directory / "boot_id")
    module.PAUSE = 0.01
    (directory / "proc").mkdir(exist_ok=True)
    (directory / "os-release").write_text("NAME=x\nID=ubuntu\n")
    (directory / "boot_id").write_text("first\n")
    return module


def config(directory, forge, *keys, **more):
    values = {
        "releases": forge.address, "image": NAME, "directory": directory, "compose_files": "compose.yml",
        "backups": directory / "backups", "updates": "yes", "restart_host": "yes", **more,
    }  # fmt: skip
    lines = [f"{name} = {value}" for name, value in values.items()] + [f"key = {public(key)}" for key in keys]
    (directory / "updater.conf").write_text("# ours\n\n" + "\n".join(lines) + "\n")


def make_key(directory, name="key"):
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", directory / name], check=True)
    return directory / name


def public(key):
    return Path(f"{key}.pub").read_text().strip()


def sign(key, content, namespace="triple-c-web-release"):
    with tempfile.TemporaryDirectory() as directory:
        file = Path(directory) / "release.json"
        file.write_bytes(content)
        subprocess.run(["ssh-keygen", "-q", "-Y", "sign", "-f", key, "-n", namespace, file], check=True, stderr=subprocess.DEVNULL)
        return Path(f"{file}.sig").read_bytes()


def manifest(version, **changes):
    said = {
        "format": 1, "version": version, "commit": "c" * 40, "image": NAME + DIGEST,
        "from": "1.0.0", "updater": 1, "critical": False, "by_hand": False, "notes": "https://forge.example/x",
    }  # fmt: skip
    return json.dumps(said | changes, separators=(",", ":")).encode() + b"\n"


def day(number=0):
    return str(datetime.datetime.now(datetime.timezone.utc).date() + datetime.timedelta(days=number))


def statement(key, version, signed=0, until=90, namespace="triple-c-web-newest", **changes):
    said = {"format": 1, "newest": version, "signed": day(signed), "until": day(until), **changes}
    line = json.dumps(said, separators=(",", ":")).encode() + b"\n"
    return line + sign(key, line, namespace)


class Forge(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.base = f"http://127.0.0.1:{self.server_address[1]}"
        self.address = f"{self.base}/api/v1/repos/x/y"
        self.releases, self.files, self.asked = [], {}, []
        self.trouble, self.gone, self.slow = None, (), ()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def add(self, tag, content=None, signature=None, newest=None, named=None):
        if newest and not named:
            said = re.search(rb'"signed":"([0-9-]+)"', newest)
            named = said.group(1).decode() if said else day()
        files = {"release.json": content, "release.json.sig": signature, f"newest-{named}.txt": newest}
        assets = []
        for name, text in files.items():
            if text is not None:
                self.files[f"/{tag}/{name}"] = text
                assets.append({"name": name, "browser_download_url": f"{self.base}/{tag}/{name}"})
        self.releases.append({"tag_name": tag, "assets": assets})

    def release(self, key, version, **changes):
        content = manifest(version, **changes)
        self.add(f"web-v{version}", content, sign(key, content), statement(key, version))


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        forge, (path, _, query) = self.server, self.path.partition("?")
        forge.asked.append(self.path)
        count = None
        if path.endswith("/releases"):
            given = dict(part.split("=") for part in query.split("&"))
            page, limit = int(given["page"]), int(given["limit"])
            body = json.dumps(forge.releases[(page - 1) * limit : page * limit]).encode()
            count = len(forge.releases) + (forge.trouble == "more")
        else:
            body = forge.files.get(path, b"")
        if path in forge.slow:
            # Never long without a byte, and never at an end.
            with contextlib.suppress(OSError):
                self.wfile.write(b"HTTP/1.0 200 OK\r\nX: ")
                for _ in range(200):
                    self.wfile.write(b"x")
                    time.sleep(0.05)
            return
        self.send_response(502 if forge.trouble == "bad" or path in forge.gone else 200)
        self.send_header("Content-Length", str(len(body)))
        if count is not None and forge.trouble != "uncounted":
            self.send_header("X-Total-Count", str(count))
        self.end_headers()
        self.wfile.write(body[: len(body) // 2] if forge.trouble == "half" or (forge.trouble == "half a file" and count is None) else body)
