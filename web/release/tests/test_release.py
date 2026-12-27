"""Tests of what makes, signs and publishes a release of the web service. The forge is
one of our own on 127.0.0.1, the keys are made here, and nothing leaves this machine.
"""

import datetime
import hashlib
import http.server
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
ROOT = HERE.parent.parent
WORKFLOWS = ROOT / ".gitea/workflows"
IMAGE = "registry.example/triple-c-web@sha256:" + "a" * 64
COMMIT = "c" * 40
GOOD = {
    "--version": "1.2.3", "--image": IMAGE, "--commit": COMMIT, "--from": "1.0.0",
    "--notes": "https://forge.example/releases/tag/web-v1.2.3",
}  # fmt: skip


# What the stand-in for Docker says is the digest of what it has pushed: that of "pushed".
PUSHED = hashlib.sha256(b"pushed").hexdigest()
DOCKER = """#!/bin/bash
echo "docker $*" >>{directory}/docker.log
case "$1 $2" in
  "buildx build")
    [ ! -e {directory}/no-build ] || exit 1
    (cd "${{@: -1}}/.." && find web -type f) >>{directory}/docker.log
    while [ "$1" != --metadata-file ]; do shift; done
    echo '{{"containerimage.digest": "sha256:'$(printf pushed | sha256sum | cut -d' ' -f1)'"}}' >"$2" ;;
  "buildx imagetools") if [ -e {directory}/other-content ]; then printf other; else printf pushed; fi ;;
esac
"""


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, timeout=120, **more)


def manifest(**changes):
    options = {**GOOD, **{"--" + key.replace("_", "-"): value for key, value in changes.items()}}
    given = [part for key, value in options.items() for part in ((key, value) if value is not True else (key,))]
    return run(sys.executable, "-I", str(HERE / "make-manifest.py"), *given)


# As the forge calls the jobs of web.yml.
JOBS = ("server (1)", "server (2)", "server (3)", "page", "crates", "terraform", "proxmox", "updater", "image")


