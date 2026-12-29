"""Tests of the kit with real apt and dpkg, on a system of its own that it may break:
the container that run.sh starts. Its other half in /ws stands for the workspace.
There is no systemd: units are started here as systemd would, and a restart is a new
boot id. Nothing here has a network, but for a source on 127.0.0.1.
"""

import fcntl
import http.server
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import unittest
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
KIT = "/usr/local/lib/triple-c/triple-c-update"
STATE = Path("/var/lib/triple-c-update")
BOOT = Path("/etc/test-boot-id")
REPAIR = Path("/etc/systemd/system/multi-user.target.wants/triple-c-update-repair.service")
CID = "c" * 64
LONG = 300  # for what has to happen: the disk of a busy machine may stall for a minute

# In a script of a package: it goes on when the test says so, and not after a while, which may be
# over before the test has looked.
GATE = "while [ ! -e /etc/go ]; do sleep 0.05; done\n"

DOCKER = f"""#!/usr/bin/python3 -I
import os, sys
args = sys.argv[3:]
if os.path.exists("/etc/no-docker"):
    sys.exit("Cannot connect to the Docker daemon")
if args[0] == "container" and os.path.exists("/etc/no-workspace"):
    sys.exit("Error response from daemon: No such container: workspace")
elif args[0] == "container":
    print("true {CID}")
elif args[0] == "exec":
    args = args[1:]
    env = dict(PATH="/usr/bin:/bin")
    while args[0].startswith("-"):
        if args[0] == "-e":
            key, _, value = args[1].partition("=")
            env[key] = value
        args = args[2:]
    assert args[0] == "{CID}"
    os.execve("/usr/bin/chroot", ["chroot", "/ws", *args[1:]], env)
"""
SYSTEMD_RUN = """#!/usr/bin/python3 -I
import subprocess, sys
command = [a for a in sys.argv[1:] if not a.startswith("--")] if "--need" not in sys.argv else sys.argv[-5:]
if __import__("os").path.exists("/etc/no-units"):
    sys.exit(0)
subprocess.Popen(command, start_new_session=True, stdin=-3, stdout=-3, stderr=-3)
"""
SYSTEMCTL = """#!/usr/bin/python3 -I
import subprocess, sys
open("/tmp/systemctl", "a").write(" ".join(sys.argv[1:]) + "\\n")
if sys.argv[-1] == "reboot":
    subprocess.run(["pkill", "-TERM", "-f", "triple-c-update _"])  # this container's own
if "is-active" in sys.argv:
    verb = "_" + sys.argv[-1].removeprefix("triple-c-update-").removesuffix(".service")
    sys.exit(subprocess.run(["pgrep", "-f", f"triple-c-update {verb}"], stdout=-3).returncode)
if "start" in sys.argv and "triple-c-update-repair.service" in sys.argv:
    subprocess.Popen(["/usr/bin/python3", "-I", "%s", "_repair"], start_new_session=True,
                     stdin=-3, stdout=-3, stderr=-3)
""" % KIT


def sh(*command, root="/", **more):
    if root != "/":
        command = ("chroot", root, *command)
    done = subprocess.run(command, capture_output=True, text=True, stdin=subprocess.DEVNULL, **more)
    return done


def make(name, version, root="/", fields="", files=(), scripts=None):
    where = Path(f"/tmp/build/{name}")
    shutil.rmtree(where, ignore_errors=True)
    (where / "DEBIAN").mkdir(parents=True)
    (where / "DEBIAN/control").write_text(
        f"Package: {name}\nVersion: {version}\nArchitecture: all\nMaintainer: nobody\n{fields}Description: x\n"
    )
    for path, text in {f"/usr/share/{name}": version, **dict(files)}.items():
        (where / path[1:]).parent.mkdir(parents=True, exist_ok=True)
        (where / path[1:]).write_text(text)
        if path.startswith("/etc/"):
            (where / "DEBIAN/conffiles").write_text(path + "\n")
    for script, text in (scripts or {}).items():
        (where / "DEBIAN" / script).write_text("#!/bin/sh\nset -e\n" + text)
        (where / "DEBIAN" / script).chmod(0o755)
    repo = Path(root) / "repo"
    repo.mkdir(exist_ok=True)
    done = sh("dpkg-deb", "-b", str(where), str(repo))
    assert done.returncode == 0, done.stderr


