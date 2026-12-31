"""The updater with real Compose and a real database, and with images that stand in for the
service. Needs Docker. UPDATER_TEST_NAME is the beginning of all names there."""

import contextlib
import faulthandler
import json
import os
import random
import re
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import kit

PREFIX = os.environ["UPDATER_TEST_NAME"]
PART, PARTS = 0, 1
LIMIT = 25 * 60
kit.NAME = f"{PREFIX}-web"
# Which version goes wrong, and how.
KINDS = {"1.0.0": "good", "1.1.0": "good", "1.1.1": "bad-migration", "1.1.2": "sick", "1.1.3": "late", "1.1.4": "slow", "1.1.5": "other"}

COMPOSE = """name: {name}
services:
  db:
    image: postgres:18-alpine
    environment: {{POSTGRES_USER: tcw, POSTGRES_DB: tcw, POSTGRES_PASSWORD: tcw-test}}
    command: ["-c", "fsync=off", "-c", "max_wal_size=64MB", "-c", "min_wal_size=32MB"]
    tmpfs: ["/var/lib/postgresql:size={size}m"]
    volumes: ["go:/go"]
    mem_limit: 768m
    healthcheck: {{test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "tcw", "-d", "tcw"], interval: 1s, retries: 60}}
  web:
    image: {image}
    restart: unless-stopped
    depends_on: {{db: {{condition: service_healthy}}}}
    mem_limit: 128m
    stop_grace_period: 15s
volumes:
  go:
networks:
  default:
    ipam: {{config: [{{subnet: "{subnet}"}}]}}
"""
TABLES = """
CREATE TABLE _sqlx_migrations (version text);
CREATE TABLE notes (id int, text text);
INSERT INTO notes VALUES (1, 'one'), (2, 'two');
CREATE TABLE work (version text, what text);
CREATE TABLE jobs (kind text, state text, step text);
INSERT INTO jobs VALUES ('start', 'waiting', 'x');
CREATE TABLE service_update (id int PRIMARY KEY, enabled bool, critical_at_once bool, restart_host bool,
    days int, starts time, minutes int, zone text, asked_at timestamptz, status jsonb);
INSERT INTO service_update VALUES (1, false, false, false, 127, '02:00', 60, 'Europe/Berlin', now(), NULL);
INSERT INTO _sqlx_migrations VALUES ('1.0.0');
"""
SHIM = """#!/bin/bash
# There is no registry. And in {directory} it says how Docker's answers go wrong.
if [ "$1" = pull ]; then exec {docker} image inspect -f . "${{@: -1}}"; fi
MODE=$(cat {directory}/trouble 2>/dev/null)
case "$MODE" in
  no-new) if [[ " $* " == *" up "* ]] && grep -q "$(cat {directory}/new)" {directory}/compose.release.yml; then exit 1; fi ;;
  before | lost | garbage)
    SEEN={directory}/seen-$(printf %s "$*" | tr -d 0-9 | sha256sum | cut -c1-20)
    if [ ! -e "$SEEN" ]; then
      touch "$SEEN"
      case "$MODE" in
        before) exit 1 ;;
        lost) {docker} "$@" >/dev/null 2>&1; exit 1 ;;
        garbage) if [[ "$*" =~ " ps "|inspect|psql|df ]]; then echo garbage; exit 0; fi ;;
      esac
    fi ;;
esac
exec {docker} "$@"
"""


def subnet():
    """Docker has about 30 to give by itself, and other jobs on the same computer may hold most
    of them. These are for tests alone (RFC 2544), and there are 8192 of this size."""
    at = random.randrange(8192) * 16
    return f"198.{18 + (at >> 16)}.{at >> 8 & 255}.{at & 255}/28"


def docker(*command, **more):
    try:
        return subprocess.run(["docker", *command], check=True, capture_output=True, text=True, **more).stdout
    except subprocess.CalledProcessError as error:
        # The error itself does not say why.
        print(error.stderr, file=sys.stderr)
        raise


