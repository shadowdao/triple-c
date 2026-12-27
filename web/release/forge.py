#!/usr/bin/python3 -I
"""Asks the forge about releases of the web service, and makes them.

  forge.py check VERSION COMMIT           whether there may be one
  forge.py publish VERSION COMMIT DIR     makes it, with the files in DIR
  forge.py renew VERSION FILE             exchanges what says that it is the newest one

TCW_FORGE is the address of the repository's API, https://…/api/v1/repos/OWNER/NAME, and
TCW_FORGE_TOKEN a token that may write releases.

No answer, or one that cannot be read, never counts as "there is none": it is asked again a
few times, and then this ends, and nothing was changed.
"""

import http.client
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FORGE = os.environ.get("TCW_FORGE", "").rstrip("/")
TOKEN = os.environ.get("TCW_FORGE_TOKEN", "")
PAUSE = float(os.environ.get("TCW_FORGE_PAUSE", "5"))
TRIES = 4
PAGE = 50
MOST = 1 << 20


class NoAnswer(Exception):
    pass


class Stay(urllib.request.HTTPRedirectHandler):
    """The token goes to the forge, and nowhere that it points to."""

    def redirect_request(self, *_):
        return None


def send(method, address, body=None, kind="application/json"):
    """Once. The answer, whole and with a good code, or NoAnswer."""
    asked = urllib.request.Request(address, body, method=method)
    asked.add_header("Authorization", f"token {TOKEN}")
    asked.add_header("Content-Type", kind)
    try:
        with urllib.request.build_opener(Stay).open(asked, timeout=60) as answer:
            found = answer.read(MOST + 1)
            if len(found) > MOST:
                raise NoAnswer("the answer is too long")
            # Python does not say that the rest is missing.
            if answer.headers.get("Content-Length", str(len(found))) != str(len(found)):
                raise NoAnswer("the answer is not whole")
            return found, answer.headers
    except urllib.error.HTTPError as error:
        error.close()
        raise NoAnswer(f"the forge says {error.code}") from None
    except (OSError, http.client.HTTPException) as error:
        raise NoAnswer(f"the forge does not answer ({type(error).__name__})") from None


def again(what):
    """Only for what may be done twice."""
    for left in reversed(range(TRIES)):
        try:
            return what()
        except NoAnswer:
            if not left:
                raise
            time.sleep(PAUSE)


def tell(method, path, body=None):
    found, headers = send(method, FORGE + path, None if body is None else json.dumps(body).encode())
    try:
        return json.loads(found or b"{}"), headers
    except ValueError:
        raise NoAnswer("the forge's answer cannot be read") from None


def all_of(path):
    """Every page. The forge says how many there are, so none is lost."""

    def ask():
        found, page = [], 1
        while True:
            some, headers = tell("GET", f"{path}?page={page}&limit={PAGE}")
            count = headers.get("X-Total-Count", "")
            if not isinstance(some, list) or not count.isdecimal():
                raise NoAnswer("the forge's list cannot be read")
            found += some
            if not some or len(found) >= int(count):
                break
            page += 1
        if len(found) != int(count):
            raise NoAnswer("the forge's list is not whole")
        return found

    return again(ask)


def number(version):
    return tuple(map(int, version.split(".")))


def of(version):
    """The release or draft of this version, or None."""
    found = [one for one in all_of("/releases") if one["tag_name"] == f"web-v{version}"]
    if len(found) > 1:
        sys.exit(f"There are {len(found)} drafts for web-v{version}. Remove them first.")
    return found[0] if found else None


def not_after(version, is_there=False):
    """Ends it if there is a release that is higher, or this one if it is not to be there."""
    for one in all_of("/releases"):
        tag = re.fullmatch(r"web-v([0-9]+\.[0-9]+\.[0-9]+)", one["tag_name"])
        if not tag or one["draft"]:
            continue
        if number(tag.group(1)) > number(version) or (tag.group(1) == version and not is_there):
            sys.exit(f"There is a release {tag.group()} already, and {version} is not higher.")


def jobs():
    """What the forge calls the jobs of web.yml. One that several runners share is there once for each part."""
    names = []
    text = (ROOT / ".gitea/workflows/web.yml").read_text()
    for name, body in re.findall(r"^  ([\w-]+):\n(    runs-on.*\n(?:    .*\n|\s*\n)*)", text, re.M):
        parts = re.search(r"^      matrix:\n        part: \[([0-9, ]+)\]\n(?!        \w)", body, re.M)
        if parts:
            names += [f"{name} ({part.strip()})" for part in parts.group(1).split(",")]
        elif "matrix:" in body:
            sys.exit(f"The parts of the job {name} in web.yml cannot be read.")
        else:
            names.append(name)
    return names