def index(root="/"):
    repo = f"{root}/repo"
    Path(repo, "Packages").write_text(sh("apt-ftparchive", "packages", ".", cwd=repo).stdout)
    Path(repo, "Release").write_text(sh("apt-ftparchive", "release", ".", cwd=repo).stdout)
    source = "deb [trusted=yes] copy:/repo ./\n"
    Path(root, "etc/apt/sources.list.d/repo.list").write_text(source)


def put(name, version, root="/"):
    """Installs it as somebody would have, long ago."""
    done = sh("dpkg", "--force-all", "-i", f"/repo/{name}_{version}_all.deb", root=root)
    assert done.returncode == 0, done.stderr


def version(name, root="/"):
    return sh("dpkg-query", "-W", "-f", "${Status} ${Version}", name, root=root).stdout.replace(
        "install ok installed ", ""
    )


def content(name, root="/"):
    return Path(root, "usr/share", name).read_text()


class Lock:
    """Another process that has one of apt's locks."""

    def __init__(self, path, seconds):
        held = "import fcntl,sys,time;f=open(sys.argv[1],'a');fcntl.lockf(f,fcntl.LOCK_EX);print(1,flush=True);time.sleep(float(sys.argv[2]))"
        self.process = subprocess.Popen([sys.executable, "-c", held, path, str(seconds)], stdout=subprocess.PIPE)
        self.process.stdout.readline()

    def free(self):
        self.process.kill()
        self.process.wait()
        self.process.stdout.close()


