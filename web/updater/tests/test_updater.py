"""What the updater decides, with a service that only says what it is told. How it exchanges
a real one is in test_compose.py."""

import contextlib
import datetime
import fcntl
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock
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
                return "0123456789ab", "running", 0, test.image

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
                return "well"

        def update(_service, _config, release, may_stop):
            # Whether it may stop the service is asked only when all else is done.
            self.between()
            if may_stop(self.needs):
                self.installed.append(release["version"])
            else:
                self.updater.end("waits")

        self.updater.Service, self.updater.update = Service, update
        self.updater.tidy = lambda *_: None
        self.updater.ANSWER_SECONDS = 0
        self.between, self.needs = lambda: None, 60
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
        self.assertEqual(self.run_it("first", "--old"), [])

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

    def test_one_that_needs_a_hand_is_not_jumped_over(self):
        self.forge.release(self.key, "1.1.0", by_hand=True)
        self.forge.release(self.key, "1.2.0")
        self.assertEqual(self.run_it(), [])
        self.assertEqual((self.said["newest"], self.said["why_not"]), ("1.2.0", "by_hand"))
        self.updater.change(current={"version": "1.1.0", "image": OLD})
        self.assertEqual(self.run_it(), ["1.2.0"])

    def test_it_goes_as_far_as_it_can(self):
        self.forge.release(self.key, "1.1.0")
        self.forge.release(self.key, "1.3.0", **{"from": "1.2.0"})
        self.forge.release(self.key, "1.2.0")
        self.assertEqual(self.run_it(), ["1.2.0"])

    def test_one_that_failed_or_was_cut_off_too_often_is_not_tried_again(self):
        self.forge.release(self.key, "1.1.0")
        for state, reason in (({"failed": ["1.1.0"]}, "failed"), ({"failed": [], "tries": {"1.1.0": 3}}, "tried_too_often"), ({"tries": {}, "stops": {"1.1.0": 3}}, "tried_too_often")):
            self.updater.change(**state)
            self.assertEqual(self.run_it(), [])
            self.assertEqual(self.said["why_not"], reason)
        self.updater.change(tries={"1.1.0": 2}, stops={"1.1.0": 2})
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
        for trouble in ("bad", "half", "uncounted", "more"):
            with self.subTest(trouble):
                self.updater.change(looked_at=long_ago)
                self.forge.trouble = trouble
                self.run_it()
                self.assertEqual(self.said["looked_at"], long_ago)
        self.forge.trouble = None
        self.run_it()
        self.assertGreater(self.said["looked_at"], long_ago)

    def test_one_that_cannot_be_read_is_left_out_and_named(self):
        self.forge.release(self.key, "1.1.0", critical=True)
        good = kit.manifest("9.0.0")
        for reason, content, signature in (
            ("no_answer", b"x" * 20_000, kit.sign(self.key, good)), ("not_signed", good, None),
            ("bad_signature", good, b"signature"), ("not_understood", b"{}", kit.sign(self.key, b"{}")),
        ):  # fmt: skip
            with self.subTest(reason):
                del self.forge.releases[1:]
                self.forge.add("web-v9.0.0", content, signature)
                self.forget()
                self.assertEqual(self.run_it(), ["1.1.0"])
                self.assertEqual((self.said["left_out"], self.said["newest"]), ({"9.0.0": reason}, "1.1.0"))
        # One whose files are not there.
        self.forge.add("web-v9.1.0", good, b"")
        self.forge.gone = ("/web-v9.1.0/release.json",)
        self.forget()
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.said["left_out"], {"9.0.0": "not_understood", "9.1.0": "no_answer"})
        # It is asked for again with the next run, and not after an hour.
        self.forge.gone = ()
        self.row = self.switches(**self.open(False))
        self.run_it()
        self.assertEqual(self.said["left_out"]["9.1.0"], "bad_signature")

    # Whether that is all there is

    def test_a_statement_that_is_not_good_is_shown(self):
        self.updater.change(current={"version": "1.1.0", "image": OLD})
        other = kit.make_key(self.directory, "other")
        for case, newest, known in (
            ("good", kit.statement(self.key, "1.1.0"), "ok"),
            ("one that is hidden", kit.statement(self.key, "1.2.0"), "held_back"),
            ("run out", kit.statement(self.key, "1.1.0", -91, -1), "run_out"),
            ("the last day", kit.statement(self.key, "1.1.0", -90, 0), "ok"),
            ("none", None, "missing"),
            ("another key", kit.statement(other, "1.1.0"), "missing"),
            ("another namespace", kit.statement(self.key, "1.1.0", namespace="triple-c-web-release"), "missing"),
            ("from the day after tomorrow", kit.statement(self.key, "1.1.0", 2), "missing"),
            ("no line", b"x", "missing"),
        ):
            with self.subTest(case):
                self.updater.change(statement=None)
                self.forge.releases.clear()
                self.forge.add("web-v1.1.0", newest=newest)
                # A higher one that anybody could have made does not hide it.
                self.forge.add("web-v9.0.0", newest=b"x\ny")
                self.forget()
                self.run_it()
                self.assertEqual(self.said["newest_known"], known)

    def test_the_newest_statement_counts_wherever_it_is(self):
        self.updater.change(current={"version": "1.1.0", "image": OLD})
        self.forge.add("web-v1.1.0", newest=kit.statement(self.key, "1.1.0"))
        # Somebody has put the one of last month at a high version, also with a new name.
        self.forge.add("web-v9.0.0", newest=kit.statement(self.key, "1.0.0", -30))
        self.forge.add("web-v9.1.0", newest=kit.statement(self.key, "1.5.0", -30), named=kit.day(1))
        for number in range(1, 8):
            self.forge.add(f"web-v0.{number}.0", newest=kit.statement(self.key, f"0.{number}.0", -40 - number, 1))
        # Signed by a clock that was wrong, and with a name that hides it.
        self.forge.add("web-v9.2.0", newest=kit.statement(self.key, "1.1.0", 5, 95), named=kit.day())
        self.run_it()
        self.assertEqual((self.said["newest_known"], self.said["newest_until"]), ("ok", kit.day(90)))

    def test_slow_files_do_not_stop_the_others(self):
        self.updater.FILE_SECONDS, self.updater.LOOK_ALL_SECONDS = 0.5, 3
        self.forge.release(self.key, "1.1.0", critical=True)
        self.forge.release(self.key, "1.2.0")
        good = kit.manifest("9.0.0")
        for number in range(9):
            self.forge.add(f"web-v9.0.{number}", good, b"x")
        self.forge.slow = [f"/web-v9.0.{number}/release.json" for number in range(9)]
        began = time.monotonic()
        # The one that the maintainer has named is asked for first.
        self.assertEqual(self.run_it(), ["1.2.0"])
        self.assertLess(time.monotonic() - began, 30)
        self.assertEqual(set(self.said["left_out"].values()), {"no_answer"})
        # When the time is over, the rest is not even asked for.
        self.assertLess(len({path for path in self.forge.asked if "/web-v9" in path}), 9)

    def test_the_limit_of_a_download_ends_with_it(self):
        self.forge.release(self.key, "1.1.0")
        self.assertEqual(self.run_it(), ["1.1.0"])
        # Else it would end whatever comes later, such as the update.
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0.0, 0.0))

    def test_a_critical_one_that_is_known_is_asked_for_before_the_others(self):
        self.row = self.switches(**self.open(False))
        self.forge.release(self.key, "1.1.0", critical=True)
        for version in ("1.2.0", "1.3.0", "1.4.0"):
            self.forge.release(self.key, version)
        self.run_it()
        self.forge.asked.clear()
        self.forget()
        self.run_it()
        asked = [path.split("/")[1] for path in self.forge.asked if path.endswith("release.json")]
        self.assertEqual(asked, ["web-v1.4.0", "web-v1.1.0", "web-v1.3.0", "web-v1.2.0"])
        self.assertEqual(self.said["newest"], "1.4.0")
        # That is only the order of asking.
        self.updater.change(failed=["1.4.0"])
        self.row = self.switches()
        self.assertEqual(self.run_it(), ["1.3.0"])

    def test_only_links_to_the_forge_are_followed(self):
        other = kit.Forge()
        self.addCleanup(other.server_close)
        self.addCleanup(other.shutdown)
        other.release(self.key, "1.1.0")
        self.forge.releases = other.releases
        self.assertEqual(self.run_it(), [])
        self.assertEqual((other.asked, self.said["left_out"]), ([], {"1.1.0": "elsewhere"}))

    def test_a_statement_never_goes_backwards(self):
        self.updater.change(current={"version": "1.1.0", "image": OLD})
        self.forge.add("web-v1.1.0", newest=kit.statement(self.key, "1.1.0"))
        self.run_it()
        self.assertEqual(self.said["newest_known"], "ok")
        self.forge.releases.clear()
        self.forge.add("web-v1.1.0", newest=kit.statement(self.key, "1.1.0", -1))
        self.forget()
        self.run_it()
        self.assertEqual((self.said["newest_known"], self.said["newest_until"]), ("went_back", kit.day(90)))
        # Two of one day.
        self.forge.releases.clear()
        self.forge.add("web-v1.1.0", newest=kit.statement(self.key, "1.0.0"))
        self.forget()
        self.run_it()
        self.assertEqual(self.said["newest_known"], "went_back")

    def test_what_is_known_does_not_stop_an_update_and_the_first_one_asks(self):
        self.forge.release(self.key, "1.1.0")
        self.forge.releases[0]["assets"].pop()
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.said["newest_known"], "missing")
        self.image = "triple-c-web:local"
        self.assertEqual(self.run_it("first"), [])
        self.assertEqual(self.code, 1)
        self.assertIn("first --old", self.out)
        self.assertEqual(self.run_it("first", "--old"), ["1.1.0"])

    # A key that is gone

    def test_a_removed_key_counts_no_longer(self):
        self.row = self.switches(**self.open(False))
        self.forge.release(self.key, "1.1.0")
        self.run_it()
        self.assertEqual(self.said["newest"], "1.1.0")
        kit.config(self.directory, self.forge, kit.make_key(self.directory, "new"))
        self.row = self.switches()
        # Not after an hour, and also if nothing would be installed.
        self.row = self.switches(**self.open(False))
        self.forge.trouble = None
        self.run_it()
        self.assertIsNone(self.said["newest"])
        kit.config(self.directory, self.forge, self.key)
        self.run_it()
        self.assertEqual(self.said["newest"], "1.1.0")
        kit.config(self.directory, self.forge, kit.make_key(self.directory, "third"))
        self.row = self.switches()
        # Also if nobody answers now.
        for trouble in ("bad", None):
            self.forge.trouble = trouble
            self.assertEqual(self.run_it(), [])
            self.assertIsNone(self.said["newest"])

    def test_what_is_installed_was_looked_at_just_now(self):
        self.row = self.switches(**self.open(False))
        self.forge.release(self.key, "1.1.0")
        self.run_it()
        self.row = self.switches()
        # It was withdrawn, or nobody answers.
        self.forge.trouble = "bad"
        self.assertEqual(self.run_it(), [])
        self.forge.trouble = None
        self.forge.releases.clear()
        self.forge.add("v0.1.0")
        self.assertEqual(self.run_it(), [])
        self.assertIsNone(self.said["newest"])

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
            self.updater.get(f"file://{self.directory}/updater.conf", 1000, 5)

    # When

    def test_a_window_is_kept(self):
        self.forge.release(self.key, "1.1.0")
        for row in (self.switches(**self.open(False)), self.switches(enabled=False), "", (1, "", 'ERROR:  relation "service_update" does not exist')):
            self.row = row
            self.assertEqual(self.run_it(), [], row)
            self.assertEqual(self.code, 0)
        self.row = self.switches()
        self.assertEqual(self.run_it(), ["1.1.0"])

    def test_the_window_is_kept_when_the_service_stops(self):
        self.forge.release(self.key, "1.1.0")
        self.run_it()
        # The trial took until the window was over, or somebody has turned it off meanwhile.
        for row in (self.switches(**self.open(False)), self.switches(enabled=False)):
            self.row = self.switches()
            self.between = lambda row=row: setattr(self, "row", row)
            self.assertEqual(self.run_it(), [])
            self.assertEqual(self.said["result"], "waits")
        self.between = lambda: None
        # The window is open for 6 more hours, and the stop needs longer.
        self.row, self.needs = self.switches(), 7 * 3600
        self.assertEqual(self.run_it(), [])
        # If no window is long enough, then at its beginning.
        now = datetime.datetime.now(datetime.timezone.utc)
        self.row = self.switches(starts=(now - datetime.timedelta(minutes=5)).strftime("%H:%M:00"), minutes=60)
        self.assertEqual(self.run_it(), ["1.1.0"])
        # Who has asked for it now gets it now.
        self.row = self.switches(asked=int(time.time()), **self.open(False))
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
            found = [self.updater.turn(row, start + minutes * 60) for minutes in (-1, 0, 59, 60)]
            self.assertEqual(found, [None, (start, start + 3600), (start, start + 3600), None], (row, opens))
        self.assertIsNone(self.updater.turn({**berlin, "starts": "23:30:00", "days": 1}, at("2030-01-08T22:45:00+00:00")))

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
        # It tries again in any case.
        self.updater.change(tries={"1.1.0": 3}, stops={"1.1.0": 3}, failed=["1.1.0"], again=["1.1.0"])
        self.assertEqual(self.run_it(), ["1.1.0"])
        self.assertEqual(self.updater.load()["again"], [])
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


