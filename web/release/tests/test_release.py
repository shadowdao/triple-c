"""Tests of what makes, signs and publishes a release of the web service. The forge is
one of our own on 127.0.0.1, the keys are made here, and nothing leaves this machine.
"""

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
POSTGRES = "postgres@sha256:" + "b" * 64
COMMIT = "c" * 40
GOOD = {
    "--version": "1.2.3", "--image": IMAGE, "--postgres": POSTGRES, "--from": "1.0.0",
    "--notes": "https://forge.example/releases/tag/web-v1.2.3",
}  # fmt: skip


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, timeout=120, **more)


def manifest(**changes):
    options = {**GOOD, **{"--" + key.replace("_", "-"): value for key, value in changes.items()}}
    given = [part for key, value in options.items() for part in ((key, value) if value is not True else (key,))]
    return run(sys.executable, "-I", str(HERE / "make-manifest.py"), *given)


class Forge(http.server.ThreadingHTTPServer):
    """As much of Gitea as is asked for. `trouble` says how the next answers go wrong."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.releases, self.files, self.changes, self.asked = [], {}, [], []
        self.statuses = []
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
        release = {"id": number, "tag_name": tag, "draft": draft, "target_commitish": COMMIT, "assets": assets}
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
        if path == f"/commits/{COMMIT}/statuses":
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
            release["assets"].append({"id": len(forge.files) + 100, "name": name, "size": len(content), "browser_download_url": f"{forge.address.split('/api/')[0]}{where}"})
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
        self.green("test", "terraform", "proxmox", "updater", "image")

    def green(self, *jobs, status="success"):
        self.forge.statuses = [{"id": n, "context": f"Web Service / {job} (workflow_dispatch)", "status": status} for n, job in enumerate(jobs)]

    def ask(self, *arguments):
        return run(sys.executable, "-I", str(HERE / "forge.py"), *arguments, env=self.env)

    def check(self, version=None):
        return self.ask("check", version or self.version, COMMIT)

    # What is signed

    def test_what_a_manifest_says(self):
        done = manifest()
        self.assertEqual(done.returncode, 0, done.stderr)
        highest = max(int(path.name[:4]) for path in (ROOT / "web/server/migrations").glob("*.sql"))
        self.assertEqual(json.loads(done.stdout), {
            "format": 1, "version": "1.2.3", "image": IMAGE, "postgres": POSTGRES, "migration": highest,
            "from": "1.0.0", "updater": 1, "critical": False, "by_hand": False, "notes": GOOD["--notes"],
        })  # fmt: skip
        self.assertTrue(json.loads(manifest(critical=True).stdout)["critical"])
        self.assertTrue(json.loads(manifest(by_hand=True).stdout)["by_hand"])

    def test_a_manifest_without_a_digest_is_not_made(self):
        digest = "sha256:" + "a" * 64
        for option, value in (
            ("image", "registry.example/triple-c-web:1.2.3"), ("image", ""), ("image", digest), ("image", "registry.example/triple-c-web"),
            ("image", IMAGE[:-1]), ("image", IMAGE + "\n"), ("image", IMAGE + " x"), ("image", IMAGE.upper()),
            ("postgres", "postgres:18-alpine"), ("postgres", "postgres:18@sha256:"), ("from", "1.2.4"),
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
        changes = ({"version": "1.2.4"}, {"more": 1}, {"critical": "no"}, {"migration": True}, {"format": 2}, {"image": "x"}, {"by_hand": 0})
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
            for draft in (False, True):
                with self.subTest(tag, draft=draft):
                    del self.forge.releases[2:]
                    # On the last of several pages.
                    for number in range(120):
                        self.forge.add(f"v0.0.{number}")
                    self.forge.add(tag, draft)
                    self.assertIn(tag, self.check().stderr)
                    self.assertNotEqual(self.check().returncode, 0)

    def test_the_version_is_the_programs(self):
        done = self.check("9.9.9")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("Cargo.toml", done.stderr)

    def test_the_tests_were_green_for_this_commit(self):
        jobs = re.findall(r"^  (\w+):\n    runs-on", (WORKFLOWS / "web.yml").read_text(), re.M)
        self.assertGreater(len(jobs), 3)
        self.green(*jobs)
        self.assertEqual(self.check().returncode, 0)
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

    # Publishing

    def draft(self):
        path = self.dir / "release.json"
        path.write_text(manifest(version=self.version, **{"from": "0.0.1"}).stdout)
        return self.ask("draft", self.version, COMMIT, str(path))

    def test_it_makes_a_draft_and_nothing_more(self):
        self.forge.add("web-v0.0.1")
        done = self.draft()
        self.assertEqual(done.returncode, 0, done.stderr)
        release = self.forge.releases[-1]
        self.assertEqual((release["tag_name"], release["draft"], release["target_commitish"]), (f"web-v{self.version}", True, COMMIT))
        self.assertEqual([one["name"] for one in release["assets"]], ["release.json"])
        self.assertEqual(self.forge.files[f"/files/{release['id']}/release.json"], (self.dir / "release.json").read_bytes())
        # A second one changes nothing.
        changes = list(self.forge.changes)
        self.assertNotEqual(self.draft().returncode, 0)
        self.assertEqual(self.forge.changes, changes)

    def test_no_answer_publishes_nothing(self):
        for trouble in ("silent", "half", "uncounted", 500, 502, 404, 403):
            for verb in ("check", "draft"):
                with self.subTest(trouble=trouble, verb=verb):
                    self.forge.trouble = lambda method, path, trouble=trouble: trouble if method == "GET" else None
                    done = self.check() if verb == "check" else self.draft()
                    self.assertNotEqual(done.returncode, 0)
                    self.assertNotIn("Traceback", done.stderr)
                    self.assertNotIn("fake-token", done.stderr + done.stdout)
                    self.assertEqual((self.forge.changes, self.forge.releases), ([], []))

    def test_a_list_that_is_not_whole_is_no_answer(self):
        self.forge.add("v1.0.0")
        self.forge.add(f"web-v{self.version}", draft=True)
        changes = list(self.forge.changes)
        self.forge.trouble = lambda method, path: "short" if path.endswith("/releases") else None
        self.assertIn("without a result", self.check().stderr)
        self.assertNotEqual(self.draft().returncode, 0)
        self.assertEqual(self.forge.changes, changes)

    def test_no_answer_is_asked_again(self):
        for trouble in ("silent", "half", 502):
            with self.subTest(trouble):
                self.forge.releases.clear()
                seen = set()

                def once(method, path, seen=seen, trouble=trouble):
                    is_new = (method, path) not in seen
                    seen.add((method, path))
                    return trouble if is_new else None

                self.forge.trouble = once
                done = self.draft()
                self.assertEqual(done.returncode, 0, done.stderr)
                # Whatever was heard of it, there is one.
                self.assertEqual(len(self.forge.releases), 1)
                self.assertEqual([one["name"] for one in self.forge.releases[0]["assets"]], ["release.json"])
                seen.clear()
                done = self.sign(self.key("key-" + str(trouble)))
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertFalse(self.forge.releases[0]["draft"])

    def test_an_answer_that_was_lost_makes_nothing_twice(self):
        seen = set()

        def lost(method, path):
            is_new = method == "POST" and path not in seen
            seen.add(path)
            return "lost" if is_new else None

        self.forge.trouble = lost
        done = self.draft()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(self.forge.releases), 1)
        self.assertEqual([one["name"] for one in self.forge.releases[0]["assets"]], ["release.json"])

    # Signing

    def key(self, name="key"):
        path = self.dir / name
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", str(path))
        return path

    def sign(self, key, typed=None):
        return run("bash", str(HERE / "sign.sh"), self.version, str(key), env=self.env, input=(typed or self.version) + "\n")

    def verify(self, key, content, signature, namespace="triple-c-web-release"):
        allowed = self.dir / "allowed"
        allowed.write_text("release " + Path(f"{key}.pub").read_text())
        path = self.dir / "signature"
        path.write_bytes(signature)
        return run("ssh-keygen", "-Y", "verify", "-f", str(allowed), "-I", "release", "-n", namespace, "-s", str(path), input=content.decode()).returncode == 0

    def test_it_is_signed_and_then_published(self):
        self.assertEqual(self.draft().returncode, 0)
        key = self.key()
        done = self.sign(key)
        self.assertEqual(done.returncode, 0, done.stderr + done.stdout)
        # The maintainer has seen what they signed.
        self.assertIn(IMAGE, done.stdout)
        release = self.forge.releases[-1]
        self.assertFalse(release["draft"])
        self.assertEqual(sorted(one["name"] for one in release["assets"]), ["release.json", "release.json.sig"])
        # Before that, it was no release.
        self.assertEqual(self.forge.changes[-1], f"PATCH /releases/{release['id']}")

    def test_the_signature_holds_for_this_namespace_only(self):
        self.draft()
        key, other = self.key(), self.key("other")
        self.sign(key)
        files = {one["name"]: self.forge.files[f"/files/1/{one['name']}"] for one in self.forge.releases[0]["assets"]}
        content, signature = files["release.json"], files["release.json.sig"]
        self.assertTrue(self.verify(key, content, signature))
        self.assertFalse(self.verify(key, content, signature, "file"))
        self.assertFalse(self.verify(other, content, signature))

    def test_a_changed_byte_is_noticed(self):
        self.draft()
        key = self.key()
        self.sign(key)
        content, signature = (self.forge.files[f"/files/1/{name}"] for name in ("release.json", "release.json.sig"))
        self.assertTrue(self.verify(key, content, signature))
        self.assertFalse(self.verify(key, content.replace(b'"critical":false', b'"critical":true '), signature))
        self.assertFalse(self.verify(key, content + b"\n", signature))

    def test_what_changed_while_it_was_signed_is_not_published(self):
        self.draft()
        original = self.forge.files["/files/1/release.json"]

        def change(method, path):
            if method == "POST":
                self.forge.files["/files/1/release.json"] = original.replace(b"a" * 64, b"d" * 64)

        self.forge.trouble = change
        self.assertNotEqual(self.sign(self.key()).returncode, 0)
        self.assertTrue(self.forge.releases[0]["draft"])

    def test_what_is_not_confirmed_or_not_right_is_not_signed(self):
        key = self.key()
        self.assertNotEqual(self.sign(key).returncode, 0)  # there is none
        self.draft()
        before = list(self.forge.changes)
        self.assertNotEqual(self.sign(key, typed="no").returncode, 0)
        self.assertNotEqual(self.sign(self.dir / "nothing").returncode, 0)
        self.forge.files["/files/1/release.json"] = manifest(version="9.9.9").stdout.encode()
        self.assertNotEqual(self.sign(key).returncode, 0)
        self.assertEqual(self.forge.changes, before)
        self.assertTrue(self.forge.releases[0]["draft"])

    def test_signing_can_be_done_again_after_it_was_cut_off(self):
        self.draft()
        key = self.key()
        self.forge.trouble = lambda method, path: 502 if method == "PATCH" else None
        self.assertNotEqual(self.sign(key).returncode, 0)
        self.assertTrue(self.forge.releases[0]["draft"])
        self.forge.trouble = lambda method, path: None
        # With another key, so the first signature must go.
        key = self.key("other")
        self.assertEqual(self.sign(key).returncode, 0)
        self.assertEqual(sorted(one["name"] for one in self.forge.releases[0]["assets"]), ["release.json", "release.json.sig"])
        content, signature = (self.forge.files[f"/files/1/{name}"] for name in ("release.json", "release.json.sig"))
        self.assertTrue(self.verify(key, content, signature))
        # A release is not signed a second time.
        changes = list(self.forge.changes)
        self.assertNotEqual(self.sign(key).returncode, 0)
        self.assertEqual(self.forge.changes, changes)

    def test_the_token_goes_nowhere_else(self):
        self.env["TCW_FORGE"] = "http://192.0.2.1/api/v1/repos/x/y"
        done = self.check()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("https", done.stderr)

    # The workflows

    def steps(self):
        text = (WORKFLOWS / "web-release.yml").read_text()
        return text, re.split(r"(?m)^      - (?=name: )", text)[1:]

    def test_it_publishes_nothing_off_main(self):
        text, steps = self.steps()
        # It is started by hand, and by nothing else.
        self.assertRegex(text, r"(?m)^on:\n  workflow_dispatch:\n    inputs:\n")
        self.assertEqual(re.findall(r"(?m)^  \w+:$", text.split("\non:\n")[1].split("\njobs:")[0].split("\nenv:")[0]), ["  workflow_dispatch:"])
        self.assertRegex(text, r"(?s)      publish:.*?default: \"false\"")
        condition = "if: gitea.ref == 'refs/heads/main' && gitea.event.inputs.publish == 'true'"
        # Each secret and each command that sends something.
        sends = re.compile(r"secrets\.|docker (login|push)|--push|login-action|build-push-action|forge\.py draft|curl|git push")
        publishing = [step for step in steps if sends.search(step)]
        self.assertGreaterEqual(len(publishing), 3)
        for step in publishing:
            with self.subTest(step.splitlines()[0]):
                if re.search(r"forge\.py check", step):
                    self.assertNotRegex(step.replace("secrets.REGISTRY_TOKEN", ""), sends)
                else:
                    self.assertIn("\n        " + condition + "\n", step)
        # Nothing of what somebody typed gets into a script.
        for step in steps:
            for script in re.findall(r"(?s)\n        run: (.*)", step):
                self.assertNotIn("${{", script)
                done = run("bash", "-n", input=re.sub(r"(?m)^          ", "", script.removeprefix("|\n")))
                self.assertEqual(done.stderr, "")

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