class Test(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.addCleanup(self.clean)
        self.clean()
        os.makedirs(os.path.dirname(KIT), exist_ok=True)
        text = (HERE.parent.parent / "server/src/updates/triple-c-update").read_text()
        for old, new in {
            'BOOT_ID = PROC + "/sys/kernel/random/boot_id"': f'BOOT_ID = "{BOOT}"',
            "PAUSE = 1.0": "PAUSE = 0.1",
            "FREE_MIB = 2048": "FREE_MIB = 10",
            "START_SECONDS = 20": "START_SECONDS = 5",
            # Seen from here, the workspace is a directory.
            'r"/var/(lib/dpkg/lock': 'r"(?:/ws)?/var/(lib/dpkg/lock',
        }.items():
            assert old in text, old
            text = text.replace(old, new)
        Path(KIT).write_text(text)
        for name, program in {"docker": DOCKER, "systemd-run": SYSTEMD_RUN, "systemctl": SYSTEMCTL}.items():
            Path("/usr/local/bin", name).write_text(program)
            Path("/usr/local/bin", name).chmod(0o755)
        self.start()
        for root in ("/", "/ws"):
            for name in ("aa", "docker.io", "containerd"):
                make(name, "1", root)
                make(name, "2", root)
            put("aa", "1", root)
        put("containerd", "1")
        put("docker.io", "1")
        index()
        index("/ws")

    def clean(self):
        # This container's own, also what a test that failed has left waiting.
        self.cut()
        for root in ("/", "/ws"):
            names = sh("dpkg-query", "-W", "-f", "${Package} ${Maintainer}\n", root=root).stdout
            ours = [line.split()[0] for line in names.splitlines() if line.endswith(" nobody")]
            if ours:
                sh("dpkg", "--purge", "--force-all", *ours, root=root)
            for path in ("repo", "var/lib/triple-c-update", "var/lib/apt/lists"):
                shutil.rmtree(Path(root, path), ignore_errors=True)
            os.makedirs(Path(root, "var/lib/apt/lists/partial"))
        for path in ("/etc/no-docker", "/etc/no-workspace", "/etc/no-units", "/etc/go-on", "/ws/etc/go-on", "/etc/go", "/ws/etc/go", "/etc/after-cut", "/run/reboot-required", "/tmp/systemctl", str(REPAIR)):
            if os.path.lexists(path):
                os.remove(path)

    # What the service does

    def start(self):
        """The VM starts."""
        BOOT.write_text(str(uuid.uuid4()) + "\n")
        if REPAIR.exists():
            self.repair = subprocess.Popen([sys.executable, "-I", KIT, "_repair"], start_new_session=True)
            self.addCleanup(self.repair.wait)

    def kit(self, *arguments):
        done = sh(sys.executable, "-I", KIT, *arguments, timeout=LONG)
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        self.assertEqual(done.stdout.count("\n"), 1)
        return json.loads(done.stdout)

    def run_kit(self, seconds=LONG, identity=None):
        identity = identity or str(uuid.uuid4())
        now = self.kit("state")
        self.kit("run", identity, now["boot"], str(now["clock"] + seconds))
        return identity

    def until(self, *steps, seconds=LONG):
        end = time.monotonic() + seconds
        while (said := self.kit("state"))["run"]["step"] not in steps:
            self.assertLess(time.monotonic(), end, f"{said}\n{self.log()}")
            time.sleep(0.1)
        return said["run"]

    def update(self):
        self.run_kit()
        run = self.until("ended", "cancelled", "restarting")
        if run["step"] == "restarting":
            self.start()
            run = self.until("ended")
        return run["result"]

    def log(self):
        path = Path("/var/log/triple-c-update.log")
        return path.read_text(errors="replace")[-5000:] if path.exists() else "no log"

    def cut(self):
        """The power fails."""
        subprocess.run(["pkill", "-9", "-f", "triple-c-update _"])
        subprocess.run(["pkill", "-9", "apt-get"])
        subprocess.run(["pkill", "-9", "dpkg"])
        end = time.monotonic() + LONG
        # One that waits for the disk ends late.
        while subprocess.run(["pgrep", "dpkg|apt-get"], stdout=subprocess.DEVNULL).returncode == 0:
            self.assertLess(time.monotonic(), end)
            time.sleep(0.1)

    # An update

    def test_both_are_updated_and_docker_comes_last(self):
        make("zz", "1")
        make("zz", "2")
        index()
        put("zz", "1")
        self.assertEqual(self.kit("check")["vm"]["waiting"], 0)  # no lists yet
        self.prepared()
        said = self.kit("check")
        self.assertEqual((said["vm"]["waiting"], said["workspace"]["waiting"]), (4, 1))
        self.assertIsNone(said["prepare_failed"])
        self.assertIsNotNone(said["prepared_at"])
        self.assertEqual(version("aa"), "1")
        self.assertEqual(self.update(), "ok")
        for name, root in (("aa", "/"), ("docker.io", "/"), ("containerd", "/"), ("aa", "/ws")):
            self.assertEqual((version(name, root), content(name, root)), ("2", "2"))
        unpacked = re.findall(r"^Unpacking (\S+)", self.log(), re.M)
        self.assertEqual(sorted(unpacked[:3]), ["aa", "aa", "zz"])
        self.assertEqual(sorted(unpacked[3:]), ["containerd", "docker.io"])
        self.assertFalse(REPAIR.is_symlink())
        self.assertEqual([p.name for p in (STATE / "archives").glob("*.deb")], [])

    def test_nothing_waits(self):
        self.assertEqual(self.update(), "ok")
        Path("/tmp/systemctl").unlink(missing_ok=True)
        self.assertEqual(self.update(), "ok")
        self.assertNotIn("reboot", Path("/tmp/systemctl").read_text() if Path("/tmp/systemctl").exists() else "")

    def test_a_package_stays_automatic_or_manual_and_none_is_removed(self):
        sh("apt-mark", "auto", "aa")
        make("bb", "1")
        make("bb", "2", fields="Conflicts: aa\n")
        index()
        put("bb", "1")
        self.assertEqual(self.update(), "ok")
        self.assertEqual((version("bb"), version("aa")), ("1", "2"))
        self.assertIn("aa", sh("apt-mark", "showauto").stdout.split())
        self.assertEqual(self.kit("check")["vm"]["kept_back"], 1)

    def test_a_package_on_hold_stays(self):
        sh("apt-mark", "hold", "aa")
        self.addCleanup(sh, "apt-mark", "unhold", "aa")
        self.assertEqual(self.update(), "ok")
        self.assertEqual(content("aa"), "1")
        said = self.kit("check", "--need", "aa=2")
        # `ok`, and the service has to look at these two if all updates are needed.
        self.assertEqual((said["vm"]["held"], said["vm"]["kept_back"], said["vm"]["waiting"]), (1, 1, 0))
        self.assertEqual(said["needs"], [{"name": "aa", "is": "held"}])

    def test_nobody_is_asked_and_a_changed_configuration_is_kept(self):
        for root in ("/", "/ws"):
            for number in "12":
                scripts = {"postinst": "if read -r answer; then exit 9; fi\n"}
                make("conf", number, root, files={"/etc/conf-of-it": number}, scripts=scripts)
            index(root)
            put("conf", "1", root)
            Path(root, "etc/conf-of-it").write_text("mine")
        self.assertEqual(self.update(), "ok")
        for root in ("/", "/ws"):
            self.assertEqual(version("conf", root), "2")
            self.assertEqual(Path(root, "etc/conf-of-it").read_text(), "mine")

    def test_what_is_needed(self):
        self.prepared("--need", "aa=2")
        needs = [part for need in ("aa=2", "aa=1", "aa", "aa=3", "nothing=1") for part in ("--need", need)]
        self.assertEqual([n["is"] for n in self.kit("check", *needs)["needs"]], ["old", "met", "old", "not_offered", "absent"])
        put("aa", "2")
        # The workspace has the old one still.
        self.assertEqual(self.kit("check", "--need", "aa=2")["needs"][0]["is"], "old")
        put("aa", "2", "/ws")
        self.assertEqual(self.kit("check", "--need", "aa=2", "--need", "aa")["needs"][1]["is"], "met")

    def test_without_docker_the_vm_is_updated_and_the_rest_is_not_known(self):
        Path("/etc/no-docker").touch()
        self.assertIsNone(self.kit("check")["workspace"])
        self.assertEqual(self.update(), "workspace")
        self.assertIsNone(self.kit("state")["run"]["stayed"])
        self.assertEqual((version("aa"), version("aa", "/ws")), ("2", "1"))
        os.remove("/etc/no-docker")
        self.assertEqual(self.update(), "ok")
        self.assertEqual(version("aa", "/ws"), "2")

    def test_a_vm_that_has_no_workspace(self):
        Path("/etc/no-workspace").touch()
        self.assertEqual(self.update(), "ok")
        self.assertEqual((version("aa"), self.kit("state")["run"]["stayed"]), ("2", 0))

    # Locks, and calling off

    def test_it_waits_for_each_lock(self):
        paths = ["/var/lib/dpkg/lock-frontend", "/var/lib/dpkg/lock", "/var/lib/apt/lists/lock", "/var/cache/apt/archives/lock"]
        for path in [*paths, "/ws/var/lib/dpkg/lock-frontend", "/ws/var/lib/dpkg/lock", "/ws/var/lib/apt/lists/lock"]:
            with self.subTest(path):
                self.clean()
                self.setUp()
                lock = Lock(path, 5)
                try:
                    self.assertEqual(self.update(), "ok")
                finally:
                    lock.free()
                self.assertEqual((version("aa"), version("aa", "/ws")), ("2", "2"))

    def test_a_lock_in_the_workspace_does_not_stop_the_vm(self):
        for path in ("lib/apt/lists/lock", "lib/dpkg/lock-frontend"):
            with self.subTest(path):
                self.clean()
                self.setUp()
                text = Path(KIT).read_text()
                half = "clock() + (end - clock()) / 2)"
                self.assertIn(half, text)
                # A smaller part than half of the time, which is long here.
                text = text.replace(half, half.replace("/ 2", "/ 20"))
                Path(KIT).write_text(text.replace("WORKSPACE_LOCK_SECONDS = 120", "WORKSPACE_LOCK_SECONDS = 5"))
                lock = Lock("/ws/var/" + path, 600)
                try:
                    # That part of it is waited for the workspace. The rest is for the VM.
                    self.run_kit()
                    run = self.until("ended", "restarting", "cancelled", seconds=2 * LONG)
                finally:
                    lock.free()
                self.assertEqual((run["result"], version("aa"), version("aa", "/ws")), ("locked", "2", "1"))

    def test_old_kernels_go(self):
        # Nobody needs any of these. apt keeps the newest kernels all the same, which it
        # tells apart by their versions.
        kernels = [(f"linux-{part}-7.0.0-{n}-generic", str(n)) for n in range(5, 11) for part in ("image", "modules")]
        others = [("linux-base-x", "1"), ("other", "1")]
        for name, number in kernels + others:
            make(name, number)
        index()
        for name, number in kernels + others:
            put(name, number)
        sh("apt-mark", "auto", *(name for name, _ in kernels + others))
        self.assertEqual(self.update(), "ok")
        there = [name for name, number in kernels + others if version(name) == number]
        for gone in ("image-7.0.0-5", "modules-7.0.0-5", "image-7.0.0-6"):
            self.assertNotIn(f"linux-{gone}-generic", there)
        for kept in ("linux-image-7.0.0-10-generic", "linux-modules-7.0.0-10-generic", "linux-base-x", "other"):
            self.assertIn(kept, there)

    def test_it_begins_in_time_or_never(self):
        lock = Lock("/var/lib/dpkg/lock-frontend", 600)
        self.addCleanup(lock.free)
        self.run_kit(seconds=6)
        self.assertIn(self.until("cancelled", "ended")["result"], (None, "locked"))
        lock.free()
        time.sleep(3)
        self.assertEqual((version("aa"), version("aa", "/ws")), ("1", "1"))

    def test_called_off(self):
        lock = Lock("/var/lib/dpkg/lock-frontend", 600)
        self.addCleanup(lock.free)
        identity = self.run_kit()
        self.assertEqual(self.kit("cancel", identity)["run"]["step"], "cancelled")
        lock.free()
        time.sleep(3)
        self.assertEqual(version("aa"), "1")
        self.assertEqual(self.kit("state")["run"]["step"], "cancelled")

    def test_called_off_after_it_has_begun(self):
        make("aa", "2", scripts={"preinst": f"touch /tmp/begun; {GATE}"})
        index()
        Path("/tmp/begun").unlink(missing_ok=True)
        identity = self.run_kit()
        self.wait_for(Path("/tmp/begun"))
        self.assertEqual(self.kit("cancel", identity)["run"]["step"], "installing")
        Path("/etc/go").touch()
        self.until("ended", "restarting")
        self.assertEqual(version("aa"), "2")

    # Repairing

    def test_a_half_installed_package_is_not_ok(self):
        for root in ("/", "/ws"):
            put("aa", "2", root)
            status = Path(root, "var/lib/dpkg/status")
            text = re.sub(r"(Package: aa\nStatus: ).*", r"\1install reinstreq half-installed", status.read_text())
            status.write_text(text)
            Path(root, "usr/share/aa").unlink()
        self.assertEqual(self.update(), "ok")
        for root in ("/", "/ws"):
            self.assertEqual((version("aa", root), content("aa", root)), ("2", "2"))
            self.assertEqual(sh("dpkg", "--audit", root=root).stdout, "")

    def test_a_package_that_refuses_is_not_ok(self):
        for root in ("/", "/ws"):
            with self.subTest(root):
                self.clean()
                self.setUp()
                make("aa", "2", root, scripts={"preinst": "exit 1\n"})
                index(root)
                self.run_kit()
                run = self.until("ended", "restarting")
                self.assertEqual((run["result"], run["stayed"]), ("dpkg", 1))
                self.assertEqual(version("aa", root), "1")
                # It harms no other package, and Docker least of all.
                for name in ("containerd", "docker.io"):
                    self.assertEqual((version(name), content(name)), ("2", "2"))
                self.assertEqual(version("aa", "/ws" if root == "/" else "/"), "2")
                for one in ("/", "/ws"):
                    self.assertEqual(sh("dpkg", "--audit", root=one).stdout, "")

    def test_a_package_that_was_not_downloaded_is_not_ok(self):
        self.prepared()
        next((STATE / "archives").glob("aa_*")).unlink()
        Path("/repo/aa_2_all.deb").unlink()
        self.run_kit()
        run = self.until("ended", "restarting")
        self.assertEqual((run["result"], run["stayed"], version("aa")), ("source", 1, "1"))
        self.assertEqual(version("docker.io"), "2")

    def test_a_package_that_cannot_be_installed_is_told(self):
        make("aa", "2", scripts={"postinst": "exit 1\n"})
        index()
        self.run_kit()
        self.assertEqual(self.until("ended", "restarting")["result"], "dpkg")
        # Nothing was cut off, so there is nothing to repair.
        self.assertFalse(REPAIR.is_symlink())

    def cut_at(self, name, moment, order=()):
        """Cuts the power in a script of this package, and starts the VM again without
        Docker, a network, sources or lists."""
        make(name, "2", fields=dict(order).get(name, ""), scripts={moment: "test -e /etc/after-cut || { touch /tmp/now; sleep 600; }\n"})
        index()
        for path in ("/tmp/now", "/etc/after-cut"):
            Path(path).unlink(missing_ok=True)
        self.run_kit()
        self.wait_for(Path("/tmp/now"))
        self.cut()
        Path("/etc/after-cut").touch()
        self.addCleanup(Path("/etc/no-docker").touch)
        Path("/etc/no-docker").touch()
        Path("/etc/apt/sources.list.d/repo.list").unlink()
        shutil.rmtree("/var/lib/apt/lists")
        shutil.rmtree("/repo")
        self.start()
        run = self.until("ended", "restarting")
        self.assertEqual((run["result"], run["repairs"]), ("cut_off", 1))

    def test_it_repairs_itself_without_docker(self):
        for name in ("aa", "containerd", "docker.io"):
            for moment in ("preinst", "postinst"):
                with self.subTest(f"{name} {moment}"):
                    self.clean()
                    self.setUp()
                    self.cut_at(name, moment)
                    self.assertEqual([version(n) for n in ("aa", "containerd", "docker.io")], ["2"] * 3)
                    self.assertEqual(sh("dpkg", "--audit").stdout, "")
                    self.assertFalse(REPAIR.is_symlink())

    def test_the_repair_finds_the_order(self):
        make("left", "1")
        shutil.copy("/repo/left_1_all.deb", "/tmp")
        make("zlib9", "1")
        make("zlib9", "2")
        make("app", "1")
        needs = "Pre-Depends: zlib9 (>= 2)\n"
        make("app", "2", fields=needs)
        index()
        put("zlib9", "1")
        put("app", "1")
        original = self.start

        def start():
            # Unpacked only, and none of the update's files.
            sh("dpkg", "--unpack", "/tmp/left_1_all.deb")
            original()

        self.start = start
        self.cut_at("aa", "preinst")
        self.assertEqual((version("app"), version("zlib9"), version("left")), ("2", "2", "1"))

    def test_the_repair_installs_nothing_older(self):
        make("late", "1")
        make("late", "2")
        index()
        put("late", "1")
        make("late", "3")
        newer = Path("/repo/late_3_all.deb").read_bytes()
        Path("/repo/late_3_all.deb").unlink()
        original = self.start

        def start():
            Path("/tmp/late_3_all.deb").write_bytes(newer)
            sh("dpkg", "--force-all", "-i", "/tmp/late_3_all.deb")
            original()

        self.start = start
        self.cut_at("aa", "preinst")
        self.assertEqual(version("late"), "3")

    def test_a_kit_that_was_killed_alone(self):
        make("aa", "2", scripts={"preinst": "test -e /etc/after-cut || { touch /tmp/now; sleep 600; }\n"})
        index()
        Path("/tmp/now").unlink(missing_ok=True)
        self.run_kit()
        self.wait_for(Path("/tmp/now"))
        Path("/etc/after-cut").touch()
        self.cut()
        self.assertEqual(self.until("ended", "restarting")["result"], "cut_off")
        self.assertEqual(version("aa"), "2")

    def interrupt(self, root):
        """What a cut leaves while dpkg notes something down: then apt does nothing."""
        Path(root, "var/lib/dpkg/updates/0001").touch()
        self.assertIn("dpkg was interrupted", sh("apt-get", "--download-only", "upgrade", root=root).stderr)

    def prepared(self, *needs):
        self.kit("prepare", *needs)
        end = time.monotonic() + LONG
        while (said := self.kit("state"))["preparing"]:
            self.assertLess(time.monotonic(), end)
            time.sleep(0.1)
        return said["prepare_failed"]

    def test_dpkg_was_interrupted(self):
        for root in ("/", "/ws"):
            with self.subTest(root):
                self.clean()
                self.setUp()
                make("half", "1", root, scripts={"postinst": f"touch /etc/go-on; {GATE}"})
                sh("dpkg", "--unpack", "/repo/half_1_all.deb", root=root)
                self.interrupt(root)
                self.assertEqual(self.prepared(), "interrupted")
                # No script of a package ran while people work.
                self.assertFalse(Path(root, "etc/go-on").exists())
                identity = self.run_kit()
                self.wait_for(Path(root, "etc/go-on"))
                self.assertEqual(self.kit("cancel", identity)["run"]["step"], "installing")
                Path(root, "etc/go").touch()
                self.assertEqual(self.until("ended", "restarting")["result"], "ok")
                self.assertEqual((version("aa", root), version("half", root)), ("2", "1"))

    def wait_for(self, path):
        end = time.monotonic() + LONG
        while not path.exists():
            self.assertLess(time.monotonic(), end, self.log())
            time.sleep(0.05)

    def test_it_is_not_cut_off_while_the_workspace_still_installs(self):
        for is_switched_off in (False, True):
            with self.subTest(is_switched_off=is_switched_off):
                self.clean()
                self.setUp()
                make("aa", "2", "/ws", scripts={"preinst": f"touch /etc/go-on; test -e /etc/after-cut || {GATE}"})
                index("/ws")
                Path("/ws/etc/after-cut").unlink(missing_ok=True)
                self.run_kit()
                self.wait_for(Path("/ws/etc/go-on"))
                # Only the kit.
                subprocess.run(["pkill", "-9", "-f", "triple-c-update _"])
                self.assertEqual(self.kit("state")["run"]["step"], "installing")
                time.sleep(3)
                self.assertEqual(self.kit("state")["run"]["step"], "installing")
                self.assertEqual(version("aa", "/ws").split()[-1], "1")
                if is_switched_off:
                    self.cut()
                    Path("/ws/etc/after-cut").touch()
                    self.start()
                else:
                    Path("/ws/etc/go").touch()
                run = self.until("ended", "restarting")
                self.assertEqual(run["result"], "cut_off")
                if not is_switched_off:
                    self.assertEqual(version("aa", "/ws"), "2")
                # The service asks once more.
                self.assertEqual(self.update(), "ok")
                for root in ("/", "/ws"):
                    self.assertEqual((version("aa", root), content("aa", root)), ("2", "2"))
                    self.assertEqual(sh("dpkg", "--audit", root=root).stdout, "")

    def test_it_does_not_restart_while_apt_installs_for_somebody(self):
        for root in ("/", "/ws"):
            with self.subTest(root):
                self.clean()
                self.setUp()
                make("theirs", "1", root, scripts={"postinst": f"touch /etc/go-on; {GATE}"})
                index(root)
                sh("apt-get", "update", root=root)
                # It comes when ours has installed everything, and before the restart.
                Path("/run/reboot-required").touch()
                scripts = {"postinst": f"(while [ ! -e /etc/now ]; do sleep 0.05; done; sleep 0.1; exec {'' if root == '/' else 'chroot /ws '}apt-get -y install theirs) >/dev/null 2>&1 </dev/null &\n"}
                make("docker.io", "2", scripts=scripts)
                index()
                Path("/etc/now").unlink(missing_ok=True)
                Path("/tmp/systemctl").unlink(missing_ok=True)
                text = Path(KIT).read_text()
                before = "    restarts = may_restart and"
                self.assertIn(before, text)
                begun = Path(root, "etc/go-on")
                lets = f"    open('/etc/now', 'w').close()\n    while not os.path.exists('{begun}'): time.sleep(0.05)\n"
                Path(KIT).write_text(text.replace(before, lets + before))
                self.run_kit()
                self.assertEqual(self.until("restarting")["result"], "ok")
                self.wait_for(begun)
                self.assertNotEqual(version("theirs", root), "1")
                asked = lambda: Path("/tmp/systemctl").read_text() if Path("/tmp/systemctl").exists() else ""  # noqa: E731
                # It looks each second whether they are done.
                time.sleep(3)
                self.assertNotIn("reboot", asked())
                Path(root, "etc/go").touch()
                end = time.monotonic() + LONG
                while "reboot" not in asked():
                    self.assertLess(time.monotonic(), end)
                    time.sleep(0.05)
                self.assertEqual(version("theirs", root), "1")

    def test_what_apt_refuses_is_not_the_network(self):
        make("needy", "1", fields="Depends: nobody-has-it\n")
        index()
        put("needy", "1")
        self.assertEqual(self.prepared(), "dpkg")

    def test_what_changed_since_the_start(self):
        # The program that always looks old is this test's python, copied and deleted.
        shutil.copy(os.path.realpath(sys.executable), "/usr/bin/looks-old")
        old = subprocess.Popen(["/usr/bin/looks-old", "-c", "import time; time.sleep(600)"])
        self.addCleanup(old.wait)
        self.addCleanup(old.kill)
        time.sleep(0.5)
        os.remove("/usr/bin/looks-old")
        # The VM started just now, and after everything that was installed.
        time.sleep(1.1)
        text = Path(KIT).read_text()
        clock = "    return time.clock_gettime(time.CLOCK_BOOTTIME)\n"
        self.assertIn(clock, text)
        Path(KIT).write_text(text.replace(clock, f"    return time.time() - {time.time()}\n"))
        time.sleep(1.1)
        for root in ("/", "/ws"):
            before = Path(root, "var/lib/dpkg/status").stat().st_mtime
            self.assertEqual(sh("dpkg", "--configure", "-a", root=root).returncode, 0)
            self.assertGreater(Path(root, "var/lib/dpkg/status").stat().st_mtime, before)
        said = self.kit("check")
        self.assertEqual((said["old_runs"], said["still_old"]), (False, True))
        for root in ("/", "/ws"):
            put("aa", "2", root)
            self.assertEqual(self.kit("check")["old_runs"], True)
            for path in Path(root, "var/lib/dpkg/info").glob("aa.*"):
                os.utime(path, (1, 1))
            self.assertEqual(self.kit("check")["old_runs"], False)

    # Sources

    def test_without_a_network_nothing_is_changed(self):
        for root in ("/", "/ws"):
            Path(root, "etc/apt/sources.list.d/repo.list").write_text("deb [trusted=yes] http://127.0.0.1:9/ ./\n")
        self.assertEqual(self.update(), "no_network")
        self.assertEqual(self.kit("state")["run"]["step"], "ended")
        self.assertFalse(REPAIR.is_symlink())

    def test_a_broken_source_does_not_stop_the_rest(self):
        Path("/etc/apt/sources.list.d/bad.list").write_text("deb [trusted=yes] http://127.0.0.1:9/ ./\n")
        self.addCleanup(os.remove, "/etc/apt/sources.list.d/bad.list")
        self.assertEqual(self.update(), "source")
        self.assertEqual(version("aa"), "2")
        # What that one has is in no plan, so it never becomes `ok` by asking again.
        self.assertEqual(self.update(), "source")
        self.assertIsNone(self.kit("check")["vm"]["lists_at"])

    def test_security_is_counted(self):
        release = Path("/repo/Release")
        release.write_text("Suite: x-security\nOrigin: Test\nLabel: Test\n" + release.read_text())
        self.prepared()
        self.assertEqual(self.kit("check")["vm"]["security"], 3)


def main():
    if sys.argv[1:2] != ["--part"]:
        return unittest.main(verbosity=2)
    # `--part 2 4`: every fourth test, from the second one on. Together the parts are all.
    part, parts = int(sys.argv[2]), int(sys.argv[3])
    assert 1 <= part <= parts
    names = unittest.TestLoader().getTestCaseNames(Test)[part - 1 :: parts]
    done = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(map(Test, names)))
    sys.exit(not (names and done.wasSuccessful()))


if __name__ == "__main__":
    main()
