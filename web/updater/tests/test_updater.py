"""What the updater decides, with a service that only says what it is told. How it exchanges
a real one is in test_compose.py."""

import contextlib
import datetime
import fcntl
import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kit

sys.dont_write_bytecode = True
OLD = kit.NAME + "@sha256:" + "0" * 64
ALWAYS = {"days": 127, "starts": "00:00:00", "minutes": 720, "zone": "UTC"}


class Test(unittest.TestCase):
    def setUp(self):
        self.enterContext(contextlib.chdir("/"))
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.updater = kit.load(self.directory)
        self.forge = kit.Forge()
        self.addCleanup(self.forge.server_close)
        self.addCleanup(self.forge.shutdown)
        self.key = kit.make_key(self.directory)
        kit.config(self.directory, self.forge, self.key)
        self.updater.save(self.updater.FILE, json.dumps({"current": {"version": "1.0.0", "image": OLD}}))
        test = self

        class Service(self.updater.Service):
            """`row` is what the database answers: a dictionary, text, or an error."""

            def container(self):
                return "0123456789ab", "running", test.image

            def query(self, statement, **values):
                if statement == test.updater.SAY:
                    test.said = json.loads(values["status"])
                    return 0, "", ""
                if statement == test.updater.AT_WORK:
                    return test.jobs
                if isinstance(test.row, tuple):
                    return test.row
                return 0, (test.row if isinstance(test.row, str) else json.dumps(test.row)) + "\n", ""

            def gets_well(self, version, seconds=None):
                test.looked_for.append((version, seconds))
                return True

        def update(_service, _config, release):
            self.installed.append(release["version"])

        self.updater.Service, self.updater.update = Service, update
        self.updater.tidy = lambda *_: None
        self.updater.ANSWER_SECONDS = 0
        self.image, self.said, self.jobs = OLD, None, (0, "0\n", "")
        self.installed, self.looked_for, self.commands = [], [], []
        self.row = self.switches()
        tell = self.updater.tell

        def only_ours(command, *more, **others):
            if command[0] == "ssh-keygen":
                return tell(command, *more, **others)
            self.commands.append(command)
            return 0, "", ""

        self.updater.tell = only_ours

    def switches(self, **changes):
        return {"enabled": True, "critical_at_once": False, "restart_host": False, "asked": None, **self.open(True), **changes}

    def open(self, is_open):
        """A window of 12 hours, open or not, on every day."""
        now = datetime.datetime.now(datetime.timezone.utc)
        starts = now - datetime.timedelta(hours=6 if is_open else 18)
        return {**ALWAYS, "starts": starts.strftime("%H:%M:00")}

    def run_it(self, *arguments):
        self.installed.clear()
        out, sys.argv = io.StringIO(), ["updater", *arguments]
        with contextlib.redirect_stdout(out):
            self.code = self.updater.main()
        self.out = out.getvalue()
        return self.installed

    def forget(self):
        """As if the last look were long ago."""
        self.updater.change(looked_at=0)

    # What is installed

    def test_a_signed_release_is_installed(self):
        self.forge.release(self.key, "1.1.0")
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.said["newest"], "1.1.0")
        self.assertIsNone(self.said["why_not"])

    def test_only_a_signed_release_is_taken(self):
        good, other = kit.manifest("1.1.0"), kit.make_key(self.directory, "other")
        for name, content, signature in (
            ("no signature", good, None),
            ("no file", None, kit.sign(self.key, good)),
            ("another key", good, kit.sign(other, good)),
            ("another namespace", good, kit.sign(self.key, good, "file")),
            ("a changed byte", good.replace(b"a1a1", b"a1a2", 1), kit.sign(self.key, good)),
            ("no text of a signature", good, b"signature"),
            ("nothing", b"", b""),
        ):
            with self.subTest(name):
                self.forge.releases.clear()
                self.forge.add("web-v1.1.0", content, signature)
                self.forget()
                self.assertEqual(self.run_it(), [])
                self.assertEqual((self.code, self.said["newest"]), (0, None))

    def test_a_signed_file_counts_only_for_its_own_version(self):
        content = kit.manifest("1.1.0")
        self.forge.add("web-v1.2.0", content, kit.sign(self.key, content))
        self.assertEqual(self.run_it(), [])

    def test_a_signed_file_that_makes_no_sense_is_not_taken(self):
        name = kit.NAME
        for changes in (
            {"image": name}, {"image": name + ":1.1.0"}, {"image": name + kit.DIGEST + "\n    privileged: true"},
            {"image": name + kit.DIGEST[:-1]}, {"image": 1}, {"from": "1"}, {"critical": "yes"}, {"updater": True}, {"by_hand": None},
        ):  # fmt: skip
            with self.subTest(changes):
                self.forge.releases.clear()
                self.forge.release(self.key, "1.1.0", **changes)
                self.forget()
                self.assertEqual(self.run_it(), [])
                self.assertEqual(self.code, 0)

    def test_either_of_two_keys_is_good(self):
        new = kit.make_key(self.directory, "new")
        kit.config(self.directory, self.forge, self.key, new)
        for number, key in enumerate((self.key, new), 1):
            self.forge.releases.clear()
            self.forge.release(key, f"1.{number}.0")
            self.forget()
            self.assertEqual(self.run_it(), [f"1.{number}.0"])

    def test_without_a_key_it_only_says_so(self):
        kit.config(self.directory, self.forge)
        self.forge.release(self.key, "1.1.0")
        self.assertEqual(self.run_it(), [])
        self.assertEqual((self.code, self.said["why_not"], self.forge.asked), (0, "no_key", []))
        self.assertEqual(self.run_it("first"), [])

    def test_an_older_or_equal_version_is_never_installed(self):
        self.updater.change(current={"version": "1.10.0", "image": OLD})
        for version in ("1.10.0", "1.9.9", "0.99.0"):
            self.forge.release(self.key, version, **{"from": "0.1.0"})
        self.assertEqual(self.run_it(), [])
        # Also not from what was found before, if there is no answer now.
        self.updater.change(newer=[json.loads(kit.manifest("1.9.9"))], looked_at=0)
        self.forge.trouble = "bad"
        self.assertEqual(self.run_it(), [])
        self.assertIsNone(self.said["newest"])

    def test_what_cannot_be_installed_is_announced_with_the_reason(self):
        for changes, reason in (
            ({"from": "1.0.1"}, "too_far"), ({"by_hand": True}, "by_hand"), ({"updater": 2}, "needs_newer_updater"),
            ({"format": 2}, "needs_newer_updater"), ({"image": "registry.example/other" + kit.DIGEST}, "other_image"),
        ):  # fmt: skip
            with self.subTest(reason):
                self.forge.releases.clear()
                self.forge.release(self.key, "1.2.0", **changes)
                self.forget()
                self.assertEqual(self.run_it(), [])
                self.assertEqual((self.said["newest"], self.said["why_not"]), ("1.2.0", reason))

    def test_it_goes_as_far_as_it_can(self):
        self.forge.release(self.key, "1.1.0")
        self.forge.release(self.key, "1.3.0", **{"from": "1.2.0"})
        self.forge.release(self.key, "1.2.0")
        self.assertEqual(self.run_it(), ["1.2.0"])

    def test_one_that_failed_or_was_cut_off_too_often_is_not_tried_again(self):
        self.forge.release(self.key, "1.1.0")
        for state, reason in (({"failed": ["1.1.0"]}, "failed"), ({"failed": [], "tries": {"1.1.0": 3}}, "tried_too_often")):
            self.updater.change(**state)
            self.assertEqual(self.run_it(), [])
            self.assertEqual(self.said["why_not"], reason)
        self.updater.change(tries={"1.1.0": 2})
        self.assertEqual(self.run_it(), ["1.1.0"])

    def test_an_image_of_the_operators_is_left_alone_until_the_first_time(self):
        self.image = "triple-c-web:local"
        self.forge.release(self.key, "1.1.0")
        self.assertEqual(self.run_it(), [])
        self.assertEqual((self.said["newest"], self.said["why_not"]), ("1.1.0", "own_image"))
        self.assertEqual(self.run_it("first"), ["1.1.0"])
        self.assertEqual(self.updater.load()["current"], {"version": None, "image": "triple-c-web:local"})

    def test_a_long_list_is_read_to_the_end(self):
        for number in range(60):
            self.forge.add(f"v0.4.{number}")
        self.forge.release(self.key, "1.1.0")
        self.assertEqual(self.run_it(), ["1.1.0"])

    def test_without_an_answer_the_old_time_stays(self):
        self.row = self.switches(enabled=False)
        self.forge.release(self.key, "1.1.0")
        self.run_it()
        long_ago = int(time.time()) - 100_000
        for trouble in ("bad", "half", "half a file", "uncounted", "more"):
            with self.subTest(trouble):
                self.updater.change(looked_at=long_ago)
                self.forge.trouble = trouble
                self.run_it()
                self.assertEqual(self.said["looked_at"], long_ago)
        self.forge.trouble = None
        self.run_it()
        self.assertGreater(self.said["looked_at"], long_ago)

    def test_it_asks_once_an_hour(self):
        self.run_it()
        self.run_it()
        self.assertEqual(len(self.forge.asked), 1)
        # Also if the clock was set back.
        self.updater.change(looked_at=int(time.time()) + 100_000)
        self.run_it()
        self.assertEqual(len(self.forge.asked), 2)

    def test_a_file_of_the_server_is_no_release(self):
        with self.assertRaises(self.updater.NoAnswer):
            self.updater.get(f"file://{self.directory}/updater.conf")

    # When

    def test_a_window_is_kept(self):
        self.forge.release(self.key, "1.1.0")
        for row in (self.switches(**self.open(False)), self.switches(enabled=False), "", (1, "", 'ERROR:  relation "service_update" does not exist')):
            self.row = row
            self.assertEqual(self.run_it(), [], row)
            self.assertEqual(self.code, 0)
        self.row = self.switches()
        self.assertEqual(self.run_it(), ["1.1.0"])

    def test_the_window_is_the_one_of_the_service(self):
        """As the tests of web/server/src/updates/window.rs."""
        def at(text):
            return datetime.datetime.fromisoformat(text).timestamp()

        berlin = {"days": 127, "minutes": 60, "zone": "Europe/Berlin"}
        for row, opens in (
            # 2030-03-31, 2:30 does not exist: it is 3:30, which is 1:30 UTC.
            ({**berlin, "starts": "02:30:00"}, "2030-03-31T01:30:00+00:00"),
            # 2030-10-27, 2:30 comes twice: it is the second.
            ({**berlin, "starts": "02:30:00"}, "2030-10-27T01:30:00+00:00"),
            # Only on Mondays, and over midnight.
            ({**berlin, "starts": "23:30:00", "days": 1}, "2030-01-07T22:30:00+00:00"),
        ):
            start = at(opens)
            found = [self.updater.is_open(row, start + minutes * 60) for minutes in (-1, 0, 59, 60)]
            self.assertEqual(found, [False, True, True, False], (row, opens))
        self.assertFalse(self.updater.is_open({**berlin, "starts": "23:30:00", "days": 1}, at("2030-01-08T22:45:00+00:00")))

    def test_critical_goes_at_once_only_if_allowed(self):
        closed = self.open(False)
        self.forge.release(self.key, "1.1.0", critical=True)
        # The newest one has it too, without being critical itself.
        self.forge.release(self.key, "1.2.0")
        self.row = self.switches(**closed)
        self.assertEqual(self.run_it(), [])
        self.assertTrue(self.said["critical"])
        self.row = self.switches(critical_at_once=True, enabled=False, **closed)
        self.assertEqual(self.run_it(), [])
        self.row = self.switches(critical_at_once=True, **closed)
        self.assertEqual(self.run_it(), ["1.2.0"])
        self.forge.releases.pop(0)
        self.forget()
        self.assertEqual(self.run_it(), [])

    def test_now_counts_once_and_not_for_long(self):
        self.forge.release(self.key, "1.1.0")
        now = int(time.time())
        closed = {"enabled": False, **self.open(False)}
        self.row = self.switches(asked=now - 7200, **closed)
        self.assertEqual(self.run_it(), [])
        self.row = self.switches(asked=now - 60, **closed)
        self.updater.change(tries={"1.1.0": 3})
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.run_it(), [])
        self.row = self.switches(asked=now - 30, **closed)
        self.assertEqual(self.run_it(), ["1.1.0"])

    # What the database can say

    def test_the_row_cannot_say_what(self):
        self.forge.release(self.key, "1.1.0")
        evil = ("'; DROP TABLE jobs; --", "$(touch /tmp/x)", "../../etc/shadow", "a\nb", "\0", "x" * 1_000_000, -1, 10**30, 1.5, True, None, [], {})
        for name in ("enabled", "critical_at_once", "restart_host", "days", "starts", "minutes", "zone", "asked"):
            for value in evil:
                good = {"asked": (None, -1, 10**30), "enabled": (True,), "critical_at_once": (True,), "restart_host": (True,)}.get(name, ())
                if any(value is one for one in good):
                    continue
                self.row = self.switches(**{name: value})
                self.assertEqual(self.run_it(), [], (name, value))
                self.assertEqual(self.code, 0)
        for text in ("[]", "null", "1", "{", "\x00", '{"enabled": true}'):
            self.row = text
            self.assertEqual(self.run_it(), [], text)
        # The service does not take these either: their clock is not the one on the wall.
        for zone in ("Etc/GMT+5", "EST5EDT"):
            self.row = self.switches(zone=zone)
            self.assertEqual(self.run_it(), [], zone)
        # More than it asks for has no effect.
        self.row = self.switches(image="registry.example/other", version="9.9.9", releases="https://other.example")
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.commands, [])

    def test_no_answer_of_the_database_is_not_no_window(self):
        self.row = (1, "", "could not connect")
        self.assertEqual(self.run_it(), [])
        self.assertEqual(self.code, 1)
        self.assertIsNone(self.said)

    def test_the_host_says_no(self):
        kit.config(self.directory, self.forge, self.key, updates="no", restart_host="no")
        self.forge.release(self.key, "1.1.0", critical=True)
        (self.directory / "reboot-required").touch()
        self.row = self.switches(critical_at_once=True, restart_host=True, asked=int(time.time()))
        self.assertEqual(self.run_it(), [])
        self.assertEqual(self.commands, [])
        self.assertEqual(self.said["newest"], "1.1.0")

    def test_a_configuration_that_is_not_good_ends_it(self):
        path = self.directory / "updater.conf"
        good = path.read_text()
        for bad in (
            good + "more = 1\n", good + "updates = no\n", good.replace("updates = yes", "updates = maybe"), good.replace("updates = yes\n", ""),
            good.replace("http://127", "http://x127"), good.replace(kit.NAME, kit.NAME + ":latest"), good + "key = ssh-ed25519 AAAA\nkey = ssh-ed25519 AAAA\n",
            good + 'key = namespaces="*" ssh-ed25519 AAAA\n', good.replace("directory = /", "directory = "),
        ):  # fmt: skip
            path.write_text(bad)
            self.run_it()
            self.assertEqual((self.code, self.said), (1, None), bad)
            self.assertIn("updater.conf", self.out)

    # The server

    def restart(self, *arguments):
        self.commands.clear()
        self.run_it(*arguments)
        return self.commands == [["systemctl", "reboot"]]

    def test_the_server_is_restarted_only_if_all_agree(self):
        wanted = self.directory / "reboot-required"
        self.row = self.switches(restart_host=True)
        self.assertFalse(self.restart())
        self.assertIsNone(self.said["restart_since"])
        wanted.touch()
        os.utime(wanted, (1_000_000, 1_000_000))
        for row in (self.switches(), self.switches(restart_host=True, **self.open(False)), ""):
            self.row = row
            self.assertFalse(self.restart(), row)
            self.assertEqual(self.said["restart_since"], 1_000_000)
        # The two switches do not depend on each other.
        self.row = self.switches(restart_host=True, enabled=False)
        self.assertTrue(self.restart())

    def test_once_a_day(self):
        (self.directory / "reboot-required").touch()
        self.row = self.switches(restart_host=True)
        self.assertTrue(self.restart())
        for number in range(3):
            (self.directory / "boot_id").write_text(f"boot {number}\n")
            self.assertFalse(self.restart())
        self.updater.change(restarted_at=int(time.time()) - 24 * 3600)
        self.assertTrue(self.restart())

    def test_not_while_apt_runs(self):
        (self.directory / "reboot-required").touch()
        self.row = self.switches(restart_host=True)
        held = self.directory / "proc/123/fd"
        held.mkdir(parents=True)
        (held / "1").symlink_to("/dev/null")
        for name in ("/var/lib/dpkg/lock", "/var/lib/dpkg/lock-frontend", "/var/lib/apt/lists/lock", "/var/cache/apt/archives/lock"):
            (held / "4").symlink_to(name)
            self.assertFalse(self.restart(), name)
            (held / "4").unlink()
        self.assertTrue(self.restart())

    def test_not_while_a_system_installs(self):
        (self.directory / "reboot-required").touch()
        self.row = self.switches(restart_host=True)
        for jobs in ((0, "1\n", ""), (0, "", ""), (1, "0\n", "no answer"), (0, "none\n", "")):
            self.jobs = jobs
            self.assertFalse(self.restart(), jobs)
        self.jobs = (0, "0\n", "")
        self.assertTrue(self.restart())

    def test_not_in_the_middle_of_an_update(self):
        (self.directory / "reboot-required").touch()
        self.forge.release(self.key, "1.1.0")
        self.row = self.switches(restart_host=True)

        def no_answer(*_):
            self.updater.change(step="back")
            raise self.updater.NoAnswer("Docker")

        self.updater.update = no_answer
        self.updater.GO_ON["back"] = no_answer
        self.assertFalse(self.restart())
        self.assertFalse(self.restart())
        self.assertEqual(self.code, 1)

    def test_after_the_start_it_looks_whether_the_service_is_well(self):
        (self.directory / "reboot-required").touch()
        self.row = self.switches(restart_host=True)
        self.assertTrue(self.restart())
        # It is still the same boot.
        self.run_it()
        self.assertEqual(self.looked_for, [])
        (self.directory / "boot_id").write_text("second\n")
        self.run_it()
        self.assertEqual(self.looked_for, [("1.0.0", self.updater.START_SECONDS)])
        self.assertEqual(self.said["after_restart"], "well")
        self.run_it()
        self.assertEqual(len(self.looked_for), 1)

    def test_a_server_without_that_file_is_not_known(self):
        (self.directory / "os-release").write_text("ID=fedora\n")
        self.row = self.switches(restart_host=True)
        self.assertFalse(self.restart())
        self.assertEqual(self.said["restart_since"], "unknown")

    # Itself

    def test_two_at_once(self):
        self.forge.release(self.key, "1.1.0")
        with open(self.updater.LOCK, "a") as file:
            fcntl.flock(file, fcntl.LOCK_EX)
            self.assertEqual(self.run_it(), [])
            self.assertEqual(self.code, 0)
        self.assertEqual(self.run_it(), ["1.1.0"])

    def test_the_service_can_read_go_and_nobody_else_the_rest(self):
        self.enterContext(self.mask())
        self.run_it()
        self.updater.write_go("1.1.0")
        self.updater.change(step=None)
        go = Path(self.updater.GO)
        self.assertEqual((go / "go").read_text(), "1.1.0")
        modes = [path.stat().st_mode & 0o777 for path in (go, go / "go", Path(self.updater.FILE))]
        self.assertEqual([oct(mode) for mode in modes], ["0o755", "0o644", "0o600"])

    @contextlib.contextmanager
    def mask(self):
        before = os.umask(0o077)
        try:
            yield
        finally:
            os.umask(before)

    def test_a_state_that_cannot_be_read_ends_it(self):
        Path(self.updater.FILE).write_text('{"step": "go')
        self.assertEqual(self.run_it(), [])
        self.assertEqual((self.code, self.said), (1, None))

    def test_an_answer_does_not_fill_the_disk(self):
        module = kit.load(self.directory)
        with self.assertRaises(module.NoAnswer):
            module.tell(["sh", "-c", f"head -c 100000000 /dev/zero && touch {self.directory}/whole"], 60)
        self.assertFalse((self.directory / "whole").exists())
        code, text, _ = module.tell(["echo", "yes"])
        self.assertEqual((code, text), (0, "yes\n"))
        self.assertEqual(module.tell(["sleep", "60"], 0.1)[0], None)

    def test_the_files_for_systemd_are_good(self):
        self.enterContext(contextlib.chdir(self.directory))
        for name in ("service", "timer"):
            text = (kit.HERE.parent / f"triple-c-web-updater.{name}").read_text()
            Path(f"triple-c-web-updater.{name}").write_text(text.replace("/usr/local/sbin/triple-c-web-updater", "/bin/true"))
        done = subprocess.run(["systemd-analyze", "verify", "--man=no", "./triple-c-web-updater.service", "./triple-c-web-updater.timer"], capture_output=True, text=True)
        self.assertNotIn("triple-c-web-updater", done.stderr)

    def test_the_example_of_the_configuration_is_good(self):
        text = (kit.HERE.parent / "updater.conf.example").read_text()
        (self.directory / "updater.conf").write_text(text)
        self.assertEqual(self.updater.read_config()["key"], [])
        (self.directory / "updater.conf").write_text(text.replace("#key = ssh-ed25519 AAAA...", "key = ssh-ed25519 AAAA"))
        self.assertEqual(len(self.updater.read_config()["key"]), 1)


if __name__ == "__main__":
    unittest.main()