class FullDisk(unittest.TestCase):
    """The real steps, with commands that do nothing but write what they would write, on a disk
    that is counted here: `room` is what is left of it."""

    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.updater = updater = kit.load(self.directory)
        updater.RESERVE_BYTES, updater.SPARE, updater.ANSWER_SECONDS, updater.WELL_SECONDS = 4000, 0, 0, 0.1
        self.config = {"directory": str(self.directory), "compose_files": "compose.yml", "backups": str(self.directory / "backups"), "image": kit.NAME}
        (self.directory / "backups").mkdir()
        self.service = updater.Service(self.config)
        self.service.size = lambda: 1000
        self.service.room = lambda: 10**9
        # The new version has changed the database, but for the tests that say otherwise.
        self.changed = True
        self.service.rows = lambda database="": ("2" if self.is_new and self.changed and not database else "0") * 32
        self.is_new = False
        self.service.gets_well = lambda version, seconds=None: self.wells.pop(0) if self.wells else "well"
        self.wells, self.commands, self.fills_at, self.away = [], [], None, False
        self.states = []
        self.full = 10**6
        self.has_room, updater.has_room = updater.has_room, lambda *_: True
        updater.passes_trial = lambda *_: ("well", 1)
        save = updater.save

        def counted(path, text, mode=0o600):
            if not os.path.exists(path) or Path(path).read_text() != text:
                self.needs(len(text) + 100)
            save(path, text, mode)

        updater.save, updater.tell = counted, self.tell
        self.old = {"version": "1.0.0", "image": OLD}
        updater.save(updater.FILE, json.dumps({"current": self.old}))
        updater.write_go("1.0.0")
        updater.Service.runs_with(self.service, "1.0.0", OLD)
        self.commands.clear()

    def room(self):
        return self.full - sum(path.stat().st_size for path in self.directory.rglob("*") if path.is_file())

    def needs(self, size):
        if size > self.room():
            raise OSError(28, "No space left on device")

    def tell(self, command, seconds=60, source=None, target=None):
        text = " ".join(command)
        for word in ("pg_dump", " stop ", " up ", "ALTER"):
            if word in text:
                self.commands.append(word.strip())
        if " stop " in text and self.fills_at == "stop":
            self.full -= self.room() - 100
        if "inspect" in text or " ps " in text:
            found = "0123456789ab\n" if " ps " in text else f"{self.states.pop(0) if self.states else 'running'} 0 x False\n"
            return 0, found, ""
        if " up " in text and self.updater.load().get("step") == "starting":
            self.is_new = True
        if " up " in text and self.fills_at == "up":
            self.full -= self.room()
            self.fills_at = None
        if "pg_dump" in text:
            size = min(3000, max(self.room(), 0))
            target.write(b"x" * size)
            target.flush()
            return (0 if size == 3000 else 1), "", "No space left on device"
        if source is not None:
            said = source.read().decode(errors="replace")
            source.seek(0)
            if said == self.updater.IS_AWAY:
                return 0, "1\n" if self.away else "0\n", ""
            if said == self.updater.SWAP:
                self.commands.append("swap")
                self.away, self.is_new = True, False
        return 0, "", ""

    def run_it(self):
        release = {"version": "1.1.0", "image": kit.NAME + kit.DIGEST}
        with contextlib.redirect_stdout(io.StringIO()) as out:
            try:
                self.updater.update(self.service, self.config, release, lambda needs: True)
            except (self.updater.NoAnswer, OSError):
                try:
                    self.updater.go_on(self.service, self.config)
                except (self.updater.NoAnswer, OSError) as error:
                    self.out = f"{out.getvalue()} {error}"
        return self.updater.load()

    def runs(self, version):
        return kit.NAME in (self.directory / "compose.release.yml").read_text() and (self.directory / "state/go/go").read_text() == version

    def test_the_old_version_comes_up_if_the_backup_has_filled_the_disk(self):
        self.fills_at = "stop"
        state = self.run_it()
        self.assertEqual((state["step"], state["result"], state["current"]), (None, "cut_off", self.old))
        self.assertEqual(self.commands[-1], "up")
        self.assertTrue(self.runs("1.0.0"))
        self.assertEqual(os.listdir(self.directory / "backups"), [])

    def test_it_comes_up_with_the_next_run_if_the_updater_was_killed(self):
        self.updater.change(step="stopping", new={"version": "1.1.0", "image": kit.NAME + kit.DIGEST})
        Path(self.updater.RESERVE).write_bytes(b"x" * 1000)
        (self.directory / "backups/20300101T000000Z-1.0.0.dump.part").write_bytes(b"x" * 5000)
        self.full -= self.room()
        with contextlib.redirect_stdout(io.StringIO()):
            self.updater.go_on(self.service, self.config)
        self.assertEqual((self.updater.load()["step"], self.commands), (None, ["up"]))

    def test_what_compose_only_made_is_started(self):
        """If Compose was killed while it exchanged the container, the next `up` says that all is
        well, and has not started it."""
        self.states = ["created"]
        self.updater.ANSWER_SECONDS = 60
        self.updater.PAUSE = 0
        with contextlib.redirect_stdout(io.StringIO()):
            self.service.runs_with("1.0.0", OLD)
        self.assertEqual(self.commands, ["up", "up"])

    def test_one_that_docker_starts_again_and_again_is_not_only_slow(self):
        gets_well = self.updater.Service.gets_well
        self.updater.PAUSE = 0.02
        self.service.is_well = lambda version: False
        for state, times, verdict in (("running", 0, "slow"), ("restarting", 5, "bad"), ("exited", 0, "bad")):
            self.service.container = lambda state=state, times=times: ("0123456789ab", state, times, "x")
            self.assertEqual(gets_well(self.service, "1.1.0", 0.3), verdict)

    def test_the_old_one_starts_on_a_disk_without_any_room(self):
        """Something else takes at once what is given up."""
        self.updater.change(step="back", new={"version": "1.1.0", "image": kit.NAME + kit.DIGEST})
        self.full -= self.room()
        # The state itself can wait for the next run. The service cannot.
        with contextlib.redirect_stdout(io.StringIO()), contextlib.suppress(OSError):
            self.updater.go_on(self.service, self.config)
        self.assertEqual(self.commands, ["up"])

    def test_what_is_right_already_is_not_written_again(self):
        path = self.directory / "state/go/go"
        before = path.stat()
        self.updater.write_go("1.0.0")
        self.assertEqual((path.stat().st_ino, path.stat().st_mtime_ns), (before.st_ino, before.st_mtime_ns))
        self.updater.write_go("1.1.0")
        self.assertEqual(path.read_text(), "1.1.0")

    def test_there_is_room_right_before_the_stop_too(self):
        rooms = [True, False]
        self.updater.has_room = lambda *_: rooms.pop(0)
        state = self.run_it()
        self.assertEqual((state["result"], state["step"], self.commands), ("no_room", None, []))

    def test_the_last_backup_says_how_large_the_next_one_is(self):
        path = self.directory / "backups/20300101T000000Z-1.dump"
        Path(f"{path}.check").touch()
        self.service.room = lambda: 9999
        for size, is_enough in ((3999, True), (4001, False)):
            path.write_bytes(b"x" * size)
            self.assertEqual(self.has_room(self.service, self.config), is_enough)

    def test_the_way_back_has_room_on_a_full_disk(self):
        self.fills_at, self.wells = "up", ["bad", "well"]
        state = self.run_it()
        self.assertEqual((state["step"], state["result"], state["failed"]), (None, "went_back", ["1.1.0"]))
        self.assertEqual(self.commands, ["stop", "pg_dump", "up", "stop", "swap", "up"])
        self.assertTrue(self.runs("1.0.0"))

    def test_a_good_one_is_opened_on_a_full_disk(self):
        self.fills_at = "up"
        state = self.run_it()
        self.assertEqual((state["step"], state["result"], state["current"]["version"]), (None, "updated", "1.1.0"))
        self.assertTrue(self.runs("1.1.0"))

    def test_a_damaged_backup_is_not_put_back(self):
        """The database of the new version stays: it is all that there is."""
        for change in (lambda data: data[:-1], lambda data: b"y" + data[1:]):
            with self.subTest():
                self.updater.change(step=None, off=None, failed=[], stops={}, tries={}, again=[])
                self.is_new = False
                self.commands.clear()
                self.wells = ["bad"]

                def stop(change=change):
                    if self.updater.load()["step"] == "going_back":
                        [path] = [path for path in (self.directory / "backups").glob("*.dump")][-1:]
                        path.write_bytes(change(path.read_bytes()))

                self.service.stop = stop
                with self.assertRaises(self.updater.Stopped):
                    self.run_it()
                self.assertNotIn("swap", self.commands)
                self.assertEqual(self.updater.load()["step"], "going_back")

    def test_a_database_that_was_not_changed_is_not_replaced(self):
        """Then nothing depends on the backup, and it may be damaged."""
        self.changed, self.wells = False, ["bad", "well"]
        self.service.stop = lambda: [path.write_bytes(b"") for path in (self.directory / "backups").glob("*.dump")]
        state = self.run_it()
        self.assertEqual((state["step"], state["result"], state["current"]), (None, "went_back", self.old))
        self.assertEqual(self.commands, ["pg_dump", "up", "up"])
        self.assertTrue(self.runs("1.0.0"))

    def stuck(self):
        """An update whose way back has ended at a damaged backup."""
        backups = self.directory / "backups"
        self.older = backups / "20200101T000000Z-0.9.0.dump"
        self.older.write_bytes(b"older")
        said = {**self.updater.fingerprint(self.older), "rows": "0" * 32}
        Path(f"{self.older}.check").write_text(json.dumps(said))
        self.wells = ["bad"]
        self.service.stop = lambda: self.updater.load()["step"] == "going_back" and max(backups.glob("*.dump")).write_bytes(b"x")
        with self.assertRaises(self.updater.Stopped) as found:
            self.run_it()
        self.commands.clear()
        return str(found.exception)

    def decide(self, *given):
        with contextlib.redirect_stdout(io.StringIO()):
            self.updater.decide(self.service, self.config, *given)
        return self.updater.load()

    def test_who_has_to_help_is_told_what_is_wrong_and_what_to_type(self):
        text = self.stuck()
        for words in (
            "THE SERVICE IS OFF", "is damaged", "The timer does not change that", "triple-c-web-updater go-on",
            "triple-c-web-updater restore 20200101T000000Z-0.9.0.dump", "is lost", "web/README.md",
        ):  # fmt: skip
            self.assertIn(words, text)
        # What is damaged is not offered.
        self.assertEqual(text.count(".dump\n"), 1)
        state = self.updater.load()
        self.assertEqual((state["step"], state["result"], state["off"]), ("going_back", "off", "backup_damaged"))
        # The timer says it again, and does nothing.
        self.service.stop = self.service.rows = lambda *_: self.fail("it has done something")
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaises(self.updater.Stopped) as found:
            self.updater.go_on(self.service, self.config)
        self.assertEqual((str(found.exception), self.commands), (text, []))

    def test_a_person_lets_the_new_version_go_on(self):
        self.stuck()
        # It is still not well, so nobody gets in, and the other ways are still there.
        self.wells = ["slow"]
        with self.assertRaises(self.updater.Stopped):
            self.decide("go-on")
        self.assertEqual(self.updater.load()["off"], "new_not_well")
        self.assertFalse(self.runs("1.1.0"))
        state = self.decide("go-on")
        self.assertEqual((state["step"], state["result"], state["off"], state["current"]["version"]), (None, "updated", None, "1.1.0"))
        self.assertTrue(self.runs("1.1.0"))

    def test_what_a_person_chose_has_room_on_a_full_disk(self):
        for given in (("go-on",), ("restore", None)):
            with self.subTest(given[0]):
                self.setUp()
                self.stuck()
                Path(self.updater.RESERVE).write_bytes(b"x" * 4000)
                self.full -= self.room()
                state = self.decide(given[0], *([self.older.name] if given[0] == "restore" else []))
                self.assertEqual((state["step"], state["off"]), (None, None))

    def test_a_person_takes_an_older_backup(self):
        self.stuck()
        before = self.updater.load()
        # A good one that is not ours, one that is not there, the damaged one, and none.
        for suffix in ("", ".check"):
            (self.directory / f"20200101T000000Z-1.dump{suffix}").write_bytes(Path(f"{self.older}{suffix}").read_bytes())
        for name in ("../20200101T000000Z-1.dump", "20200101T000000Z-0.8.0.dump", os.path.basename(before["backup"]), ""):
            with self.assertRaisesRegex(self.updater.Stopped, "Nothing was done"):
                self.decide("restore", name)
        self.assertEqual((self.commands, self.updater.load()), ([], before))
        # As many rows as in the older one do not mean that they are the same.
        self.changed = False
        state = self.decide("restore", self.older.name)
        self.assertEqual((state["step"], state["result"], state["off"], state["current"]), (None, "went_back", None, self.old))
        self.assertEqual(self.commands, ["swap", "up"])
        # And without need nothing is replaced.
        for given in (("go-on",), ("restore", self.older.name)):
            with self.assertRaises(self.updater.Stopped):
                self.decide(*given)
        self.assertEqual(self.commands, ["swap", "up"])

    def test_the_other_database_is_kept_until_the_old_version_is_well(self):
        dropped = []
        self.service.drop = lambda name: dropped.append((name, self.updater.load().get("step"), len(self.commands)))
        self.wells = ["bad", "slow"]
        self.assertEqual(self.run_it()["result"], "went_back_not_well")
        away = [one for one in dropped if one[0] == self.updater.AWAY]
        # Only the one that could be there from another time, before anything else.
        self.assertEqual(away, [(self.updater.AWAY, "trying", 0)])
        self.assertEqual(dropped[0], away[0])

    def test_all_disks_that_are_written_to_are_asked(self):
        asked = []
        statvfs = os.statvfs
        self.enterContext(unittest.mock.patch.object(self.updater.os, "statvfs", lambda path: (asked.append(str(path)), statvfs(path))[1]))
        self.has_room(self.service, self.config)
        for path in (self.directory / "backups", self.directory, self.updater.STATE):
            self.assertIn(str(path), asked)

    def test_what_was_put_back_has_all_rows(self):
        self.wells = ["bad"]
        self.service.rows = lambda database="": ("1" if database else "2" if self.is_new else "0") * 32
        with self.assertRaises(self.updater.Stopped):
            self.run_it()
        self.assertNotIn("swap", self.commands)

    def test_what_changes_while_it_is_backed_up_is_backed_up_again(self):
        """Somebody writes with psql. Otherwise a good backup would not be put back."""
        rows = iter("1222")
        self.service.rows = lambda database="": next(rows, "3") * 32
        self.updater.ANSWER_SECONDS = 60
        self.updater.PAUSE = 0
        with contextlib.redirect_stdout(io.StringIO()):
            self.service.back_up(str(self.directory / "backups/20300101T000000Z-1.dump"))
        said = json.loads((self.directory / "backups/20300101T000000Z-1.dump.check").read_text())
        self.assertEqual((said["rows"], self.commands), ("2" * 32, ["pg_dump"] * 2))

    def test_half_a_backup_is_removed(self):
        backups = self.directory / "backups"
        whole = ["20300101T000000Z-1.dump", "20300101T000000Z-1.dump.check"]
        for name in (*whole, "20300102T000000Z-1.dump.check", "20300102T000000Z-1.dump.new", "trial.dump.part"):
            (backups / name).touch()
        self.updater.tidy(self.service, self.config)
        self.assertEqual(sorted(os.listdir(backups)), whole)

    def test_failed_updates_do_not_fill_the_disk_with_backups(self):
        backups = self.directory / "backups"
        for day in range(1, 9):
            for name in (f"2030010{day}T000000Z-1.dump", f"2030010{day}T000000Z-1.dump.check"):
                (backups / name).touch()
        # Not whole, so it does not count, and this one is not ours.
        (backups / "20300109T000000Z-1.dump").touch()
        (backups / "mine.txt").touch()
        self.updater.change(kept=str(backups / "20300102T000000Z-1.dump"))
        self.updater.tidy(self.service, self.config)
        kept = [name[7] for name in sorted(os.listdir(backups)) if name.endswith(".check")]
        self.assertEqual(kept, ["2", "6", "7", "8"])
        self.assertTrue((backups / "mine.txt").exists())
        # After an update it is the one from before it.
        self.run_it()
        self.assertTrue(self.updater.load()["kept"].endswith("-1.0.0.dump"))

    def test_a_version_that_was_slow_gets_one_more_try_with_more_time(self):
        seconds = []
        self.updater.passes_trial = lambda *given: (seconds.append(given[-1]), ("slow", 1))[1]
        for expected in (([], ["1.1.0"]), (["1.1.0"], ["1.1.0"])):
            state = self.run_it()
            self.assertEqual((state["result"], state.get("failed", []), state["again"]), ("trial_slow", *expected))
        self.assertEqual(seconds, [self.updater.TRIAL_SECONDS, 4 * self.updater.TRIAL_SECONDS])

    def test_a_start_gets_the_time_that_the_trial_has_needed(self):
        seconds = []
        self.updater.passes_trial = lambda *_: ("well", 1000)
        self.service.gets_well = lambda version, given=None: (seconds.append(given), "slow" if version == "1.1.0" else "well")[1]
        for expected in ([], ["1.1.0"]):
            self.away = False
            state = self.run_it()
            self.assertEqual((state["result"], state["failed"]), ("went_back", expected))
        self.assertEqual([one for one in seconds if one], [3000, 12000])

    def test_a_good_trial_is_kept_until_a_window_is_long_enough(self):
        tried = []
        self.updater.passes_trial = lambda *_: (tried.append(1), ("well", 1))[1]
        release = {"version": "1.1.0", "image": kit.NAME + kit.DIGEST}
        with contextlib.redirect_stdout(io.StringIO()):
            for _ in range(3):
                self.updater.update(self.service, self.config, release, lambda needs: False)
                state = self.updater.load()
                self.assertEqual((state["result"], state["step"], state.get("stops", {})), ("waits", None, {}))
            self.assertEqual((len(tried), self.commands), (1, []))
            self.updater.change(tried={**state["tried"], "at": 0})
            self.updater.update(self.service, self.config, release, lambda needs: True)
        self.assertEqual((len(tried), self.updater.load()["result"]), (2, "updated"))


if __name__ == "__main__":
    unittest.main()