class Forge(http.server.ThreadingHTTPServer):
    """As much of Gitea as is asked for. `trouble` says how the next answers go wrong."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.releases, self.files, self.changes, self.asked = [], {}, [], []
        self.statuses, self.commit, self.last = [], COMMIT, 1000
        self.trouble = lambda method, path: None
        self.address = f"http://127.0.0.1:{self.server_address[1]}/api/v1/repos/x/y"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def add(self, tag, draft=False, **files):
        number = 1 + len(self.releases)
        base = self.address.split("/api/")[0]
        assets = []
        for name, content in files.items():
            name = name.replace("_", ".")
            self.files[f"/files/{number}/{name}"] = content
            assets.append({"id": len(self.files), "name": name, "size": len(content), "browser_download_url": f"{base}/files/{number}/{name}"})
        release = {"id": number, "tag_name": tag, "draft": draft, "target_commitish": "", "assets": assets}
        self.releases.append(release)
        return release


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def say(self, code, body, count=None, cut=False):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        if count is not None:
            self.send_header("X-Total-Count", str(count))
        self.end_headers()
        self.wfile.write(body[: len(body) // 2] if cut else body)
        if cut:
            self.close_connection = True

    def answer(self):
        forge, (path, _, query) = self.server, self.path.partition("?")
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        forge.asked.append(f"{self.command} {path}")
        trouble = forge.trouble(self.command, path)
        if trouble == "silent":
            self.close_connection = True
            return
        if isinstance(trouble, int):
            return self.say(trouble, b"<html>Bad gateway</html>")
        result, count = self.do(path.removeprefix("/api/v1/repos/x/y"), query, body)
        if trouble == "lost":  # It was done, and nobody hears of it.
            self.close_connection = True
            return
        code = 200 if result is not None else 404
        if isinstance(result, bytes):
            return self.say(code, result, cut=trouble == "half")
        if trouble == "short" and isinstance(result, list):
            result = result[:-1]
        text = json.dumps(result if result is not None else {"message": "Not found"}).encode()
        self.say(code, text, None if trouble == "uncounted" else count, trouble == "half")

    do_GET = do_POST = do_PATCH = do_DELETE = answer

    def do(self, path, query, body):
        forge = self.server
        if path.startswith("/files/"):
            return forge.files.get(path), None
        if self.headers.get("Authorization") != "token fake-token":
            return None, None
        if self.command != "GET":
            forge.changes.append(f"{self.command} {path}")
        if path == "/releases" and self.command == "GET":
            page, limit = (int(re.search(rf"{key}=(\d+)", query).group(1)) for key in ("page", "limit"))
            return forge.releases[(page - 1) * limit : page * limit], len(forge.releases)
        if path == "/releases":
            new = json.loads(body)
            release = forge.add(new["tag_name"], new["draft"])
            release.update(new)
            return release, None
        if path == f"/commits/{forge.commit}/statuses":
            page, limit = (int(re.search(rf"{key}=(\d+)", query).group(1)) for key in ("page", "limit"))
            return forge.statuses[(page - 1) * limit : page * limit], len(forge.statuses)
        found = re.fullmatch(r"/releases/(\d+)(/assets(?:/(\d+))?)?", path)
        release = forge.releases[int(found.group(1)) - 1]
        if found.group(3):
            release["assets"] = [one for one in release["assets"] if one["id"] != int(found.group(3))]
            return {}, None
        if found.group(2):
            name = re.search(r"name=([^&]+)", query).group(1)
            content = body.split(b"\r\n\r\n", 1)[1].rsplit(b"\r\n--", 1)[0]
            where = f"/files/{release['id']}/{name}"
            forge.files[where] = content
            forge.last += 1
            release["assets"].append({"id": forge.last, "name": name, "size": len(content), "browser_download_url": f"{forge.address.split('/api/')[0]}{where}"})
            return release["assets"][-1], None
        if self.command == "PATCH":
            release.update(json.loads(body))
        return release, None


class Test(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.forge = Forge()
        self.addCleanup(self.forge.server_close)
        self.addCleanup(self.forge.shutdown)
        self.env = {**os.environ, "TCW_FORGE": self.forge.address, "TCW_FORGE_TOKEN": "fake-token", "TCW_FORGE_PAUSE": "0.01"}
        self.version = re.search(r'^version = "(.*)"', (ROOT / "web/server/Cargo.toml").read_text(), re.M).group(1)
        self.green(*JOBS)

    def green(self, *jobs, status="success"):
        self.forge.statuses = [{"id": n, "context": f"Web Service / {job} (workflow_dispatch)", "status": status} for n, job in enumerate(jobs)]

    def ask(self, *arguments):
        return run(sys.executable, "-I", str(HERE / "forge.py"), *arguments, env=self.env)

    def check(self, version=None):
        return self.ask("check", version or self.version, self.forge.commit)

    # What is signed

    def test_what_a_manifest_says(self):
        done = manifest()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(json.loads(done.stdout), {
            "format": 1, "version": "1.2.3", "commit": COMMIT, "image": IMAGE,
            "from": "1.0.0", "updater": 1, "critical": False, "by_hand": False, "notes": GOOD["--notes"],
        })  # fmt: skip
        self.assertTrue(json.loads(manifest(critical=True).stdout)["critical"])
        self.assertTrue(json.loads(manifest(by_hand=True).stdout)["by_hand"])

    def test_a_manifest_without_a_digest_is_not_made(self):
        digest = "sha256:" + "a" * 64
        for option, value in (
            ("image", "registry.example/triple-c-web:1.2.3"), ("image", ""), ("image", digest), ("image", "registry.example/triple-c-web"),
            ("image", IMAGE[:-1]), ("image", IMAGE + "\n"), ("image", IMAGE + " x"), ("image", IMAGE.upper()),
            ("commit", "main"), ("commit", COMMIT[:12]), ("from", "1.2.4"),
            ("from", "1"), ("version", "1.2"), ("version", "v1.2.3"), ("version", "1.02.3"), ("version", "1.2.3-rc1"),
            ("notes", "http://forge.example/"), ("notes", "https://forge.example/<b>"), ("notes", "https://x/\n"),
        ):  # fmt: skip
            with self.subTest(option=option, value=value):
                done = manifest(**{option: value})
                self.assertNotEqual(done.returncode, 0)
                self.assertEqual(done.stdout, "")

    def test_a_file_that_is_not_ours_is_not_shown_as_one(self):
        good = json.loads(manifest().stdout)
        path = self.dir / "release.json"
        line = manifest().stdout
        changes = ({"version": "1.2.4"}, {"more": 1}, {"critical": "no"}, {"updater": True}, {"format": 2}, {"image": "x"}, {"by_hand": 0})
        texts = [json.dumps({**good, **change}, separators=(",", ":")) + "\n" for change in changes]
        # The second one counts, and a person sees the first.
        texts += ["", "[]\n", line[:-1], line + "\n", line.replace('"version":"1.2.3"', '"version":"9.9.9","version":"1.2.3"')]
        texts.append(json.dumps(dict(reversed(good.items())), separators=(",", ":")) + "\n")
        for text in texts:
            path.write_text(text)
            done = run(sys.executable, "-I", str(HERE / "make-manifest.py"), "--read", str(path), "1.2.3")
            self.assertNotEqual(done.returncode, 0, text)
            self.assertNotIn("Traceback", done.stderr)
        path.write_text(manifest().stdout)
        done = run(sys.executable, "-I", str(HERE / "make-manifest.py"), "--read", str(path), "1.2.3")
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        self.assertIn(IMAGE, done.stdout)

    # Whether there may be one

    def test_a_lower_version_is_refused(self):
        self.assertEqual(self.check().returncode, 0, self.check().stderr)
        # The app's do not count, however high.
        self.forge.add("v99.0.0")
        self.forge.add("web-v0.0.9")
        self.assertEqual(self.check().returncode, 0)
        major, minor, patch = map(int, self.version.split("."))
        for tag in (f"web-v{self.version}", f"web-v{major}.{minor}.{patch + 1}", f"web-v{major}.{minor + 10}.0"):
            with self.subTest(tag):
                del self.forge.releases[2:]
                # On the last of several pages.
                for number in range(120):
                    self.forge.add(f"v0.0.{number}")
                self.forge.add(tag)
                self.assertIn(tag, self.check().stderr)
                self.assertNotEqual(self.check().returncode, 0)
        # A draft is what a try has left that was cut off.
        self.forge.releases[-1]["draft"] = True
        self.assertEqual(self.check().returncode, 0)

    def test_the_version_is_the_programs(self):
        done = self.check("9.9.9")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("Cargo.toml", done.stderr)

    def test_the_tests_were_green_for_this_commit(self):
        jobs = JOBS
        said = re.findall(r"^  ([\w-]+):\n    runs-on", (WORKFLOWS / "web.yml").read_text(), re.M)
        self.assertEqual(list(dict.fromkeys(job.split(" ")[0] for job in jobs)), said)
        self.green(*jobs)
        self.assertEqual(self.check().returncode, 0)
        # Each one counts, and each part of one that several runners share.
        for job in jobs:
            with self.subTest(f"without {job}"):
                self.green(*(one for one in jobs if one != job))
                done = self.check()
                self.assertNotEqual(done.returncode, 0)
                self.assertIn(f"for this commit: {job}.", done.stderr)
        for case, change in {
            "one is missing": lambda: self.green(*jobs[1:]),
            "one failed": lambda: self.forge.statuses.append({"id": 99, "context": f"Web Service / {jobs[0]} (pull_request)", "status": "failure"}),
            "one still runs": lambda: self.green(*jobs, status="pending"),
            "another workflow's": lambda: self.forge.statuses.__setitem__(0, {"id": 98, "context": f"Other / {jobs[0]} (push)", "status": "success"}),
        }.items():
            with self.subTest(case):
                self.green(*jobs)
                change()
                self.assertNotEqual(self.check().returncode, 0)
        # What counts is the last one, wherever it is in the list.
        self.green(*jobs)
        self.forge.statuses[0:0] = [{"id": 97, "context": f"Web Service / {job} (workflow_dispatch)", "status": "success"} for job in jobs]
        self.forge.statuses[-1]["status"] = "failure"
        self.assertEqual(self.check().returncode, 0)

    # Building, signing and publishing

    def key(self, name="key"):
        path = self.dir / name
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", str(path))
        return path

    def git(self, *command):
        done = run("git", "-C", str(self.repository), "-c", "user.name=x", "-c", "user.email=x@example.org", *command)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def checkout(self):
        """A repository of its own, and a Docker that only notes what it is told."""
        self.repository = self.dir / "repository"
        for name in ("web/release", ".gitea/workflows"):
            shutil.copytree(ROOT / name, self.repository / name, ignore=shutil.ignore_patterns("tests", "__pycache__"))
        (self.repository / "web/server").mkdir()
        for name in ("web/Dockerfile", "web/server/Cargo.toml"):
            shutil.copy(ROOT / name, self.repository / name)
        (self.repository / ".gitignore").write_text("target/\n")
        self.git("init", "-q")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "The release")
        self.forge.commit = self.git("rev-parse", "HEAD")
        tools = self.dir / "bin"
        tools.mkdir()
        (tools / "docker").write_text(DOCKER.format(directory=self.dir))
        (tools / "docker").chmod(0o755)
        self.env |= {"PATH": f"{tools}:{os.environ['PATH']}", "TCW_IMAGE": "registry.example/triple-c-web"}

    def docker(self):
        path = self.dir / "docker.log"
        return path.read_text() if path.exists() else ""

    def sign(self, *arguments, typed=None):
        command = ["bash", str(self.repository / "web/release/sign.sh"), *map(str, arguments)]
        return run(*command, env=self.env, input=(typed or self.version) + "\n")

    def release(self, key, *more, **others):
        return self.sign("release", self.version, key, "--from", "0.0.1", *more, **others)

    def verify(self, key, content, signature, namespace="triple-c-web-release"):
        allowed = self.dir / "allowed"
        allowed.write_text("release " + Path(f"{key}.pub").read_text())
        path = self.dir / "signature"
        path.write_bytes(signature)
        return run("ssh-keygen", "-Y", "verify", "-f", str(allowed), "-I", "release", "-n", namespace, "-s", str(path), input=content.decode()).returncode == 0

    def published(self, number=0):
        """The files of a release, as the forge gives them."""
        release = self.forge.releases[number]
        return {one["name"]: self.forge.files[f"/files/{release['id']}/{one['name']}"] for one in release["assets"]}

    def statement(self, key, number=0):
        [name] = [name for name in self.published(number) if name.startswith("newest-")]
        line, signature = self.published(number)[name].split(b"\n", 1)
        self.assertTrue(self.verify(key, line + b"\n", signature, "triple-c-web-newest"))
        # One cannot stand for the other.
        self.assertFalse(self.verify(key, line + b"\n", signature))
        return name, json.loads(line)

    def test_what_is_signed_was_built_here(self):
        self.checkout()
        # Neither what git leaves out nor what the forge says gets into it.
        (self.repository / "web/target").mkdir()
        (self.repository / "web/target/more").write_text("not from the commit")
        key = self.key()
        done = self.release(key, "--critical")
        self.assertEqual(done.returncode, 0, done.stderr + done.stdout)
        self.assertIn(self.forge.commit, done.stdout)
        self.assertIn("The release", done.stdout)
        said = json.loads(self.published()["release.json"])
        self.assertEqual(said["image"], "registry.example/triple-c-web@sha256:" + PUSHED)
        self.assertEqual((said["commit"], said["from"], said["critical"], said["by_hand"]), (self.forge.commit, "0.0.1", True, False))
        self.assertIn(f"/releases/tag/web-v{self.version}", said["notes"])
        self.assertTrue(self.verify(key, self.published()["release.json"], self.published()["release.json.sig"]))
        log = self.docker()
        self.assertIn("web/Dockerfile", log)
        self.assertNotIn("target/more", log)
        self.assertRegex(log, r"buildx create .*moby/buildkit@sha256:[0-9a-f]{64}")
        self.assertRegex(log, rf"buildx build .*--platform linux/amd64 .*--push .*-t registry.example/triple-c-web:{self.version} ")
        # With this one, and not with whatever the machine has.
        [name] = re.findall(r"buildx create --name (\S+)", log)
        self.assertRegex(log, rf"buildx build --builder {name} ")
        self.assertRegex(log, rf"buildx rm {name}\n")
        release = self.forge.releases[0]
        self.assertEqual((release["tag_name"], release["draft"], release["target_commitish"]), (f"web-v{self.version}", False, self.forge.commit))
        # Before the last step it was no release.
        self.assertEqual(self.forge.changes[-1], f"PATCH /releases/{release['id']}")
        # And not a second time.
        changes, log = list(self.forge.changes), self.docker()
        self.assertNotEqual(self.release(key).returncode, 0)
        self.assertEqual((self.forge.changes, self.docker()), (changes, log))

    def test_only_a_clean_checkout_is_released(self):
        self.checkout()
        key = self.key()
        for case, change, back in (
            ("a changed file", lambda: (self.repository / "web/Dockerfile").write_text("FROM x"), lambda: self.git("checkout", "web/Dockerfile")),
            ("a new file", lambda: (self.repository / "web/new").touch(), lambda: (self.repository / "web/new").unlink()),
            ("the tag is another commit", self.other_tag, lambda: self.git("tag", "-d", f"web-v{self.version}")),
        ):
            with self.subTest(case):
                change()
                done = self.release(key)
                self.assertNotEqual(done.returncode, 0)
                self.assertEqual((self.docker(), self.forge.changes), ("", []))
                back()
        self.git("tag", f"web-v{self.version}")
        self.assertEqual(self.release(key).returncode, 0)

    def other_tag(self):
        self.git("commit", "-q", "--allow-empty", "-m", "x")
        self.git("tag", f"web-v{self.version}")
        self.git("reset", "-q", "--hard", "HEAD~1")

    def test_what_is_not_confirmed_or_not_right_is_not_published(self):
        self.checkout()
        key = self.key()
        for case, arguments, typed in (
            ("not confirmed", ("release", self.version, key, "--from", "0.0.1"), "no"),
            ("no key", ("release", self.version, self.dir / "nothing", "--from", "0.0.1"), None),
            ("no from", ("release", self.version, key), None),
            ("from is higher", ("release", self.version, key, "--from", "99.0.0"), None),
            ("another version", ("release", "9.9.9", key, "--from", "0.0.1"), "9.9.9"),
            ("another word", ("sign", self.version, key), None),
            ("another option", ("release", self.version, key, "--from", "0.0.1", "--more"), None),
        ):
            with self.subTest(case):
                self.assertNotEqual(self.sign(*arguments, typed=typed).returncode, 0)
                self.assertEqual((self.docker(), self.forge.changes), ("", []))
        self.forge.statuses[0]["status"] = "failure"
        self.assertNotEqual(self.release(key).returncode, 0)
        self.assertEqual((self.docker(), self.forge.changes), ("", []))

    def test_the_registry_has_what_was_built(self):
        self.checkout()
        for name in ("no-build", "other-content"):
            with self.subTest(name):
                (self.dir / name).touch()
                self.assertNotEqual(self.release(self.key(name + "-key")).returncode, 0)
                self.assertEqual(self.forge.changes, [])
                # Its builder is gone all the same.
                self.assertEqual(self.docker().count("buildx create"), self.docker().count("buildx rm"))
                (self.dir / name).unlink()

    def test_no_answer_publishes_nothing(self):
        self.checkout()
        key = self.key()
        for trouble in ("silent", "half", "uncounted", 500, 502, 404, 403):
            with self.subTest(trouble=trouble):
                self.forge.trouble = lambda method, path, trouble=trouble: trouble if method == "GET" else None
                done = self.release(key)
                self.assertNotEqual(done.returncode, 0)
                self.assertNotIn("Traceback", done.stderr)
                self.assertNotIn("fake-token", done.stderr + done.stdout + self.docker())
                self.assertEqual((self.forge.changes, self.forge.releases), ([], []))

    def test_a_list_that_is_not_whole_is_no_answer(self):
        self.forge.add("v1.0.0")
        self.forge.add(f"web-v{self.version}")
        self.forge.trouble = lambda method, path: "short" if path.endswith("/releases") else None
        self.assertIn("without a result", self.check().stderr)

    def test_no_answer_is_asked_again(self):
        self.checkout()
        for trouble in ("silent", "half", 502, "lost"):
            with self.subTest(trouble):
                self.forge.releases.clear()
                self.forge.files.clear()
                seen = set()

                def once(method, path, seen=seen, trouble=trouble):
                    is_new = (method, path) not in seen
                    seen.add((method, path))
                    return trouble if is_new else None

                self.forge.trouble = once
                key = self.key("key-" + str(trouble))
                done = self.release(key)
                self.assertEqual(done.returncode, 0, done.stderr)
                # Whatever was heard of it, there is one, and with each file once.
                self.assertEqual(len(self.forge.releases), 1)
                self.assertFalse(self.forge.releases[0]["draft"])
                self.assertEqual(len(self.forge.releases[0]["assets"]), 3)
                self.statement(key)

    def test_it_can_be_done_again_after_it_was_cut_off(self):
        self.checkout()
        self.forge.trouble = lambda method, path: 502 if method == "PATCH" else None
        self.assertNotEqual(self.release(self.key()).returncode, 0)
        self.assertTrue(self.forge.releases[0]["draft"])
        self.forge.trouble = lambda method, path: None
        self.git("commit", "-q", "--allow-empty", "-m", "Later")
        self.forge.commit = self.git("rev-parse", "HEAD")
        # With another key, so each file of the first try must go.
        key = self.key("other")
        done = self.release(key)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(self.forge.releases), 1)
        self.assertEqual(len(self.forge.releases[0]["assets"]), 3)
        self.assertTrue(self.verify(key, self.published()["release.json"], self.published()["release.json.sig"]))
        self.assertEqual(self.forge.releases[0]["target_commitish"], self.forge.commit)
        self.statement(key)

    def test_a_key_that_containers_can_read_is_not_used(self):
        self.checkout()
        self.env["HOME"] = str(self.dir)
        (self.dir / ".ssh").mkdir()
        key = self.key(".ssh/key")
        done = self.release(key)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("~/.ssh", done.stderr)
        self.assertEqual((self.forge.releases, self.forge.changes), ([], []))

    def test_what_the_forge_changes_at_the_end_is_not_published(self):
        """After each file was seen there once."""
        self.checkout()

        def change(method, path):
            # The last one was added, so the first one is not looked at any more but at the end.
            if path.endswith("/release.json.sig"):
                for name in self.forge.files:
                    if "/newest-" in name:
                        self.forge.files[name] = b"another"

        self.forge.trouble = change
        done = self.release(self.key())
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("The forge has changed newest-", done.stderr)
        self.assertTrue(self.forge.releases[0]["draft"])

    def test_what_the_forge_changes_is_not_published(self):
        self.checkout()

        def change(method, path):
            if method == "GET" and "/files/1/release.json" in self.forge.files:
                self.forge.files["/files/1/release.json"] = b"{}"

        self.forge.trouble = change
        self.assertNotEqual(self.release(self.key()).returncode, 0)
        self.assertTrue(self.forge.releases[0]["draft"])

    def test_the_signature_holds_for_these_bytes_and_this_namespace_only(self):
        self.checkout()
        key, other = self.key(), self.key("other")
        self.release(key)
        content, signature = (self.published()[name] for name in ("release.json", "release.json.sig"))
        self.assertTrue(self.verify(key, content, signature))
        self.assertFalse(self.verify(key, content, signature, "file"))
        self.assertFalse(self.verify(other, content, signature))
        self.assertFalse(self.verify(key, content.replace(b'"critical":false', b'"critical":true '), signature))
        self.assertFalse(self.verify(key, content + b"\n", signature))

    # Which one is the newest

    def test_a_release_says_that_it_is_the_newest_for_90_days(self):
        self.checkout()
        key = self.key()
        self.release(key)
        name, said = self.statement(key)
        today = datetime.datetime.now(datetime.timezone.utc).date()
        self.assertEqual(said, {"format": 1, "newest": self.version, "signed": str(today), "until": str(today + datetime.timedelta(days=90))})
        self.assertEqual(name, f"newest-{today}.txt")

    def test_that_is_renewed_with_one_command(self):
        self.checkout()
        key = self.key()
        self.release(key)
        release = self.forge.releases[0]
        old = self.forge.files.pop("/files/1/" + self.statement(key)[0])
        release["assets"] = [one for one in release["assets"] if not one["name"].startswith("newest-")]
        self.forge.files["/files/1/newest-2020-01-01.txt"] = old
        base = self.forge.address.split("/api/")[0]
        release["assets"].append({"id": 900, "name": "newest-2020-01-01.txt", "browser_download_url": f"{base}/files/1/newest-2020-01-01.txt"})
        self.forge.changes.clear()
        log = self.docker()
        done = self.sign("renew", self.version, key)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.statement(key)[1]["newest"], self.version)
        # There is one at any time: the old one goes last.
        self.assertEqual([one.split()[0] for one in self.forge.changes], ["POST", "DELETE"])
        self.assertEqual(self.docker(), log)
        # Not for one that is not the newest, or that is no release.
        self.forge.changes.clear()
        self.forge.add("web-v99.0.0")
        self.assertNotEqual(self.sign("renew", self.version, key).returncode, 0)
        self.assertNotEqual(self.sign("renew", "98.0.0", key, typed="98.0.0").returncode, 0)
        self.assertEqual(self.forge.changes, [])

    def test_the_token_goes_nowhere_else(self):
        self.env["TCW_FORGE"] = "http://192.0.2.1/api/v1/repos/x/y"
        done = self.check()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("https", done.stderr)

    # What it is built from

    def test_what_it_is_built_from_is_named_by_digest(self):
        """A tag could be something else tomorrow, for whoever has its registry."""
        images = re.findall(r"(?m)^FROM (\S+)", (ROOT / "web/Dockerfile").read_text())
        self.assertEqual(len(images), 2)
        for image in images:
            self.assertRegex(image, r"^[a-z0-9./-]+:[A-Za-z0-9._-]+@sha256:[0-9a-f]{64}$")
        actions = re.findall(r"(?m)^\s*(?:- )?uses: *(\S+)", (WORKFLOWS / "web.yml").read_text())
        self.assertGreater(len(actions), 3)
        for action in actions:
            self.assertRegex(action, r"^[\w/-]+@[0-9a-f]{40}$")

    # The workflows

    def test_no_workflow_makes_our_releases(self):
        """So nobody who can change one, or has its secrets, can make one."""
        for path in WORKFLOWS.glob("*.yml"):
            text = path.read_text()
            self.assertNotRegex(text, r"sign\.sh|forge\.py|make-manifest", path.name)
        self.assertNotIn("secrets.", (WORKFLOWS / "web.yml").read_text())

    def test_the_tag_is_not_one_of_the_app(self):
        for name in ("build.yml", "build-stt.yml"):
            text = (WORKFLOWS / name).read_text()
            glob, pattern = re.search(r"git tag -l '([^']+)' \| grep -E '([^']+)'", text).groups()
            self.assertIsNone(re.match(pattern, "web-v1.2.3"))
            self.assertTrue(re.match(pattern, "v1.2.3"))
            self.assertEqual(glob, "v*")

    def test_neither_touches_ours(self):
        tags = ["v0.4.1", "v0.4.1-mac", "build-abc", "web-v1.2.3", "web-v0.1.0", "website", "linux-latest"]
        releases = json.dumps([{"id": n, "tag_name": tag} for n, tag in enumerate(tags)])
        cleanup = (WORKFLOWS / "cleanup-releases.yml").read_text()
        old = re.search(r"LEGACY_RELEASES=\$\(echo \"\$ALL_RELEASES\" \| jq -r '([^']+)'\)", cleanup).group(1)
        found = run("jq", "-r", old, input=releases).stdout.split()[1::2]
        self.assertEqual(found, ["build-abc", "website", "linux-latest"])
        versions = re.search(r"VERSIONS=\$\((.*?)\n          VERSION_COUNT", cleanup, re.S).group(1).rstrip().removesuffix(")")
        found = run("bash", "-euc", versions, env={**os.environ, "ALL_RELEASES": releases}).stdout.split()
        self.assertEqual(found, ["v0.4.1"])
        copy = (WORKFLOWS / "backfill-releases.yml").read_text()
        filter = re.search(r"echo \"\$RELEASES\" \| jq -c '([^']+)' \| while", copy).group(1)
        lines = run("jq", "-c", filter, input=releases).stdout.splitlines()
        self.assertEqual([json.loads(line)["tag_name"] for line in lines], [tag for tag in tags if not tag.startswith("web-v")])


if __name__ == "__main__":
    unittest.main()
