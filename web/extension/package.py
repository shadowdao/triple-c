#!/usr/bin/env python3
"""Makes the two packages from src/. The files in them are the source's own; only
the manifest loses what is for the other browser.

A file in src/ that is not in FILES, or is missing there, is an error.

Usage: package.py DIRECTORY [--firefox-id ID] [--firefox-update-url URL]
"""

import argparse
import json
import pathlib
import zipfile

SOURCE = pathlib.Path(__file__).resolve().parent / "src"
FILES = [
    "background.js",
    "icons/128.png",
    "icons/16.png",
    "icons/32.png",
    "icons/48.png",
    "manifest.json",
    "page.js",
    "popup.html",
    "popup.js",
    "service.js",
    "setup.html",
    "setup.js",
    "style.css",
    "waiting.js",
]


def write(target, manifest):
    with zipfile.ZipFile(target, "w") as archive:
        for name in FILES:
            content = (SOURCE / name).read_bytes()
            if name == "manifest.json":
                content = (json.dumps(manifest, indent=2) + "\n").encode()
            # The same source gives the same bytes: no time, no system, and not
            # compressed, as that differs with the zlib of whoever makes it.
            entry = zipfile.ZipInfo(name, (2020, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_STORED
            entry.create_system = 3
            entry.external_attr = 0o644 << 16
            archive.writestr(entry, content)
    print(target)


def main():
    parser = argparse.ArgumentParser(description="Makes the packages for Chromium and Firefox.")
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--firefox-id", help="your own ID, like sign-in@example.com")
    parser.add_argument("--firefox-update-url", help="https address of your updates.json")
    options = parser.parse_args()
    if options.firefox_update_url and not options.firefox_update_url.startswith("https://"):
        parser.error("--firefox-update-url has to begin with https://")
    there = {path.relative_to(SOURCE).as_posix() for path in SOURCE.rglob("*") if not path.is_dir()}
    if wrong := sorted(there ^ set(FILES)):
        parser.error("not in FILES, or missing in src/: " + ", ".join(wrong))
    options.directory.mkdir(parents=True, exist_ok=True)

    chromium = json.loads((SOURCE / "manifest.json").read_text())
    version = chromium["version"]
    firefox = json.loads(json.dumps(chromium))

    del chromium["browser_specific_settings"]
    del chromium["background"]["scripts"]
    del firefox["background"]["service_worker"]
    del firefox["minimum_chrome_version"]
    gecko = firefox["browser_specific_settings"]["gecko"]
    if options.firefox_id:
        gecko["id"] = options.firefox_id
    if options.firefox_update_url:
        gecko["update_url"] = options.firefox_update_url

    write(options.directory / f"triple-c-sign-in-{version}-chromium.zip", chromium)
    write(options.directory / f"triple-c-sign-in-{version}-firefox.xpi", firefox)


if __name__ == "__main__":
    main()
