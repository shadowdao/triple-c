#!/usr/bin/env python3
"""What package.py puts into the packages."""

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

EXTENSION = pathlib.Path(__file__).resolve().parent.parent


class Packages(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = pathlib.Path(directory.name)
        shutil.copytree(EXTENSION / "src", self.directory / "src")
        shutil.copy(EXTENSION / "package.py", self.directory)

    def package(self, to="out", *options):
        command = [sys.executable, self.directory / "package.py", self.directory / to, *options]
        return subprocess.run(command, capture_output=True, text=True)

    def made(self, to="out"):
        return sorted((self.directory / to).glob("*"))

    def test_an_update_from_1_1_asks_for_nothing_new(self):
        # A browser switches an extension that asks for more off, until the person agrees.
        before, now = (json.loads((EXTENSION / path / "manifest.json").read_text()) for path in ("tests/1.1.0", "src"))
        self.assertEqual((before.pop("version"), now.pop("version")), ("1.1.0", "1.2.0"))
        self.assertEqual(before, now)

    def test_a_file_that_does_not_belong_there_is_refused_by_name(self):
        for name in ("popup.js~", "icons/.DS_Store"):
            stray = self.directory / "src" / name
            stray.write_text("not mine")
            result = self.package()
            self.assertNotEqual(result.returncode, 0, name)
            self.assertIn(name, result.stderr)
            self.assertEqual(self.made(), [])
            stray.unlink()

    def test_a_file_that_is_missing_is_refused_by_name(self):
        (self.directory / "src/popup.js").unlink()
        result = self.package()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("popup.js", result.stderr)

    def test_nothing_in_a_package_depends_on_who_makes_it(self):
        self.assertEqual(self.package("a").returncode, 0)
        # Another time of the files, and another umask, change nothing.
        for path in (self.directory / "src").rglob("*.js"):
            path.touch()
            path.chmod(0o600)
        self.assertEqual(self.package("b").returncode, 0)
        self.assertEqual(len(self.made("a")), 2)
        for one, other in zip(self.made("a"), self.made("b")):
            self.assertEqual(one.read_bytes(), other.read_bytes())
            with zipfile.ZipFile(one) as archive:
                for entry in archive.infolist():
                    # Compressed bytes are up to the zlib that Python was built with.
                    self.assertEqual(entry.compress_type, zipfile.ZIP_STORED, entry.filename)
                    # Python writes the system it runs on unless it is told.
                    self.assertEqual(entry.create_system, 3, entry.filename)

    def test_each_browser_gets_its_own_manifest_and_the_owner_his_settings(self):
        result = self.package("out", "--firefox-id", "me@example.com", "--firefox-update-url", "https://example.com/u.json")
        self.assertEqual(result.returncode, 0, result.stderr)
        chromium, firefox = (json.loads(zipfile.ZipFile(path).read("manifest.json")) for path in self.made())
        self.assertNotIn("browser_specific_settings", chromium)
        self.assertNotIn("scripts", chromium["background"])
        self.assertNotIn("service_worker", firefox["background"])
        gecko = firefox["browser_specific_settings"]["gecko"]
        self.assertEqual((gecko["id"], gecko["update_url"]), ("me@example.com", "https://example.com/u.json"))
        self.assertNotEqual(self.package("no", "--firefox-update-url", "http://example.com/u.json").returncode, 0)


if __name__ == "__main__":
    unittest.main()
