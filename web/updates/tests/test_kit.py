"""Tests of the kit without root, a VM, apt or Docker: a directory stands for the
machine's root, and the commands that it runs are answered here. What real apt and dpkg
do is in test_apt.py.
"""

import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
import uuid
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

SOURCE = Path(__file__).resolve().parent.parent.parent / "server/src/updates"
KIT = SOURCE / "triple-c-update"
# What the kit says, for the tests of the service that reads it.
EXAMPLES = SOURCE.parent.parent / "tests/fixtures/kit"
# For what has to happen, on a machine whose disk stalls too, and less than what is cut short here.
LONG = 200
FIRST, SECOND = (str(uuid.UUID(int=n)) for n in (1, 2))
WORKSPACE, OTHER = "a" * 64, "b" * 64
OLD, NEW, NEWER = "7.0.0-9-generic", "7.0.0-10-generic", "7.0.0-11-generic"
MENU = """
set default="0"
menuentry 'Ubuntu' --class ubuntu $menuentry_id_option 'gnulinux-simple-0a0a' {
}
submenu 'Advanced options for Ubuntu' $menuentry_id_option 'gnulinux-advanced-0a0a' {
\tmenuentry 'Ubuntu, with Linux 7.0.0-10-generic' $menuentry_id_option 'gnulinux-7.0.0-10-generic-advanced-0a0a' {
\t}
\tmenuentry 'Ubuntu, with Linux 7.0.0-10-generic (recovery mode)' $menuentry_id_option 'gnulinux-7.0.0-10-generic-recovery-0a0a' {
\t}
\tmenuentry 'Ubuntu, with Linux 7.0.0-9-generic' $menuentry_id_option 'gnulinux-7.0.0-9-generic-advanced-0a0a' {
\t}
}
"""


def load():
    loader = importlib.machinery.SourceFileLoader("kit", str(KIT))
    kit = importlib.util.module_from_spec(importlib.util.spec_from_loader("kit", loader))
    loader.exec_module(kit)
    return kit


sys.dont_write_bytecode = True


class Cut(BaseException):
    """The power fails."""