class Test(kit.Case):
    maxDiff = 2000

    @classmethod
    def setUpClass(cls):
        cls.forge = kit.Forge()
        cls.keys = cls.enterClassContext(tempfile.TemporaryDirectory())
        cls.key = kit.make_key(Path(cls.keys))

    def setUp(self):
        self.start()

    def start(self, version="1.0.0", size=600, **more):
        """A server on which the old version runs, with some data."""
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.name = f"{PREFIX}-{PART}-{random.randrange(10**9)}"
        self.db = f"{self.name}-db-1"
        (self.directory / "bin").mkdir()
        shim = self.directory / "bin/docker"
        real = subprocess.run(["sh", "-c", "command -v docker"], capture_output=True, text=True, check=True).stdout.strip()
        shim.write_text(SHIM.format(directory=self.directory, docker=real))
        shim.chmod(0o755)
        self.old = f"{kit.NAME}:{version}"
        self.addCleanup(self.stop)
        self.first_up(size)
        self.sql(TABLES)
        self.compose("up", "-d", "web")
        kit.config(self.directory, self.forge, self.key)
        self.updater = kit.load(self.directory)
        (self.directory / "state/state.json").write_text(json.dumps({"current": {"version": version, "image": self.old}}))
        self.settings = {"TRIAL_NAME": f"{self.name}-trial", "SPARE": 0, **more}
        self.forge.releases.clear()
        self.fill = self.short = self.damage = False
        self.wait_for_work("1.0.0")

    def first_up(self, size):
        """Another test may have the same addresses, on this computer, by chance: then others."""
        for tries_left in reversed(range(5)):
            words = COMPOSE.format(name=self.name, image=self.old, size=size, subnet=subnet())
            (self.directory / "compose.yml").write_text(words)
            try:
                return self.compose("up", "-d", "--wait", "db")
            except subprocess.CalledProcessError as error:
                if not tries_left or "Pool overlaps with other one" not in error.stderr:
                    raise

    def stop(self):
        with contextlib.suppress(subprocess.CalledProcessError):
            docker("rm", "-f", f"{self.name}-trial")
        subprocess.run(["docker", "compose", "-f", self.directory / "compose.yml", "down", "-v", "-t", "1"], capture_output=True)

    def compose(self, *command, **more):
        files = [self.directory / "compose.yml", self.directory / "compose.release.yml"]
        return docker("compose", *(part for path in files if path.exists() for part in ("-f", path)), *command, **more)

    def sql(self, text, database="tcw"):
        return docker("exec", "-i", self.db, "psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-U", "tcw", "-d", database, input=text).strip()

    def offer(self, version, **changes):
        self.new = f"{kit.NAME}:{version}"
        self.forge.release(self.key, version, image=self.new, **changes)
        (self.directory / "new").write_text(self.new)

    def command(self, *arguments, cut=None):
        said = {"set": self.settings, "cut": cut, "db": self.db, "fill": self.fill, "short": self.short, "damage": self.damage}
        (self.directory / "run.json").write_text(json.dumps(said))
        return [sys.executable, "-I", "-B", HERE / "one_run.py", self.directory, *arguments]

    def run_it(self, *arguments, cut=None, code=0):
        done = subprocess.run(self.command(*arguments, cut=cut), capture_output=True, text=True, timeout=600)
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        self.out = done.stdout + done.stderr
        return self.state()

    def state(self):
        return json.loads((self.directory / "state/state.json").read_text())

    def events(self):
        return (self.directory / "events").read_text().split("\n")

    def container(self):
        # Not by its name: if Compose was killed, it keeps the one that it had meanwhile.
        [name] = docker(
            "ps", "-q", "--all", "--filter", f"label=com.docker.compose.project={self.name}",
            "--filter", "label=com.docker.compose.service=web", "--filter", "label=com.docker.compose.oneoff=False",
        ).split()  # fmt: skip
        return docker("inspect", "-f", "{{.Config.Image}} {{.State.Status}} {{.State.StartedAt}} {{.RestartCount}}", name).split()

    def count(self, version):
        return int(self.sql(f"SELECT count(*) FROM work WHERE version = '{version}' AND what LIKE 'job%'"))

    def wait_for_work(self, version):
        """The version is open: it does something for people."""
        end, before = time.monotonic() + 60, self.count(version)
        while self.count(version) <= before:
            self.assertLess(time.monotonic(), end, f"{version} is not open")
            time.sleep(0.1)

    def is_open(self):
        """Whether any version does something for people."""
        found = self.sql("SELECT count(*) FROM work WHERE what LIKE 'job%'")
        time.sleep(2)
        return found != self.sql("SELECT count(*) FROM work WHERE what LIKE 'job%'")

    def is_whole(self, version):
        """This version runs, open, with everything, and nothing is left of the update."""
        self.assertEqual(self.container()[:2], [f"{kit.NAME}:{version}", "running"])
        self.wait_for_work(version)
        self.assertEqual(self.sql("SELECT text FROM notes WHERE id = 1"), "one")
        self.assertEqual(self.sql("SELECT count(*) FROM notes WHERE id = 2"), "0" if version != "1.0.0" else "1")
        self.assertEqual(self.sql("SELECT string_agg(version, ' ' ORDER BY version) FROM _sqlx_migrations"), "1.0.0" if version == "1.0.0" else f"1.0.0 {version}")
        self.nothing_is_left()

    def nothing_is_left(self):
        self.assertEqual(self.sql("SELECT string_agg(datname, ' ' ORDER BY datname) FROM pg_database"), "postgres tcw template0 template1")
        self.assertEqual(docker("exec", self.db, "sh", "-c", 'find "$PGDATA" -name "triple-c*"'), "")
        self.assertFalse((self.directory / "state/reserve").exists())
        self.assertEqual(docker("ps", "-q", "--all", "--filter", f"name={self.name}-trial"), "")
        backups = self.directory / "backups"
        there = sorted(os.listdir(backups)) if backups.exists() else []
        self.assertEqual([one for one in there if not re.fullmatch(r"\d{8}T\d{6}Z-[a-z0-9.]+\.dump(\.check)?", one)], [])
        self.assertEqual(len([one for one in there if one.endswith(".check")]) * 2, len(there))
        self.assertIsNone(self.state().get("step"))

    def text_of(self, path):
        with open(path, "rb") as file:
            return subprocess.run(["docker", "exec", "-i", self.db, "pg_restore", "-f", "-", "--restrict-key=x"], stdin=file, check=True, capture_output=True, text=True).stdout

    def backup(self):
        [path] = (self.directory / "backups").glob("*.dump")
        return path

    # What comes of it

    def test_a_good_one_is_installed(self):
        self.offer("1.1.0")
        backups = self.directory / "backups"
        backups.mkdir()
        for day in range(1, 8):
            (backups / f"2020010{day}T020000Z-0.9.0.dump").touch()
            (backups / f"2020010{day}T020000Z-0.9.0.dump.check").touch()
        (backups / "20200109T020000Z-0.9.0.dump.part").touch()
        (backups / "mine.txt").touch()
        state = self.run_it()
        (backups / "mine.txt").unlink()
        self.assertEqual((state["result"], state["current"]), ("updated", {"version": "1.1.0", "image": self.new}))
        self.is_whole("1.1.0")
        # It is on the disk that there is no way back, before anybody can get in.
        self.assertEqual([what for what in self.events() if what.startswith("open")], ["open '1.0.0' at starting", "open '1.1.0' at opened"])
        # Until it was opened it did nothing, and the last thing that the old one wrote is there.
        self.assertEqual(self.sql("SELECT count(*) FROM work WHERE what = 'the last words' AND version = '1.0.0'"), "1")
        # The old ones go with the next run.
        kept = sorted(path.name for path in backups.glob("*.dump"))
        self.assertEqual(state["kept"], str(backups / kept[-1]))
        self.assertIn("the last words", self.text_of(backups / kept[-1]))
        self.assertEqual({path.stat().st_mode & 0o777 for path in backups.glob("2*-1*")}, {0o600})
        self.assertEqual(backups.stat().st_mode & 0o777, 0o700)
        said = json.loads(self.sql("SELECT status FROM service_update"))
        self.assertEqual((said["current"], said["newest"], said["result"]), ("1.1.0", None, "updated"))
        # A second run finds nothing to do.
        before = self.container()
        self.run_it()
        self.assertEqual(self.container(), before)
        self.assertEqual(self.sql("SELECT count(*) FROM work WHERE what = 'the last words'"), "1")
        self.assertEqual(sorted(path.name for path in backups.glob("*.dump")), kept[-3:])

    def test_nothing_happens_before_go(self):
        # `go` was left with this version, as after a restore by hand.
        self.offer("1.1.0")
        docker("exec", self.db, "sh", "-c", "printf 1.1.0 > /go/go")
        self.run_it()
        cut = next(number for number, what in enumerate(self.events()) if what.startswith("save state.json opened"))
        self.stop()
        self.start()
        self.offer("1.1.0")
        docker("exec", self.db, "sh", "-c", "printf 1.1.0 > /go/go")
        self.run_it(cut=cut, code=9)
        self.assertEqual(self.container()[:2], [self.new, "running"])
        docker("exec", f"{self.name}-web-1", "triple-c-web", "--health")
        time.sleep(2)
        self.assertEqual(self.count("1.1.0"), 0)
        # Also after the server was restarted.
        docker("restart", "-t", "5", f"{self.name}-web-1")
        time.sleep(2)
        self.assertEqual(self.count("1.1.0"), 0)
        self.run_it()
        self.is_whole("1.1.0")

    def test_a_trial_that_fails_touches_nothing(self):
        self.offer("1.1.1")
        before = self.container()
        state = self.run_it()
        self.assertEqual((state["result"], state["failed"], state["again"]), ("trial_failed", [], ["1.1.1"]))
        self.assertEqual(self.container(), before)
        self.is_whole("1.0.0")
        self.assertEqual(os.listdir(self.directory / "backups"), [])
        # One more try, in a window, and then no more.
        self.sql("UPDATE service_update SET enabled = true, starts = date_trunc('minute', now() AT TIME ZONE 'Europe/Berlin')::time")
        self.assertEqual(self.run_it()["failed"], ["1.1.1"])
        self.assertEqual(self.container(), before)
        self.assertEqual(json.loads(self.sql("SELECT status FROM service_update"))["why_not"], "failed")

    def test_the_trial_does_not_fill_the_disk(self):
        self.stop()
        self.start(size=500)
        self.sql("CREATE TABLE much (text text); ALTER TABLE much ALTER text SET STORAGE EXTERNAL")
        while True:
            size = int(self.sql("SELECT pg_database_size('tcw')"))
            room = 1024 * int(docker("exec", self.db, "df", "-Pk", "/var/lib/postgresql").split("\n")[1].split()[3])
            if room < 4 * size:
                break
            self.sql("INSERT INTO much SELECT repeat(md5(n::text), 32768) FROM generate_series(1, 10) AS n; CHECKPOINT")
        self.assertGreater(room, 2 * size)
        self.offer("1.1.0")
        state = self.run_it()
        self.assertEqual((state["result"], state.get("failed", []), state.get("tries", {})), ("no_room", [], {}))
        self.assertNotIn("createdb", "".join(self.events()))
        self.is_whole("1.0.0")

    def test_what_a_trial_has_left_is_removed(self):
        """Docker may finish it after the updater was killed, so no step tells of it."""
        self.sql("CREATE DATABASE tcw_trial")
        backups = self.directory / "backups"
        backups.mkdir()
        (backups / "trial.dump").touch()
        self.compose("run", "-d", "--no-deps", "--name", f"{self.name}-trial", "--entrypoint", "sleep", "web", "600")
        # Before it looks how much room there is, and also if there is nothing to do.
        self.run_it()
        self.nothing_is_left()
        # One that the operator has started is not the service, and is left alone.
        self.compose("run", "-d", "--no-deps", "--name", f"{self.name}-mine", "--entrypoint", "sleep", "web", "600")
        self.addCleanup(docker, "rm", "-f", f"{self.name}-mine")
        self.sql("UPDATE service_update SET asked_at = now() + interval '1 second'")
        self.offer("1.1.0")
        self.assertEqual(self.run_it()["result"], "updated")
        self.assertIn("running", docker("inspect", "-f", "{{.State.Status}}", f"{self.name}-mine"))
        self.is_whole("1.1.0")

    def test_one_that_is_not_well_goes_back(self):
        self.settings["WELL_SECONDS"] = 20
        self.offer("1.1.2")
        # Somebody looks into the database all the time.
        docker("exec", "-d", self.db, "psql", "-U", "tcw", "-c", "SELECT pg_sleep(3600)")
        state = self.run_it()
        self.assertEqual((state["result"], state["failed"], state["again"]), ("went_back", [], ["1.1.2"]))
        self.assertEqual(state["current"], {"version": "1.0.0", "image": self.old})
        self.is_whole("1.0.0")
        self.assertEqual([what for what in self.events() if what.startswith("open")], ["open '1.0.0' at starting", "open '1.0.0' at back"])
        # The database is the one of before, but for what the old version has done since.
        self.compose("stop", "web")
        path = self.directory / "after.dump"
        with open(path, "wb") as file:
            subprocess.run(["docker", "exec", self.db, "pg_dump", "-Fc", "-U", "tcw", "tcw"], stdout=file, check=True)

        def parts(text):
            head, work, rest = re.fullmatch(r"(.*COPY public\.work [^\n]*\n)(.*?)(\\\.\n.*)", text, re.S).groups()
            status = re.compile(r"(COPY public\.service_update [^\n]*\n)[^\n]*")
            return re.sub(r"-- Started on.*|-- Completed on.*", "", status.sub(r"\1", head + rest)), work

        (was, work), (now, more) = parts(self.text_of(self.backup())), parts(self.text_of(path))
        self.assertEqual(now, was)
        self.assertTrue(more.startswith(work))
        self.assertIn("the last words", work)
        self.compose("start", "web")

    def test_one_that_says_another_version_goes_back(self):
        self.settings["WELL_SECONDS"] = 15
        self.offer("1.1.5")
        self.assertEqual(self.run_it()["result"], "went_back")
        self.is_whole("1.0.0")

    def test_the_rows_tell_which_migrations_were_done(self):
        self.compose("stop", "web")
        rows = self.updater.ROWS
        before = self.sql(rows)
        self.assertEqual(self.sql(rows), before)
        self.sql("UPDATE _sqlx_migrations SET version = '1.0.1'")
        self.assertNotEqual(self.sql(rows), before)
        self.sql("UPDATE _sqlx_migrations SET version = '1.0.0'")
        self.assertEqual(self.sql(rows), before)
        self.sql("DELETE FROM notes WHERE id = 2")
        self.assertNotEqual(self.sql(rows), before)

    def test_with_a_damaged_backup_a_person_decides(self):
        self.settings["WELL_SECONDS"] = 10
        self.offer("1.1.2")
        self.damage = True
        for _ in range(2):
            self.run_it(code=1)
            self.damage = False
            self.assertIn("THE SERVICE IS OFF", self.out)
            self.assertEqual(self.container()[1], "exited")
        self.assertEqual(json.loads(self.sql("SELECT status FROM service_update"))["result"], "off")
        # What it says can be typed.
        [name] = re.findall(r"^ +triple-c-web-updater restore (\S+)$", self.out, re.M)
        state = self.run_it("restore", name)
        self.assertEqual((state["result"], state["step"], state["off"]), ("went_back", None, None))
        self.run_it()
        self.is_whole("1.0.0")

    def test_a_slow_migration_is_waited_for(self):
        """The trial has shown how long it takes, which is longer than a start usually may."""
        self.settings["WELL_SECONDS"] = 5
        self.offer("1.1.4")
        state = self.run_it()
        self.assertEqual(state["result"], "updated", self.out)
        self.is_whole("1.1.4")

    def test_a_backup_that_ends_too_early_does_not_count(self):
        self.settings["ANSWER_SECONDS"] = 3
        self.offer("1.1.0")
        self.short = True
        state = self.run_it()
        self.assertEqual((state["result"], state["current"]["version"]), ("cut_off", "1.0.0"), self.out)
        self.assertEqual(os.listdir(self.directory / "backups"), [])
        self.is_whole("1.0.0")

    def test_it_goes_back_on_a_full_disk(self):
        """In the middle of the start something else fills the database's disk."""
        self.stop()
        self.start(size=400, WELL_SECONDS=20)
        self.offer("1.1.2")
        self.fill = True
        state = self.run_it()
        self.assertRegex(self.out, r" 0 +100% ")
        self.assertEqual((state["result"], state["step"]), ("went_back", None), self.out)
        self.is_whole("1.0.0")

    def test_once_open_it_never_goes_back(self):
        self.settings["WELL_SECONDS"] = 20
        self.offer("1.1.3")
        state = self.run_it()
        self.assertEqual((state["result"], state["current"]["version"]), ("not_well", "1.1.3"))
        self.is_whole("1.1.3")
        self.run_it()
        self.is_whole("1.1.3")

    def test_an_image_of_the_operators_is_replaced_only_by_hand(self):
        (self.directory / "state/state.json").unlink()
        self.settings["WELL_SECONDS"] = 20
        self.offer("1.1.2")
        self.run_it()
        self.assertEqual(self.container()[0], self.old)
        self.assertEqual(json.loads(self.sql("SELECT status FROM service_update"))["why_not"], "own_image")
        state = self.run_it("first")
        self.assertEqual((state["result"], state["current"]), ("went_back", None))
        self.forge.releases.clear()
        self.assertFalse((self.directory / "compose.release.yml").exists())
        self.is_whole("1.0.0")
        self.offer("1.1.0")
        # The forge has shown a higher one before, and a person says that this is right.
        self.assertEqual(self.run_it("first", "--old")["result"], "updated")
        self.is_whole("1.1.0")

    # No answer

    def trouble(self, mode):
        self.offer("1.1.0")
        (self.directory / "trouble").write_text(mode)
        state = self.run_it()
        self.assertEqual(state["result"], "updated", self.out)
        self.is_whole("1.1.0")
        self.assertGreater(len(list(self.directory.glob("seen-*"))), 10)

    def test_each_command_fails_once(self):
        self.trouble("before")

    def test_the_answer_of_each_command_is_lost_once(self):
        self.trouble("lost")

    def test_the_answers_make_no_sense_once(self):
        self.trouble("garbage")

    def test_one_that_docker_does_not_start_goes_back(self):
        self.settings["ANSWER_SECONDS"] = 3
        self.offer("1.1.0")
        (self.directory / "trouble").write_text("no-new")
        state = self.run_it()
        self.assertEqual((state["result"], state["failed"], state["again"], state["stops"]), ("went_back", [], [], {"1.1.0": 1}))
        # It has changed nothing, so nothing was put back.
        self.assertNotIn("swap", self.events())
        self.is_whole("1.0.0")

    # Cut off

    def cut_off(self, version, is_last, results):
        """Ends before each change, then runs again. There is always a database `tcw`."""
        self.settings["WELL_SECONDS"] = 180 if version == "1.1.0" else 20
        self.offer(version)
        self.run_it()
        events = self.events()
        first = next(number for number, what in enumerate(events) if what.startswith(is_last))
        for cut in range(first, len(events)):
            if cut % PARTS != PART:
                continue
            with self.subTest(cut=cut, what=events[cut]):
                self.stop()
                self.start(WELL_SECONDS=self.settings["WELL_SECONDS"])
                self.offer(version)
                self.run_it(cut=cut, code=9)
                step = self.state().get("step")
                # Whether people work now is seen at the service, and not in the state: what they
                # save has to stay.
                is_open = step in (None, "trying", "opened", "back") or self.is_open()
                if is_open:
                    self.sql("INSERT INTO work VALUES ('people', 'in between')")
                self.run_it()
                if step is not None:
                    self.assertIn(self.state()["result"], results)
                self.is_whole((self.state()["current"] or {})["version"])
                if is_open:
                    self.assertEqual(self.sql("SELECT count(*) FROM work WHERE version = 'people'"), "1")

    def test_cut_off_at_every_step(self):
        self.cut_off("1.1.0", "save state.json trying", ("cut_off", "updated"))

    def test_cut_off_while_it_goes_back(self):
        self.cut_off("1.1.2", "save state.json going_back", ("went_back",))

    def test_killed_at_any_time(self):
        """In the middle of a command, with everything that it has started."""
        self.offer("1.1.0")
        began = time.monotonic()
        self.run_it()
        took = time.monotonic() - began
        for _ in range(3):
            self.stop()
            self.start()
            self.offer("1.1.0")
            wait = random.uniform(0.2, 0.95) * took
            with self.subTest(wait=wait):
                process = subprocess.Popen(self.command(), start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(wait)
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                self.run_it()
                # What Docker was doing then may end only now, and the run after that finds it.
                time.sleep(2)
                self.run_it()
                self.is_whole(self.state()["current"]["version"])


class AtOnce(unittest.TextTestResult):
    """Says what is wrong when it happens: at the end nobody may be there to say it."""

    def addError(self, test, err):
        super().addError(test, err)
        self.tell(self.errors)

    def addFailure(self, test, err):
        super().addFailure(test, err)
        self.tell(self.failures)

    def addSubTest(self, test, subtest, err):
        before = len(self.errors), len(self.failures)
        super().addSubTest(test, subtest, err)
        for number, those in zip(before, (self.errors, self.failures)):
            if len(those) > number:
                self.tell(those)

    def tell(self, those):
        test, why = those[-1]
        self.stream.writeln(f"\n{self.getDescription(test)}\n{why}")
        self.stream.flush()


def main():
    """`--part N OF`: the tests are dealt out, and those that cut take their share of the cuts."""
    global PART, PARTS
    if sys.argv[1:2] == ["--part"]:
        PART, PARTS = int(sys.argv[2]) - 1, int(sys.argv[3])
        del sys.argv[1:4]
        names = [name for name in unittest.defaultTestLoader.getTestCaseNames(Test) if not name.startswith("test_cut_off")]
        mine = [f"Test.{name}" for name in names[PART::PARTS]]
        sys.argv += [*mine, "Test.test_cut_off_at_every_step", "Test.test_cut_off_while_it_goes_back"]
    # Most often it takes five to eleven minutes. If Docker does not answer, this says where that was.
    faulthandler.dump_traceback_later(LIMIT, exit=True)
    unittest.main(testRunner=unittest.TextTestRunner(verbosity=2, resultclass=AtOnce))


if __name__ == "__main__":
    main()
