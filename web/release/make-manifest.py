#!/usr/bin/python3 -I
"""Makes what the maintainer signs. The updater on each server installs only what it says.

  make-manifest.py --version 1.2.3 --commit … --image NAME@sha256:… --from 1.0.0
      --notes https://… [--critical] [--by-hand]
  make-manifest.py --read FILE VERSION      shows one, if it is one for this version
  make-manifest.py --newest VERSION         says that this is the newest one, for 90 days

--from is the oldest version that can be updated to it. With --by-hand somebody has to do
something first, so it is only announced, and so is each later one until that is done.
"""

import argparse
import datetime
import json
import re
import sys
from pathlib import Path

# A release that an older updater does not understand gets a higher one.
UPDATER = 1
VERSION = r"(0|[1-9][0-9]{0,5})(\.(0|[1-9][0-9]{0,5})){2}"
# No tag: it could name something else tomorrow.
IMAGE = r"[a-z0-9][a-z0-9.-]*(:[0-9]{1,5})?(/[a-z0-9][a-z0-9._-]*)*@sha256:[0-9a-f]{64}"
COMMIT = r"[0-9a-f]{40}"
# How long nobody has to renew it. Each release does.
DAYS = 90
NOTES = r"(https://|http://127\.0\.0\.1:)[A-Za-z0-9._:/~-]{1,200}"
FIELDS = {
    "format": lambda value: value == 1,
    "version": lambda value: fits(VERSION, value),
    "commit": lambda value: fits(COMMIT, value),
    "image": lambda value: fits(IMAGE, value),
    "from": lambda value: fits(VERSION, value),
    "updater": lambda value: 1 <= value <= 9999,
    "critical": lambda value: True,
    "by_hand": lambda value: True,
    "notes": lambda value: fits(NOTES, value),
}
TYPES = {"format": int, "updater": int, "critical": bool, "by_hand": bool}


def fits(pattern, value):
    return re.fullmatch(pattern, value) is not None


def number(version):
    return tuple(map(int, version.split(".")))


def checked(said):
    if not isinstance(said, dict) or list(said) != list(FIELDS):
        sys.exit("release.json: it does not have exactly the fields of a release")
    for name, is_good in FIELDS.items():
        if type(said[name]) is not TYPES.get(name, str) or not is_good(said[name]):
            sys.exit(f"release.json: {name} is not good: {said[name]!r:.200}")
    if number(said["from"]) > number(said["version"]):
        sys.exit("release.json: from is higher than version")
    return said


def text_of(said):
    return json.dumps(said, separators=(",", ":")) + "\n"


def read(path, version):
    text = Path(path).read_text(encoding="utf-8")
    try:
        said = checked(json.loads(text))
    except ValueError:
        sys.exit("release.json: it cannot be read")
    # So nothing is in it that is not shown here, like a name that comes twice.
    if text != text_of(said):
        sys.exit("release.json: it was not written by make-manifest.py")
    if said["version"] != version:
        sys.exit(f"release.json: it is for {said['version']}, not for {version}")
    for name, value in said.items():
        print(f"  {name:10} {value}")


def newest(version):
    if not fits(VERSION, version):
        sys.exit("A version is three numbers, like 1.2.3.")
    today = datetime.datetime.now(datetime.timezone.utc).date()
    until = today + datetime.timedelta(days=DAYS)
    print(text_of({"format": 1, "newest": version, "signed": str(today), "until": str(until)}), end="")


def main():
    if sys.argv[1:2] == ["--newest"] and len(sys.argv) == 3:
        return newest(sys.argv[2])
    if sys.argv[1:2] == ["--read"] and len(sys.argv) == 4:
        return read(*sys.argv[2:])
    options = argparse.ArgumentParser(allow_abbrev=False)
    for name in ("version", "commit", "image", "from", "notes"):
        options.add_argument("--" + name, required=True)
    options.add_argument("--critical", action="store_true")
    options.add_argument("--by-hand", action="store_true")
    given = vars(options.parse_args())
    given |= {"format": 1, "updater": UPDATER}
    print(text_of(checked({name: given[name] for name in FIELDS})), end="")


if __name__ == "__main__":
    main()