class Test(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.root)
        self.kit = kit = load()
        for name, value in list(vars(kit).items()):
            if name.isupper() and isinstance(value, str) and value.startswith("/"):
                setattr(kit, name, self.root + value)
        kit.DPKG_LOCKS = tuple(self.root + path for path in kit.DPKG_LOCKS)
        kit.PAUSE = 0.01
        kit.START_SECONDS = 0.2
        self.path(kit.LOG).parent.mkdir(parents=True)
        self.path(kit.DPKG_LOCKS[0]).parent.mkdir(parents=True)
        self.path(kit.BOOT_ID).parent.mkdir(parents=True)
        self.path(kit.GRUB_CONFIG).parent.mkdir(parents=True)
        self.path(kit.GRUB_CONFIG).write_text(MENU)
        self.seconds = 1000.0
        kit.clock = lambda: self.seconds + time.monotonic() - self.began
        self.began = time.monotonic()
        self.running = OLD
        kit.os = types.SimpleNamespace(**vars(os))
        kit.os.uname = lambda: types.SimpleNamespace(release=self.running)
        self.kernels(OLD)
        self.calls, self.given = [], {}
        self.answers = {}
        self.has_docker = True
        self.has_workspace = True
        self.changed = 0
        self.waiting = "Inst aa [1] (2 Ubuntu:26.04/x-security [all])\n1 upgraded, 0 newly installed, 0 to remove and 0 not upgraded.\n"
        self.real_tell = kit.tell
        kit.tell = self.tell
        self.start()

    # The machine

    def path(self, path):
        return Path(path)

    def tell(self, command, seconds=None, log=False):
        """Answers like the program would. What a test sets comes first."""
        said = " ".join(command)
        self.calls.append(said)
        self.given[said] = seconds
        for part, answer in self.answers.items():
            if part in said:
                return answer(said) if callable(answer) else answer
        if command[0] == "docker" and not self.has_docker:
            return 1, "Cannot connect"
        if "container inspect" in said and not self.has_workspace:
            return 1, "\nError response from daemon: No such container: workspace\n"
        if "container inspect" in said:
            return 0, f"true {WORKSPACE}\n"
        if "apt-get" in said and " -s " in said:
            return 0, self.waiting
        if "-newermt" in said:
            since = float(said.split("-newermt @")[1].split()[0])
            return 0, "/var/lib/dpkg/info/aa.list\n" if self.changed > since else ""
        if "is-active" in said:
            return 3, ""
        if said.endswith("systemctl reboot"):
            self.kit.stop()
        if "${Architecture}" in said:
            return 0, "aa all installed 2\n"
        return 0, ""

    def called(self, part):
        return [call for call in self.calls if part in call]

    def start(self, kernel=None):
        self.path(self.kit.BOOT_ID).write_text(str(uuid.uuid4()) + "\n")
        self.running = kernel or self.running
        self.kit.is_stopping = False

    def kernels(self, *names):
        for name in names:
            Path(self.kit.BOOT, "vmlinuz-" + name).touch()

    def process(self, number, group="0::/system.slice/x.service", name="x", tty=0, parent=1, exe="/usr/bin/x", maps="", arguments=(), opened=()):
        where = Path(self.kit.PROC, str(number))
        where.mkdir()
        (where / "cgroup").write_text(group + "\n")
        (where / "stat").write_text(f"{number} ({name}) S {parent} 1 1 {tty} -1 0\n")
        (where / "maps").write_text(maps)
        (where / "cmdline").write_text("\0".join([name, *arguments, ""]))
        (where / "exe").symlink_to(exe)
        (where / "fd").mkdir()
        for fd, path in enumerate(opened):
            (where / "fd" / str(fd)).symlink_to(path)

    def gone(self, number):
        shutil.rmtree(Path(self.kit.PROC, str(number)))

    def obey(self, verb, *arguments):
        out = StringIO()
        with redirect_stdout(out):
            self.kit.obey(verb, list(arguments))
        self.assertEqual(out.getvalue().count("\n"), 1)
        return json.loads(out.getvalue())

    def ask(self, identity=FIRST, seconds=100, boot=None):
        now = self.obey("state")
        return self.obey("run", identity, boot or now["boot"], str(now["clock"] + seconds))["run"]

    def step(self):
        return self.obey("state")["run"]["step"]

    # Beginning and calling off

    def test_a_run_that_comes_after_it_was_called_off_never_begins(self):
        self.obey("cancel", FIRST)
        self.assertEqual(self.ask()["step"], "cancelled")
        self.kit.run(FIRST)
        self.assertEqual(self.called("systemd-run"), [])
        self.assertEqual(self.called("upgrade"), [])

    def test_a_run_that_comes_too_late_never_begins(self):
        before = self.obey("state")
        self.seconds += 200
        self.assertEqual(self.obey("run", FIRST, before["boot"], str(before["clock"] + 100))["run"]["step"], "cancelled")
        self.assertEqual(self.ask(SECOND, boot=str(uuid.uuid4()))["step"], "cancelled")
        self.assertEqual(self.called("systemd-run"), [])

    def test_a_run_that_had_not_begun_is_over_after_a_start(self):
        self.ask()
        self.start()
        self.assertEqual(self.step(), "cancelled")
        self.kit.run(FIRST)
        self.assertEqual(self.step(), "cancelled")

    def test_beginning_and_calling_off_at_the_same_moment(self):
        both = set()
        for n in range(200):
            identity = str(uuid.UUID(int=100 + n))
            self.ask(identity)
            begun = []
            barrier = threading.Barrier(2)

            def begin():
                barrier.wait()
                if n % 2:
                    time.sleep(0.0005)
                begun.append(self.kit.begin(identity, 1, {}))

            thread = threading.Thread(target=begin)
            thread.start()
            barrier.wait()
            with self.kit.locked(self.kit.WORK):
                step = self.obey_quietly_cancel(identity)
            thread.join()
            self.assertEqual(begun[0], step == "installing")
            both.add(step)
            self.kit.finish(identity, "ok")
        self.assertEqual(both, {"installing", "cancelled"})

    def obey_quietly_cancel(self, identity):
        self.kit.cancel(identity)
        return self.kit.load(self.kit.RUN)["run"]["step"]

    def test_the_second_run_with_the_same_id_starts_nothing(self):
        self.ask()
        self.ask()
        self.assertEqual(len(self.called("systemd-run")), 1)
        self.kit.run(FIRST)
        result = self.obey("state")["run"]
        self.assertEqual((result["step"], result["result"]), ("ended", "ok"))
        self.ask()
        self.assertEqual(len(self.called("systemd-run")), 1)

    def test_another_run_does_not_begin_beside_one_that_installs(self):
        self.ask()
        self.kit.begin(FIRST, 1, {})
        with self.kit.locked(self.kit.WORK):
            self.assertEqual(self.ask(SECOND)["id"], FIRST)

    def test_a_shutdown_lets_nothing_begin(self):
        self.ask()
        self.kit.stop()
        self.kit.run(FIRST)
        self.assertEqual(self.called("--configure"), [])

    def test_nothing_begins_while_it_is_being_prepared(self):
        self.ask(seconds=1)
        with self.kit.locked(self.kit.WORK):
            self.kit.run(FIRST)
        self.assertEqual(self.called("--configure"), [])

    def test_it_does_not_begin_while_somebody_installs(self):
        # Who came between downloading and beginning.
        hold = "import fcntl,sys; f=open(sys.argv[1],'a'); fcntl.lockf(f,fcntl.LOCK_EX); print(1,flush=True); sys.stdin.read()"
        for number, path in enumerate(self.kit.DPKG_LOCKS):
            with subprocess.Popen([sys.executable, "-c", hold, path], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as other:
                other.stdout.readline()
                identity = str(uuid.UUID(int=50 + number))
                self.ask(identity, seconds=2)
                self.kit.run(identity)
                self.assertEqual(self.called("--configure"), [])

    def test_the_unit_that_does_not_start_is_told(self):
        self.answers["systemd-run"] = (1, "")
        self.kit.START_SECONDS = 0.1
        run = self.ask()
        self.assertEqual((run["step"], run["result"]), ("ended", "failed"))
        said = self.obey("prepare")
        self.assertEqual((said["preparing"], said["prepare_failed"]), (False, "failed"))

    def test_a_unit_is_asked_for_again(self):
        # systemd executes itself anew, or the unit of the run before is not gone yet.
        codes = iter([1, 1, 0, 1, 1, 0])
        self.answers["systemd-run"] = lambda _: (next(codes), "Transport endpoint is not connected")
        self.assertEqual(self.ask()["step"], "waiting")
        self.assertEqual(len(self.called("systemd-run")), 3)
        self.assertIsNone(self.obey("prepare")["prepare_failed"])
        self.assertEqual(len(self.called("systemd-run")), 6)

    def test_a_lost_answer_ends_nothing_that_has_begun(self):
        def begins(_):
            self.kit.begin(FIRST, 1, {"aa": "2"})
            return 1, "Failed to start transient service unit: Connection reset by peer"

        self.answers["systemd-run"] = begins
        with self.kit.locked(self.kit.WORK):
            run = self.ask()
        self.assertEqual((run["step"], run["result"]), ("installing", None))
        self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.REPAIR_UNIT])
        self.assertEqual(self.kit.load(self.kit.RUN)["run"]["plan"], {"aa": "2"})
        self.assertEqual(len(self.called("systemd-run")), 1)

    def test_a_lost_answer_ends_nothing_that_still_downloads(self):
        def starts(_):
            self.kit.note_start(FIRST)
            return 1, ""

        self.answers["systemd-run"] = starts
        self.kit.START_SECONDS = 0.1
        self.assertEqual(self.ask()["step"], "waiting")

    def test_a_run_ends_only_itself(self):
        self.ask(SECOND)
        self.kit.begin(SECOND, 1, {})
        with self.kit.locked(self.kit.WORK):
            self.kit.finish(FIRST, "ok")
            self.kit.give_up(FIRST, "failed")
            self.kit.give_up(SECOND, "failed")
            self.assertEqual(self.step(), "installing")
        self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.REPAIR_UNIT])

    def test_a_download_ends_at_once(self):
        """If the VM shuts down, or the run is called off."""
        for case in ("prepare", "shutdown", "cancel"):
            with self.subTest(case):
                self.kit.is_stopping = False
                self.path(self.kit.RUN).unlink(missing_ok=True)
                identity = str(uuid.uuid4())
                self.ask(identity) if case != "prepare" else self.obey("state")

                def fetch(_, case=case, identity=identity):
                    self.kit.cancel(identity) if case == "cancel" else self.kit.stop()
                    return self.real_tell(["sleep", "300"])

                self.answers = {" update": fetch}
                began = time.monotonic()
                self.kit.prepare_now(False) if case == "prepare" else self.kit.run(identity)
                self.assertLess(time.monotonic() - began, LONG)
                self.assertEqual(self.called("--configure"), [])
                said = self.obey("state")
                self.assertIsNone(said["prepare_failed"])
                self.assertEqual(said["run"] and said["run"]["step"], {"prepare": None, "shutdown": "waiting", "cancel": "cancelled"}[case])

    def test_what_installs_goes_on_at_a_shutdown(self):
        done = []

        def configure(_):
            self.kit.stop()
            done.append(self.real_tell(["sh", "-c", "sleep 2; echo done"]))
            return 0, ""

        self.answers["--configure"] = configure
        self.ask()
        self.kit.run(FIRST)
        self.assertEqual(done[0], (0, "done\n"))
        self.assertEqual(self.obey("state")["run"]["result"], "ok")

    def test_it_is_on_the_disk_before_it_counts(self):
        done = []
        for name in ("fsync", "rename"):
            real = getattr(os, name)

            def note(what, *more, name=name, real=real):
                kind = "directory" if name == "fsync" and os.path.isdir(f"/proc/self/fd/{what}") else "file"
                done.append((name, kind))
                return real(what, *more)

            setattr(self.kit.os, name, note)
        self.kit.save(self.kit.RUN, "{}")
        self.assertEqual(done, [("fsync", "file"), ("rename", "file"), ("fsync", "directory")])

    def run_once(self):
        identity = str(uuid.uuid4())
        self.ask(identity)
        self.kit.run(identity)
        run = self.obey("state")["run"]
        self.assertEqual(run["step"], "ended")
        return run["result"], run["stayed"]

    def test_no_workspace_is_only_what_docker_says(self):
        self.has_workspace = False
        self.assertEqual(self.run_once(), ("ok", 0))
        self.has_workspace = True
        for answer in (
            (1, "Cannot connect to the Docker daemon"), (124, ""), (125, ""), (0, ""), (1, ""),
            (0, f"false {WORKSPACE}\n"), (0, "true x\n"),
        ):  # fmt: skip
            with self.subTest(answer):
                self.answers["container inspect"] = answer
                self.calls.clear()
                self.assertEqual(self.run_once(), ("workspace", None))
                self.assertGreater(len(self.called("container inspect")), 2)
                self.kit.prepare_now(False)
                self.assertEqual(self.obey("state")["prepare_failed"], "workspace")

    def test_a_workspace_that_does_not_answer_at_once_is_updated(self):
        answers = iter([(1, "Cannot connect"), (124, ""), (0, f"false {WORKSPACE}\n")])
        self.answers["container inspect"] = lambda _: next(answers, (0, f"true {WORKSPACE}\n"))
        self.assertEqual(self.run_once(), ("ok", 0))
        self.assertTrue(self.called(f"{WORKSPACE} timeout -k 10 1800 apt-get"))

    def test_a_workspace_whose_plan_cannot_be_read_is_not_ok(self):
        self.answers = {f"{WORKSPACE} timeout -k 10 60 apt-get": (100, "E: something")}
        self.assertEqual(self.run_once(), ("dpkg", None))

    # What it says

    def test_what_a_check_says(self):
        self.answers["readlink"] = (0, "/home/claude/.local/share/claude/versions/2.1.0\n")
        self.answers["os-release"] = (0, 'NAME="x"\nVERSION_ID="26.04"\n')
        self.answers["docker.io"] = (0, "installed 29.1.3-0ubuntu4.1\n")
        said = self.obey("check")
        self.assertEqual(
            said["vm"],
            {"release": "26.04", "waiting": 1, "security": 1, "held": 0, "kept_back": 0, "kernel": OLD,
             "kernel_new": OLD, "kernel_failed": None, "lists_at": None, "docker": "29.1.3-0ubuntu4.1", "docker_ce": False},
        )  # fmt: skip
        self.assertEqual(said["workspace"]["claude"], "2.1.0")
        self.assertLess(len(json.dumps(said)), 2048)

    def test_what_the_workspace_says_is_not_believed(self):
        self.answers["readlink"] = (0, "/x/1<b>\n")
        self.assertIsNone(self.obey("check")["workspace"]["claude"])
        for text in ("x" * 100000, "1 upgraded, 0 and " + "9" * 5000 + " not upgraded.\n"):
            self.answers["exec"] = (0, text)
            said = self.obey("check", "--need", "aa=2")
            self.assertIsNone(said["workspace"])
        self.assertLess(len(json.dumps(said)), 2048)

    def test_five_thousand_packages_are_a_number(self):
        lines = [f"Inst p{n} [1] (2 Ubuntu:26.04/x [all])" for n in range(5000)]
        self.waiting = "\n".join([*lines, "5000 upgraded, 0 newly installed, 0 to remove and 7 not upgraded.\n"])
        said = self.obey("check")
        self.assertEqual((said["vm"]["waiting"], said["vm"]["kept_back"]), (5000, 7))
        self.assertLess(len(json.dumps(said)), 2048)

    def test_without_a_workspace_the_vm_is_told(self):
        self.has_docker = False
        said = self.obey("check")
        self.assertIsNone(said["workspace"])
        self.assertEqual(said["vm"]["waiting"], 1)

    def test_docker_is_asked_at_its_own_socket(self):
        self.obey("check")
        calls = [call for call in self.calls if call.startswith("docker")]
        self.assertTrue(calls)
        for call in calls:
            self.assertTrue(call.startswith("docker -H unix:///var/run/docker.sock "), call)

    def test_what_is_not_understood_is_refused(self):
        for arguments in (
            [], ["x"], ["check", "--need", "-x"], ["check", "--need", "a;b"], ["check", "--need", "aa=1 2"],
            ["check", *["--need", "aa"] * 21], ["run", "x", FIRST, "1"], ["run", FIRST, FIRST, "x"],
            ["run", FIRST], ["cancel", "../x"], ["state", "x"], ["_run", "x"],
        ):  # fmt: skip
            with self.subTest(arguments), self.assertRaises(ValueError):
                self.kit.obey(*(arguments[:1] or [""]), arguments[1:])

    def test_a_damaged_state_is_no_run(self):
        self.path(self.kit.RUN).parent.mkdir(parents=True, exist_ok=True)
        for text in ("", "[]", "{", '{"run": 5}'):
            self.path(self.kit.RUN).write_text(text)
            self.assertIsNone(self.obey("state")["run"])

    # Preparing

    def test_lists_are_fetched_once_in_20_hours(self):
        self.kit.prepare_now(False)
        fetched = len(self.called(" update"))
        self.kit.prepare_now(False)
        self.assertEqual((fetched, len(self.called(" update"))), (2, 2))
        self.assertEqual(self.called("--configure"), [])
        state = self.kit.load(self.kit.RUN)
        state["lists"] = {key: at - 2 * 3600 for key, at in state["lists"].items()}
        self.path(self.kit.RUN).write_text(json.dumps(state))
        self.kit.prepare_now(False)
        self.assertEqual(len(self.called(" update")), 2)
        # For what is needed they may be an hour old.
        self.kit.prepare_now(True)
        self.assertEqual(len(self.called(" update")), 4)

    def test_lists_are_fresh_only_if_each_source_has_answered(self):
        for name, wanted in (("source", (100, "Hit:1 x\nErr:2 y\n")), ("no_network", (100, "Err:1 x\n"))):
            for where in ("vm", "workspace"):
                with self.subTest(f"{name} {where}"):
                    self.path(self.kit.RUN).unlink(missing_ok=True)
                    self.answers = {}
                    # They were good two hours ago. That is new enough, but not after a failure.
                    self.kit.prepare_now(False)
                    state = self.kit.load(self.kit.RUN)
                    state["lists"] = {key: at - 2 * 3600 for key, at in state["lists"].items()}
                    self.path(self.kit.RUN).write_text(json.dumps(state))
                    self.assertEqual(self.run_once(), ("ok", 0))
                    is_vm = where == "vm"
                    self.answers[" update"] = lambda said, is_vm=is_vm, wanted=wanted: wanted if ("exec" in said) != is_vm else (0, "")
                    self.kit.prepare_now(True)
                    self.assertEqual(self.obey("state")["prepare_failed"], name)
                    self.assertIsNone(self.obey("check")[where]["lists_at"])
                    for _ in range(2):
                        self.assertEqual(self.run_once()[0], name)
                    self.answers = {}
                    self.assertEqual(self.run_once(), ("ok", 0))
                    self.assertIsNotNone(self.obey("check")[where]["lists_at"])

    def test_preparing_runs_no_script_of_a_package(self):
        self.answers["--download-only"] = (100, "E: dpkg was interrupted, you must manually run 'dpkg --configure -a'")
        self.kit.prepare_now(False)
        said = self.obey("state")
        self.assertEqual((said["prepare_failed"], said["prepared_at"]), ("interrupted", None))
        self.assertEqual(self.called("--configure"), [])

    def test_what_a_cut_has_left_is_finished_only_by_a_run_that_has_begun(self):
        for where in ("vm", "workspace"):
            with self.subTest(where):
                self.calls.clear()
                is_cut, steps = [True], []

                def download(said, where=where, is_cut=is_cut):
                    if is_cut and ("exec" in said) == (where == "workspace"):
                        return 100, "E: dpkg was interrupted, you must manually run 'dpkg --configure -a'"
                    return 0, ""

                def configure(said, where=where, is_cut=is_cut, steps=steps):
                    self.kit.cancel(self.kit.load(self.kit.RUN)["run"]["id"])
                    steps.append(self.kit.load(self.kit.RUN)["run"]["step"])
                    self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.REPAIR_UNIT])
                    if ("exec" in said) == (where == "workspace"):
                        is_cut.clear()
                    return 0, ""

                self.answers = {"--download-only": download, "--configure": configure}
                self.assertEqual(self.run_once(), ("ok", 0))
                self.assertEqual(set(steps), {"installing"})
                self.assertEqual(self.kit.load(self.kit.RUN)["run"]["count"], 2)

    def test_after_a_repair_it_has_time_and_waits_for_others(self):
        answers = iter([(100, "E: dpkg was interrupted")])
        self.answers["--download-only"] = lambda _: next(answers, (0, ""))

        def configure(_):
            self.seconds += 200
            self.kit.is_free = lambda path: False
            return 0, ""

        self.answers["--configure"] = configure
        self.ask(seconds=100)
        self.kit.run(FIRST)
        self.assertEqual(self.obey("state")["run"]["result"], "ok")
        (download,) = {call for call in self.called("--download-only") if "exec" not in call}
        self.assertGreater(self.given[download], 500)

    def test_what_a_cut_has_left_is_not_finished_after_the_time(self):
        def download(_):
            self.seconds += 200
            return 100, "E: dpkg was interrupted"

        self.answers["--download-only"] = download
        self.ask(seconds=100)
        self.kit.run(FIRST)
        self.assertEqual(self.step(), "cancelled")
        self.assertEqual(self.called("--configure"), [])

    def test_without_a_network_after_a_repair_it_says_so(self):
        answers = iter([(100, "E: dpkg was interrupted")])
        self.answers["--download-only"] = lambda _: next(answers, (100, "Err:1 x\n"))
        self.assertEqual(self.run_once(), ("no_network", 0))

    def test_preparing_waits_for_a_question(self):
        """`state` takes the same lock for a moment."""
        self.kit.START_SECONDS = LONG
        with self.kit.locked(self.kit.WORK):
            thread = threading.Thread(target=self.kit.prepare_now, args=(False,))
            thread.start()
            time.sleep(0.3)
        thread.join(LONG)
        self.assertIsNotNone(self.obey("state")["prepared_at"])

    def test_preparing_that_never_got_its_turn_says_so(self):
        with self.kit.locked(self.kit.WORK):
            self.kit.prepare_now(False)
        self.assertEqual(self.obey("state")["prepare_failed"], "locked")

    def test_no_room(self):
        for full, mount in (("/", False), ("/boot", True)):
            with self.subTest(full):
                self.kit.free_mib = lambda path, full=full: 0 if path == self.root + full else 9999
                self.kit.os.path = types.SimpleNamespace(**vars(os.path))
                self.kit.os.path.ismount = lambda path, mount=mount: mount
                self.kit.prepare_now(False)
                said = self.obey("state")
                self.assertEqual((said["prepare_failed"], said["prepared_at"]), ("no_room", None))
                identity = str(uuid.uuid4())
                self.ask(identity)
                self.kit.run(identity)
                self.assertEqual(self.obey("state")["run"]["result"], "no_room")
        self.assertEqual(self.called("--configure"), [])

    def test_a_second_prepare_joins_the_first(self):
        self.answers["is-active"] = (0, "")
        self.assertTrue(self.obey("prepare")["preparing"])
        self.answers["systemd-run"] = (1, "Unit triple-c-update-prepare.service already exists")
        self.assertTrue(self.obey("prepare")["preparing"])

    def test_it_prepares_also_if_systemd_does_not_say_so(self):
        self.obey("prepare")
        self.assertFalse(self.obey("state")["preparing"])
        with self.kit.locked(self.kit.WORK):
            self.assertTrue(self.obey("state")["preparing"])

    def test_the_log_does_not_grow_for_ever(self):
        self.path(self.kit.LOG).write_text("x" * (self.kit.MOST_LOG + 1))
        self.kit.prepare_now(False)
        self.assertLess(self.path(self.kit.LOG).stat().st_size, self.kit.MOST_LOG)

    # Restarting

    def installed_just_now(self):
        self.changed = time.time() + 5

    def test_it_restarts_only_if_something_old_runs(self):
        self.ask()
        self.kit.run(FIRST)
        self.assertEqual(self.called("reboot"), [])
        self.installed_just_now()
        self.process(10, maps="7f0-7f1 r-xp 0 0:0 1    /usr/lib/x86_64-linux-gnu/libc.so.6 (deleted)\n")
        self.ask(SECOND)
        self.kit.run(SECOND)
        self.assertEqual(self.called("reboot"), ["systemctl reboot"])
        self.assertEqual(self.step(), "restarting")
        self.start()
        run = self.obey("state")["run"]
        self.assertEqual((run["step"], run["result"]), ("ended", "ok"))

    def test_the_result_is_on_the_disk_before_the_restart(self):
        self.installed_just_now()
        self.path(self.kit.REBOOT).parent.mkdir(parents=True, exist_ok=True)
        self.path(self.kit.REBOOT).touch()

        def reboot(_):
            seen.append(self.kit.load(self.kit.RUN)["run"])
            return 0, ""

        seen = []
        self.answers["reboot"] = lambda said: (self.kit.stop(), reboot(said))[1]
        self.ask()
        self.kit.run(FIRST)
        self.assertEqual((seen[0]["step"], seen[0]["result"]), ("restarting", "ok"))
        self.assertEqual(os.listdir(self.kit.WANTS), [])

    def test_a_restart_that_is_refused_is_asked_for_again(self):
        self.kernels(NEW)
        self.kit.RESTART_SECONDS = 0.2
        self.answers["systemctl reboot"] = (1, "Transport endpoint is not connected")
        self.answers["systemctl --force reboot"] = lambda _: (self.kit.stop(), (0, ""))[1]
        self.ask()
        self.kit.run(FIRST)
        self.assertGreater(len(self.called("systemctl reboot")), 1)
        self.assertEqual(self.called("systemctl")[-1], "systemctl --force reboot")
        self.assertEqual(self.step(), "restarting")

    def test_a_restart_that_never_comes_ends(self):
        self.kernels(NEW)
        self.kit.RESTART_SECONDS = 0.05
        self.answers["reboot"] = (1, "")
        self.ask()
        self.kit.run(FIRST)
        # Somebody may have killed the kit before it asked: the next question asks again.
        self.assertEqual(self.step(), "restarting")
        self.assertEqual(self.called("systemd-run")[-1].split()[-1], "_restart")
        with self.kit.locked(self.kit.WORK):
            before = len(self.called("_restart"))
            self.seconds += 86400
            self.assertEqual(self.step(), "restarting")
            self.assertEqual(len(self.called("_restart")), before)
        run = self.obey("check")
        self.assertTrue(run["old_runs"])
        self.assertEqual((run["run"]["step"], run["run"]["result"]), ("ended", "no_restart"))
        # One that comes late restarts nothing any more.
        self.calls.clear()
        self.kit.restart_again()
        self.assertEqual(self.called("reboot"), [])
        self.assertEqual(self.ask(SECOND)["id"], SECOND)

    def test_it_does_not_restart_while_somebody_installs(self):
        """In the VM or in any container, and never by force."""
        self.kit.RESTART_SECONDS = 0
        paths = ("/var/lib/dpkg/lock-frontend", "/var/lib/dpkg/lock", "/var/lib/apt/lists/lock", "/var/cache/apt/archives/lock")
        for path in paths:
            for group in ("0::/system.slice/x.service", f"0::/system.slice/docker-{WORKSPACE}.scope"):
                with self.subTest(f"{path} {group}"):
                    self.start(OLD)
                    self.kernels(NEW)
                    self.path(self.kit.KERNEL).unlink(missing_ok=True)
                    self.calls.clear()
                    self.process(10, group, opened=("/dev/null", path))
                    identity = str(uuid.uuid4())
                    self.ask(identity)
                    thread = threading.Thread(target=self.kit.run, args=(identity,))
                    thread.start()
                    end = time.monotonic() + LONG
                    while self.kit.load(self.kit.RUN)["run"]["step"] != "restarting" and time.monotonic() < end:
                        time.sleep(0.01)
                    time.sleep(0.3)
                    self.assertEqual(self.called("reboot")[1:], [])  # `grub-reboot`
                    self.assertTrue(thread.is_alive())
                    self.gone(10)
                    thread.join(LONG)
                    self.assertEqual(self.called("systemctl")[-1], "systemctl --force reboot")

    def test_if_somebody_installs_for_ever_it_says_so_and_uses_no_force(self):
        self.kernels(NEW)
        self.kit.RESTART_SECONDS = 0
        self.kit.RESTART_LIMIT_SECONDS = 0.5
        self.process(10, opened=("/var/lib/dpkg/lock",))
        self.ask()
        self.kit.run(FIRST)
        run = self.obey("state")["run"]
        self.assertEqual((run["step"], run["result"], run["stayed"]), ("ended", "no_restart", 0))
        self.assertEqual(self.called("systemctl"), [])

    def test_before_force_it_asks_also_if_it_had_to_wait(self):
        self.kernels(NEW)
        self.kit.RESTART_SECONDS = 0.2
        self.process(10, opened=("/var/lib/dpkg/lock",))
        looks, real = [], self.kit.somebody_installs

        def look():
            looks.append(time.monotonic())
            if looks[-1] - looks[0] > 0.5 and Path(self.kit.PROC, "10").exists():
                self.gone(10)
            return real()

        self.kit.somebody_installs = look
        self.ask()
        self.kit.run(FIRST)
        self.assertGreater(len(looks), 1)
        self.assertEqual(self.called("systemctl"), ["systemctl reboot"])

    def test_after_a_start_nothing_is_restarted_for_the_run_before(self):
        self.kernels(NEW)
        self.ask()
        self.kit.run(FIRST)
        self.start()
        self.calls.clear()
        self.kit.restart_again()
        self.assertEqual(self.called("reboot"), [])

    def test_the_next_question_asks_for_the_restart(self):
        self.kernels(NEW)
        self.ask()
        self.kit.begin(FIRST, 1, {})
        self.answers["systemctl reboot"] = lambda _: (_ for _ in ()).throw(Cut)
        with self.assertRaises(Cut):
            self.kit.finish(FIRST, "ok", may_restart=True)
        self.answers["systemctl reboot"] = lambda _: (self.kit.stop(), (0, ""))[1]
        self.assertEqual(self.step(), "restarting")
        self.calls.clear()
        self.kit.restart_again()
        self.assertEqual(self.called("systemctl reboot"), ["systemctl reboot"])

    def test_a_shutdown_does_not_become_a_restart(self):
        self.kernels(NEW)
        self.ask()
        self.answers["--configure"] = lambda _: (self.kit.stop(), (0, ""))[1]
        self.kit.run(FIRST)
        self.assertEqual(self.called("systemctl reboot"), [])
        self.assertEqual(self.step(), "restarting")
        self.start()
        self.assertEqual(self.step(), "ended")

    def test_a_program_that_always_looks_old_restarts_nothing(self):
        # It replaces itself at each start, and no package was changed since.
        self.changed = time.time() - 5000
        self.process(10, exe="/usr/bin/server (deleted)")
        self.ask()
        self.kit.run(FIRST)
        self.assertEqual(self.called("reboot"), [])
        said = self.obey("check")
        self.assertEqual((said["old_runs"], said["still_old"]), (False, True))

    def test_whose_processes_count(self):
        self.installed_just_now()
        cases = {
            f"0::/system.slice/docker-{OTHER}.scope": False,
            f"0::/system.slice/docker-{WORKSPACE}.scope": True,
            "0::/system.slice/systemd-resolved.service": True,
        }
        for number, (group, counts) in enumerate(cases.items(), 10):
            with self.subTest(group):
                self.process(number, group, exe="/usr/bin/x (deleted)")
                self.assertEqual(self.obey("check")["old_runs"], counts)
                shutil.rmtree(Path(self.kit.PROC, str(number)))

    def test_what_is_an_old_file(self):
        for exe, maps, is_old in (
            ("/usr/bin/x", "", False),
            ("/home/me/x (deleted)", "", False),
            ("/usr/lib/systemd/systemd (deleted)", "", True),
            ("/usr/bin/x", "7f-7f r--p 0 0:0 1  /usr/share/locale/x (deleted)\n", False),
            ("/usr/bin/x", "7f-7f rw-s 0 0:0 1  /dev/zero (deleted)\n", False),
        ):
            with self.subTest(exe=exe, maps=maps):
                self.process(10, exe=exe, maps=maps)
                self.assertEqual(self.kit.runs_old_files("10"), is_old)
                shutil.rmtree(Path(self.kit.PROC, "10"))

    # Who works

    def test_a_claude_that_the_service_does_not_see_works(self):
        inside = f"0::/system.slice/docker-{WORKSPACE}.scope"
        TMUX = dict(name="tmux: server", arguments=["-L", "triple-c-1", "new-session"])
        for case, processes, works in (
            ("a scheduled task", [dict(name="claude", arguments=["-p", "x"])], True),
            ("in a terminal of tmux", [TMUX, dict(name="bash", tty=34817, parent=10), dict(name="claude", tty=34817, parent=11)], False),
            ("beside a command of tmux's", [TMUX, dict(name="sh", parent=10), dict(name="claude")], True),
            ("in place of its shell", [TMUX, dict(name="claude", tty=34817, parent=10)], False),
            ("started by one in a terminal", [TMUX, dict(name="claude", tty=34817, parent=10), dict(name="bash", parent=11), dict(name="claude", parent=12)], False),
            ("in a terminal of the editor", [TMUX, dict(name="bash", tty=34817, parent=10), dict(name="node"), dict(name="bash", tty=34818, parent=12), dict(name="claude", tty=34818, parent=13)], True),
            ("in a tmux of the user's own", [dict(name="tmux: server", arguments=["-L", "mine"]), dict(name="claude", tty=34817, parent=10)], True),
            ("our update in the editor", [dict(name="node"), dict(name="claude", tty=34818, parent=10, arguments=["update"])], False),
            ("only a shell in the editor", [dict(name="node"), dict(name="bash", tty=34818, parent=10)], False),
            ("our look", [dict(name="claude", arguments=["agents", "--json"])], False),
            ("our update", [dict(name="claude", arguments=["update"])], False),
            ("something else", [dict(name="node")], False),
            ("in another container", [dict(name="claude", group=f"0::/system.slice/docker-{OTHER}.scope")], False),
            ("in a loop", [dict(name="x", parent=11), dict(name="claude", parent=10)], True),
        ):  # fmt: skip
            with self.subTest(case):
                for number, process in enumerate(processes, 10):
                    self.process(number, **{"group": inside, **process})
                self.assertEqual(self.obey("check")["works"], works)
                for number in range(10, 10 + len(processes)):
                    shutil.rmtree(Path(self.kit.PROC, str(number)))

    # Repairing

    def cut_off(self):
        self.ask()
        self.kit.begin(FIRST, 1, {"aa": "2"})
        self.start()

    def test_after_three_tries_it_says_so(self):
        self.cut_off()
        self.answers["--audit"] = (1, "The following are in a mess\n aa    nothing\n")
        for number in (1, 2):
            self.kit.repair()
            run = self.kit.load(self.kit.RUN)["run"]
            self.assertEqual((run["step"], run["repairs"]), ("installing", number))
            self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.REPAIR_UNIT])
        self.kit.repair()
        run = self.obey("state")["run"]
        self.assertEqual((run["step"], run["repairs"], run["result"]), ("ended", 3, "failed"))
        self.assertEqual(os.listdir(self.kit.WANTS), [])
        self.assertEqual(self.called("reboot"), [])

    def test_the_try_is_counted_before_it_begins(self):
        self.cut_off()
        counts = []

        def configure(_):
            counts.append(self.kit.load(self.kit.RUN)["run"]["repairs"])
            raise Cut

        self.answers["--configure"] = configure
        for _ in range(3):
            with self.assertRaises(Cut):
                self.kit.repair()
        self.kit.repair()
        self.assertEqual(counts, [1, 2, 3])
        self.assertEqual(self.obey("state")["run"]["result"], "failed")

    def test_after_a_repair_the_vm_restarts_once(self):
        self.cut_off()
        self.installed_just_now()
        self.process(10, exe="/usr/bin/dockerd (deleted)")
        self.kit.repair()
        self.assertEqual(self.called("reboot"), ["systemctl reboot"])
        run = self.kit.load(self.kit.RUN)["run"]
        self.assertEqual((run["step"], run["result"]), ("restarting", "cut_off"))

    def test_without_a_restart_the_repair_starts_what_does_not_run(self):
        self.cut_off()
        self.kit.repair()
        self.assertEqual(len(self.called("start --no-block docker.service triple-c-workspace.service")), 1)

    def test_a_damaged_state_does_not_repair_for_ever(self):
        self.cut_off()
        self.path(self.kit.RUN).write_text("{")
        self.kit.repair()
        self.assertEqual(os.listdir(self.kit.WANTS), [])
        self.assertEqual(self.called("--configure"), [])

    def test_a_run_that_was_killed_alone_is_repaired(self):
        self.ask()
        self.kit.begin(FIRST, 1, {})
        self.assertEqual(self.step(), "installing")
        self.assertEqual(len(self.called("/triple-c-update _mend")), 1)
        with self.kit.locked(self.kit.WORK):
            self.step()
        self.assertEqual(len(self.called("/triple-c-update _mend")), 1)

    def test_it_is_not_over_while_our_command_in_the_workspace_goes_on(self):
        self.ask()
        self.kit.begin(FIRST, 1, {})
        group = f"0::/system.slice/docker-{WORKSPACE}.scope"
        self.process(10, group, name="timeout", arguments=["-k", "10", "1800", "apt-get", "upgrade"])
        # Not ours, or nothing that installs.
        self.process(11, group, name="timeout", arguments=["-k", "10", "60", "x"])
        thread = threading.Thread(target=self.kit.repair)
        thread.start()
        time.sleep(0.5)
        # Also at a shutdown: systemd waits for us before it ends Docker.
        self.kit.stop()
        time.sleep(0.5)
        self.assertEqual(self.step(), "installing")
        self.assertTrue(thread.is_alive())
        self.gone(10)
        thread.join(LONG)
        run = self.obey("state")["run"]
        self.assertEqual((run["step"], run["result"]), ("ended", "cut_off"))

    def test_if_our_command_never_ends_it_is_not_good(self):
        self.ask()
        self.kit.begin(FIRST, 1, {})
        self.kit.WORKSPACE_SECONDS = -60
        self.process(10, name="timeout", arguments=["-k", "10", "-60", "apt-get"])
        self.kit.repair()
        self.assertEqual(self.kit.load(self.kit.RUN)["run"]["step"], "installing")

    def test_what_goes_on_after_a_kill_ends_before_docker(self):
        """At a shutdown systemd stops first what is `After` something else."""
        self.ask()
        self.kit.begin(FIRST, 1, {})
        self.step()
        self.assertIn("--property=After=docker.service", self.called("_mend")[0])
        self.assertIn("--property=TimeoutStopSec=15min", self.called("_mend")[0])

    def test_its_units_are_good(self):
        for unit in self.kit.UNIT_VERBS:
            self.kit.enable(unit)
            text = self.path(f"{self.kit.UNITS}/{unit}").read_text()
            self.assertNotIn("docker", text)
            self.assertNotIn("Before=", text)
        done = subprocess.run(
            ["systemd-analyze", "verify", "--man=no", *(f"{self.kit.UNITS}/{unit}" for unit in self.kit.UNIT_VERBS)],
            env={**os.environ, "SYSTEMD_UNIT_PATH": self.kit.UNITS + ":"}, capture_output=True, text=True,
        )  # fmt: skip
        self.assertNotIn("triple-c-update", done.stderr)

    # Kernels

    def restart_with(self, new):
        self.kernels(new)
        self.ask(str(uuid.uuid4()))
        self.kit.run(self.kit.load(self.kit.RUN)["run"]["id"])

    def kernel(self):
        said = self.obey("check")
        return said["vm"]["kernel_new"], said["vm"]["kernel_failed"], said["old_runs"]

    def test_a_new_kernel_is_tried_once(self):
        # Whoever installed it: nothing else waits, and nothing was changed.
        self.kernels(NEW)
        self.assertEqual(self.kernel(), (NEW, None, True))
        self.restart_with(NEW)
        self.assertEqual(self.called("grub-set-default"), ["grub-set-default gnulinux-advanced-0a0a>gnulinux-7.0.0-9-generic-advanced-0a0a"])
        self.assertEqual(self.called("grub-reboot"), ["grub-reboot gnulinux-advanced-0a0a>gnulinux-7.0.0-10-generic-advanced-0a0a"])
        self.assertEqual(len(self.called("systemctl reboot")), 1)
        self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.KERNEL_UNIT])

    def test_it_is_the_default_once_the_workspace_runs_with_it(self):
        self.restart_with(NEW)
        self.start(NEW)
        self.calls.clear()
        self.has_docker = False
        thread = threading.Thread(target=self.kit.look_at_kernel)
        thread.start()
        time.sleep(0.2)
        self.assertEqual(self.called("grub-set-default"), [])
        self.has_docker = True
        thread.join(LONG)
        self.assertEqual(self.called("grub-set-default"), ["grub-set-default gnulinux-advanced-0a0a>gnulinux-7.0.0-10-generic-advanced-0a0a"])
        self.assertEqual(os.listdir(self.kit.WANTS), [])
        self.assertEqual(self.kernel(), (NEW, None, False))

    def test_one_that_does_not_start_is_not_tried_again(self):
        self.restart_with(NEW)
        # It was switched off and on, and the old one came up.
        self.start(OLD)
        self.assertEqual(self.kernel(), (OLD, NEW, False))
        self.kit.look_at_kernel()
        self.assertEqual(self.kernel(), (OLD, NEW, False))
        self.kernels(NEWER)
        self.assertEqual(self.kernel(), (NEWER, NEW, True))

    def test_one_without_a_workspace_does_not_become_the_default(self):
        self.restart_with(NEW)
        self.start(NEW)
        self.calls.clear()
        self.has_docker = False
        self.kit.KERNEL_SECONDS = 0.1
        self.kit.look_at_kernel()
        self.assertEqual(self.called("grub-set-default"), [])
        self.start(OLD)
        self.assertEqual(self.kernel(), (OLD, NEW, False))

    def test_one_that_was_cut_off_gets_one_more_try(self):
        self.restart_with(NEW)
        self.start(NEW)
        self.answers["container inspect"] = lambda _: (_ for _ in ()).throw(Cut)
        with self.assertRaises(Cut):
            self.kit.look_at_kernel()
        del self.answers["container inspect"]
        self.start(OLD)
        self.kit.look_at_kernel()
        self.assertEqual(self.kernel(), (NEW, None, True))
        self.restart_with(NEW)
        self.start(OLD)
        self.assertEqual(self.kernel(), (OLD, NEW, False))

    def test_a_stop_condemns_no_kernel(self):
        self.has_docker = True
        for _ in range(4):
            self.kit.is_stopping = False
            self.restart_with(NEW)
            self.assertEqual(self.step(), "restarting")
            self.start(NEW)
            self.has_docker = False
            self.kit.stop()
            began = time.monotonic()
            self.kit.look_at_kernel()
            self.assertLess(time.monotonic() - began, LONG)
            self.assertEqual(os.listdir(self.kit.WANTS), [self.kit.KERNEL_UNIT])
            self.start(OLD)
            self.has_docker = True
            self.kit.look_at_kernel()
            self.assertEqual(self.kernel(), (NEW, None, True))

    def test_without_grub_the_vm_starts_as_it_always_did(self):
        self.path(self.kit.GRUB_CONFIG).write_text("")
        self.restart_with(NEW)
        self.assertEqual(self.called("grub-reboot"), [])
        self.assertFalse(self.path(self.kit.GRUB_DEFAULT).exists())
        self.assertEqual(len(self.called("systemctl reboot")), 1)

    def test_the_newest_kernel_is_not_the_last_by_name(self):
        self.kernels(NEW, "9.0.0-1-other", "8.0.0;x-1-generic")
        self.assertEqual(self.kernel()[0], NEW)

    # What the service's tests read

    def example(self, name, said):
        """Compares it with the file, or writes that if it is asked to."""
        fixed = {"boot": FIRST, "clock": 5120, "at": 1798250000, "prepared_at": 1798249000, "lists_at": 1798240000}

        def fix(value):
            if isinstance(value, list):
                return [fix(one) for one in value]
            if not isinstance(value, dict):
                return value
            return {key: fixed[key] if key in fixed and one is not None else fix(one) for key, one in value.items()}

        text = json.dumps(fix(said), separators=(",", ":")) + "\n"
        path = EXAMPLES / f"{name}.json"
        if os.environ.get("WRITE_EXAMPLES"):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.examples.add(path.name)
        self.assertEqual(path.read_text() if path.exists() else None, text, "run it with WRITE_EXAMPLES=1")

    def test_the_examples_are_what_it_says(self):
        self.examples = set()
        self.kit.free_mib = lambda path: 9000
        self.example("state-new", self.obey("state"))
        self.has_docker = False
        self.example("check-without-workspace", self.obey("check"))
        self.has_docker = True
        self.answers = {
            "readlink": (0, "/home/claude/.local/share/claude/versions/2.1.0\n"),
            "os-release": (0, 'VERSION_ID="26.04"\n'),
            "-- docker.io": (0, "installed 29.1.3-0ubuntu4.1\n"),
            "-- docker-ce": (1, ""),
            "showhold": (0, "held\n"),
            "dpkg-query": lambda said: (1, "") if said.endswith("absent") else (0, "installed 1:1.0~rc1-2ubuntu1+x\n"),
            "policy": lambda said: (0, f"  Candidate: {'1:2.0' if 'away' not in said else '1:1.0~rc1-2ubuntu1+x'}\n"),
            # Compared here: `2` is newer than `1`.
            "--compare-versions": lambda said: (0 if said.split()[-3] > said.split()[-1] else 1, ""),
        }  # fmt: skip
        self.kernels(NEW)
        self.kit.prepare_now(False)
        needs = [part for name in ("old=1:2.0", "met=1:1.0", "absent=1", "held=1:2.0", "away=1:2.0") for part in ("--need", name)]
        said = self.obey("check", *needs)
        self.assertEqual([need["is"] for need in said["needs"]], ["old", "met", "absent", "held", "not_offered"])
        self.example("check", said)

        def run(name, **more):
            self.kit.save(self.kit.RUN, json.dumps({"run": {"id": SECOND, "boot": self.kit.boot_id(), "begin_by": 10**9, "restart_by": 10**9, "count": 12, "repairs": 0, "stayed": 0, "result": None, **more}}))
            with self.kit.locked(self.kit.WORK):
                self.example(name, self.obey("state"))

        for step in ("waiting", "installing", "cancelled"):
            run(f"state-{step}", step=step)
        run("state-restarting", step="restarting", result="ok")
        results = ("ok", "no_network", "no_room", "locked", "source", "dpkg", "cut_off", "failed", "interrupted", "workspace", "no_restart")
        unknown = ("workspace",)
        for result in results:
            run(f"state-ended-{result}", step="ended", result=result, repairs=int(result == "cut_off"), stayed=None if result in unknown else 3 * (result == "dpkg"))
        # Every word that the program can say is among them.
        words = set(re.findall(r'(?:Failed\(|return |"\), )"([a-z_]+)"', KIT.read_text()))
        self.assertLessEqual(words, {*results, "met", "absent", "held", "not_offered", "old"})
        self.kit.free_mib = lambda path: 0
        self.kit.prepare_now(False)
        self.example("state-prepare-failed", self.obey("state"))
        self.assertEqual(self.examples, set(os.listdir(EXAMPLES)))

    # How it gets there

    def test_it_is_kept_and_run(self):
        text = (SOURCE / "send.py").read_text().replace("/usr/local/lib/triple-c", self.root + "/kits")
        for kit in ("import sys; print(sys.argv[1:])", "print('another')"):
            env = {"KIT": kit}
            for _ in range(2):
                done = subprocess.run([sys.executable, "-I", "-c", text, "state", "x"], env=env, capture_output=True, text=True)
                self.assertEqual(done.stdout, "['state', 'x']\n" if "argv" in kit else "another\n", done.stderr)
        self.assertEqual(os.listdir(self.root + "/kits"), ["triple-c-update"])

    def test_a_file_that_was_left_does_not_stop_the_next_one(self):
        text = (SOURCE / "send.py").read_text().replace("/usr/local/lib/triple-c", self.root + "/kits")
        os.makedirs(self.root + "/kits")
        # Whatever number it gets, a file with it is there.
        text = text.replace("os.getpid()", "1")
        Path(self.root, "kits/triple-c-update.1").write_text("half of a k" * 9)
        done = subprocess.run([sys.executable, "-I", "-c", text], env={"KIT": "print(1)"}, capture_output=True, text=True)
        self.assertEqual((done.stdout, done.stderr), ("1\n", ""))


if __name__ == "__main__":
    unittest.main()