def check(version, commit):
    said = re.search(r'^version = "(.*)"$', (ROOT / "web/server/Cargo.toml").read_text(), re.M).group(1)
    if said != version:
        sys.exit(f"web/server/Cargo.toml says {said}, not {version}.")
    not_after(version)
    # It runs for pull requests, so on `main` somebody starts it by hand before a release.
    last = {}
    for one in sorted(all_of(f"/commits/{commit}/statuses"), key=lambda one: one["id"]):
        found = re.fullmatch(r"Web Service / (.+) \(\w+\)", one["context"])
        if found:
            last[found.group(1)] = one["status"]
    if missing := [job for job in jobs() if last.get(job) != "success"]:
        sys.exit(f"web.yml was not green for this commit: {', '.join(missing)}. Start it by hand on main first.")
    print(f"web-v{version} can be released from {commit}.")


def with_file(release, name, content):
    """Adds a file. Ends when it has seen it there, so a lost answer does no harm."""
    where = f"/releases/{release['id']}"
    for left in reversed(range(TRIES)):
        for one in again(lambda: tell("GET", where))[0]["assets"]:
            if one["name"] == name:
                if again(lambda one=one: get(one)) == content:
                    return
                again(lambda one=one: send("DELETE", f"{FORGE}{where}/assets/{one['id']}"))
        if not left:
            break
        mark = uuid.uuid4().hex
        head = (
            f'--{mark}\r\nContent-Disposition: form-data; name="attachment"; filename="{name}"\r\n'
            "Content-Type: application/octet-stream\r\n\r\n"
        )
        body = head.encode() + content + f"\r\n--{mark}--\r\n".encode()
        try:
            send("POST", f"{FORGE}{where}/assets?name={name}", body, f"multipart/form-data; boundary={mark}")
        except NoAnswer:
            time.sleep(PAUSE)
    raise NoAnswer(f"{name} could not be added")


def get(asset):
    address = asset["browser_download_url"]
    if not address.startswith(FORGE.split("/api/")[0] + "/"):
        sys.exit("The forge says that the file is somewhere else.")
    return send("GET", address)[0]


def publish(version, commit, directory):
    files = {path.name: path.read_bytes() for path in sorted(Path(directory).iterdir())}
    new = {
        "tag_name": f"web-v{version}", "target_commitish": commit, "name": f"Triple-C Web {version}",
        "body": "", "draft": True, "prerelease": False,
    }  # fmt: skip
    # There may be a draft of a try that was cut off. It gets what is right now.
    release = of(version)
    for _ in range(TRIES):
        if release:
            break
        try:
            tell("POST", "/releases", new)
        except NoAnswer:
            time.sleep(PAUSE)
        # Also if the answer was lost: it may be there.
        release = of(version)
    if not release:
        raise NoAnswer("the forge makes no draft")
    if not release["draft"]:
        sys.exit(f"web-v{version} is published already.")
    for name, content in files.items():
        with_file(release, name, content)
    where = f"/releases/{release['id']}"
    there = again(lambda: tell("GET", where))[0]["assets"]
    for one in there:
        if one["name"] not in files:
            again(lambda one=one: send("DELETE", f"{FORGE}{where}/assets/{one['id']}"))
        elif again(lambda one=one: get(one)) != files[one["name"]]:
            sys.exit(f"The forge has changed {one['name']}. Nothing was published.")
    done, _ = again(lambda: tell("PATCH", where, new | {"draft": False}))
    if done.get("draft") is not False:
        sys.exit("The forge did not publish it.")
    print(f"web-v{version} is published.")


def renew(version, file):
    release = of(version)
    if release is None or release["draft"]:
        sys.exit(f"There is no release web-v{version}.")
    not_after(version, is_there=True)
    path = Path(file)
    # The new one first, so there is one at any time.
    with_file(release, path.name, path.read_bytes())
    for one in release["assets"]:
        if one["name"].startswith("newest-") and one["name"] != path.name:
            again(lambda one=one: send("DELETE", f"{FORGE}/releases/{release['id']}/assets/{one['id']}"))
    print(f"web-v{version} is the newest one, for 90 days from now on.")


def main():
    verbs = {"check": (check, 2), "publish": (publish, 3), "renew": (renew, 2)}
    verb, arguments = sys.argv[1:2], sys.argv[2:]
    if not verb or verb[0] not in verbs or len(arguments) != verbs[verb[0]][1]:
        sys.exit(__doc__)
    if not re.fullmatch(r"\d+\.\d+\.\d+", arguments[0], re.A):
        sys.exit("A version is three numbers, like 1.2.3.")
    if not re.match(r"https://|http://127\.0\.0\.1:", FORGE) or "/api/" not in FORGE:
        sys.exit("TCW_FORGE is no https address of an API.")
    try:
        verbs[verb[0]][0](*arguments)
    except NoAnswer as error:
        sys.exit(f"Ended without a result: {error}.")
    except (KeyError, TypeError, AttributeError):
        sys.exit("Ended without a result: the forge's answer is not what it should be.")


if __name__ == "__main__":
    main()
