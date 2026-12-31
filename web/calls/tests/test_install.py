"""Tests of the installer of the sound programs, with stand-ins for `apt-get`, `dpkg` and `df`.

It writes into /etc, /run and /usr as root, so it runs only in a container of its own, which
run.sh makes.
"""

import fcntl
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import time
import unittest
from pathlib import Path

SCRIPT = (Path(__file__).resolve().parents[2] / "server/src/calls/install.sh").read_text()
# Longer than anything takes, unless it hangs, also on a slow and busy machine.
HANGS = 60

BIN = Path("/try/bin")
# What the stand-ins do, and what they were asked for.
HOW = Path("/try/how")
CALLS = Path("/try/calls")
PROGRAMS = [Path("/usr/bin", name) for name in ("pulseaudio", "pacat", "parec", "pactl")]
PLUGIN = Path("/usr/lib/x86_64-linux-gnu/alsa-lib/libasound_module_pcm_pulse.so")
FOLDER = Path("/run/triple-c-voice")
STATE = Path("/run/triple-c-voice-install")
CACHE = Path("/var/cache/triple-c-voice")
ALSA = Path("/etc/alsa/conf.d/99-triple-c-voice.conf")
PULSE = Path("/etc/pulse/client.conf.d/99-triple-c-voice.conf")
THEIRS = [Path("/etc/asound.conf"), Path("/home/claude/.asoundrc"), Path("/home/claude/.config/alsa/asoundrc")]

STAND_IN = f"""#!{sys.executable} -I
import json, os, pathlib, sys, time
me, how = os.path.basename(sys.argv[0]), json.loads(pathlib.Path("{HOW}").read_text())
step = "simulate" if "--simulate" in sys.argv else "download" if "--download-only" in sys.argv else sys.argv[-1] if sys.argv[-1] in ("update", "--audit") else "install"
with open("{CALLS}", "a") as file:
    file.write(json.dumps([me, step, sys.argv[1:], os.getpid()]) + "\\n")
if me == "df":
    print("Filesystem 1024-blocks Used Available Capacity Mounted on")
    print("overlay 9 9", how.get("free", 9 << 20), "1% /")
elif me == "setpriv":
    # Where ALSA leads the user of the system: there is none here.
    print(how.get("goes", "here") or "", end="")
    sys.exit(how.get("goes") is None and "goes" in how)
elif me == "dpkg":
    print("libsomething\\n" if step == "--audit" and how.get("audit") else "", end="")
else:
    while os.path.exists("/try/hold-" + step):
        time.sleep(0.02)
    if step in how:
        print(how[step])
        sys.exit(100)
    if step == "install" and "nothing" not in how:
        for one in {[str(one) for one in [*PROGRAMS, PLUGIN]]}:
            os.makedirs(os.path.dirname(one), exist_ok=True)
            pathlib.Path(one).write_text("")
            os.chmod(one, 0o755)
"""


def run(what, code=0):
    command = ["sh", "-c", SCRIPT, "triple-c-calls", what, SCRIPT]
    env = {"PATH": f"{BIN}:/usr/sbin:/usr/bin:/sbin:/bin"}
    done = subprocess.run(command, env=env, capture_output=True, text=True, timeout=HANGS)
    assert (done.returncode, done.stderr) == (code, ""), done
    return done.stdout.splitlines()


def ends():
    """How it is once nobody sees to it any more."""
    end = time.monotonic() + HANGS
    while (said := run("look"))[0] == "state installing":
        assert time.monotonic() < end
        time.sleep(0.05)
    return said


def calls(name="apt-get"):
    lines = CALLS.read_text().splitlines() if CALLS.exists() else []
    return [one[1:] for one in map(json.loads, lines) if one[0] == name]


def is_done():
    about = FOLDER.lstat()
    assert stat.S_ISDIR(about.st_mode) and stat.S_IMODE(about.st_mode) == 0o700, about
    assert (FOLDER.owner(), ALSA.owner(), PULSE.owner()) == ("claude", "root", "root")
    assert 'pcm.!default { type pulse server "unix:/run/triple-c-voice/native" }' in ALSA.read_text()
    assert "autospawn = no" in PULSE.read_text()
    assert not CACHE.exists()
    # Neither a half one nor what was in the way.
    assert [one.name for one in ALSA.parent.iterdir()] == [ALSA.name]


class Installing(unittest.TestCase):
    def setUp(self):
        for one in (Path("/try"), *PROGRAMS, PLUGIN, FOLDER, STATE, CACHE, ALSA, PULSE, *THEIRS):
            if one.is_dir() and not one.is_symlink():
                shutil.rmtree(one)
            else:
                one.unlink(missing_ok=True)
        BIN.mkdir(parents=True)
        self.how()
        for name in ("apt-get", "dpkg", "df", "setpriv"):
            (BIN / name).write_text(STAND_IN)
            (BIN / name).chmod(0o755)

    def how(self, **how):
        HOW.write_text(json.dumps(how))

    def test_it_installs_what_is_missing(self):
        self.assertEqual(run("look"), ["state none"])
        self.assertEqual(run("open"), ["state installing"])
        self.assertEqual(ends(), ["state ready"])
        is_done()
        self.assertEqual([one[0] for one in calls()], ["update", "download", "install"])
        for _, arguments, _ in calls():
            # Nothing of the user's own lists and packages is touched, and others are waited for.
            self.assertIn(f"Dir::State::lists={CACHE}/lists", arguments)
            self.assertIn(f"Dir::Cache::archives={CACHE}/archives", arguments)
            self.assertIn("DPkg::Lock::Timeout=180", arguments)
            self.assertIn("--no-remove", arguments)
            self.assertIn("APT::Get::AutomaticRemove=false", arguments)
        self.assertEqual(calls()[-1][1][-3:], ["pulseaudio", "pulseaudio-utils", "libasound2-plugins"])

    def test_it_does_nothing_if_all_is_there(self):
        run("open")
        ends()
        before = {one: one.stat().st_mtime_ns for one in (ALSA, PULSE, FOLDER)}
        count = len(calls())
        self.assertEqual(run("open"), ["state ready"])
        self.assertEqual(before, {one: one.stat().st_mtime_ns for one in before})
        self.assertEqual(len(calls()), count)

    def test_it_puts_only_its_files_there_if_the_programs_are(self):
        for one in (*PROGRAMS, PLUGIN):
            one.parent.mkdir(parents=True, exist_ok=True)
            one.touch(0o755)
        self.assertEqual(run("look"), ["state none"])
        self.assertEqual(run("open"), ["state ready"])
        is_done()
        # As after a restart.
        shutil.rmtree(FOLDER)
        shutil.rmtree(STATE)
        self.assertEqual(run("open"), ["state ready"])
        is_done()
        self.assertEqual(calls(), [])

    def test_many_at_once_install_it_once(self):
        Path("/try/hold-update").touch()
        command = ["sh", "-c", SCRIPT, "triple-c-calls", "open", SCRIPT]
        env = {"PATH": f"{BIN}:/usr/sbin:/usr/bin:/sbin:/bin"}
        all_ = [subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True) for _ in range(8)]
        for one in all_:
            self.assertEqual((one.communicate(timeout=HANGS)[0], one.returncode), ("state installing\n", 0))
        self.assertEqual(run("look"), ["state installing"])
        Path("/try/hold-update").unlink()
        self.assertEqual(ends(), ["state ready"])
        self.assertEqual([one[0] for one in calls()], ["update", "download", "install"])

    def test_each_failure_has_its_word_and_the_next_try_can_work(self):
        # As apt-get says it.
        locked = "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4 (apt-get)"
        for word, how in (
            ("reach", {"download": "E: Unable to locate package pulseaudio"}),
            ("reach", {"download": "E: Failed to fetch http://192.0.2.1/a.deb  Could not connect"}),
            ("reach", {"download": "E: Package 'pulseaudio' has no installation candidate"}),
            ("lock", {"install": locked}),
            ("space", {"free": 400_000}),
            ("space", {"download": "E: You don't have enough free space in /var/cache/."}),
            ("space", {"install": "dpkg: error: failed to write (No space left on device)"}),
            ("failed", {"install": "E: Sub-process /usr/bin/dpkg returned an error code (1)"}),
        ):
            with self.subTest(how=how):
                self.setUp()
                self.how(**how)
                self.assertEqual(run("open"), ["state installing"])
                self.assertEqual(ends(), [f"state failed {word}"])
                self.assertFalse(CACHE.exists())
                self.assertFalse(ALSA.exists())
                self.how()
                self.assertEqual(run("open"), ["state installing"])
                self.assertEqual(ends(), ["state ready"])
                is_done()

    def test_packages_of_the_user_stay_and_are_named_if_they_are_in_the_way(self):
        # As apt-get 3 says it.
        wants = "The following packages will be REMOVED:\n  pipewire-alsa\nE: Packages need to be removed but remove is disabled."
        many = [f"a-{n}" for n in range(14)]
        for goes in (["pipewire-audio", "pipewire-alsa"], many):
            with self.subTest(goes=goes):
                self.setUp()
                said = "\n".join(f"Remv {one} [1.2-3] [other:amd64 ]" for one in goes)
                self.how(download=wants, simulate=f"NOTE: This is only a simulation!\n{said}\nInst pulseaudio (17.0)")
                run("open")
                self.assertEqual(ends(), ["state failed remove", *(f"package {one}" for one in goes[:10])])
                self.assertEqual([one[0] for one in calls()], ["update", "download", "simulate"])
                self.assertFalse(CACHE.exists() or ALSA.exists() or PULSE.exists())

    def test_it_says_if_the_sound_would_go_somewhere_else(self):
        run("open")
        self.assertEqual(ends(), ["state ready"])
        self.how(goes="pulse\n")
        self.assertEqual(run("look"), ["state elsewhere", "goes pulse"])
        self.assertEqual(run("open"), ["state elsewhere", "goes pulse"])
        # What a file of somebody's says is no line of ours.
        self.how(goes="x y\u00e9;" + "z" * 100 + "\nstate ready\n")
        self.assertEqual(run("look"), ["state elsewhere", "goes xy" + "z" * 28])
        # Nobody knows: that is no reason not to try.
        self.how(goes=None)
        self.assertEqual(run("look"), ["state ready"])

    def test_open_always_says_how_it_is(self):
        STATE.write_text("in the way")
        self.assertEqual(run("open", 3), ["state failed failed"])
        STATE.unlink()
        STATE.mkdir()
        with open(STATE / "lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertEqual(run("open", 4), ["state failed lock"])

    def test_nobody_else_can_hold_its_lock(self):
        run("open")
        ends()
        self.assertEqual(stat.S_IMODE(STATE.stat().st_mode), 0o700)

    def test_it_is_not_ready_if_nothing_came_of_it(self):
        self.how(nothing=True)
        run("open")
        self.assertEqual(ends(), ["state failed failed"])

    def test_a_repository_of_the_users_that_fails_does_not_matter(self):
        self.how(update="E: The repository 'http://192.0.2.1 stable Release' does not have a Release file.")
        run("open")
        self.assertEqual(ends(), ["state ready"])

    def test_what_was_left_half_installed_is_finished_first(self):
        self.how(audit=True)
        run("open")
        self.assertEqual(ends(), ["state ready"])
        self.assertEqual([one[1] for one in calls("dpkg")], [["--audit"], ["--force-confold", "--configure", "-a"]])

    def test_a_worker_that_was_ended_is_no_installation(self):
        Path("/try/hold-download").touch()
        run("open")
        end = time.monotonic() + HANGS
        while len(calls()) < 2:
            self.assertLess(time.monotonic(), end)
            time.sleep(0.02)
        # `timeout`, whose child this is, has a group of its own. The worker's is that of its session.
        os.killpg(os.getsid(calls()[-1][2]), signal.SIGKILL)
        os.kill(calls()[-1][2], signal.SIGKILL)
        self.assertEqual(ends(), ["state failed failed"])
        Path("/try/hold-download").unlink()
        self.assertEqual(run("open"), ["state installing"])
        self.assertEqual(ends(), ["state ready"])
        is_done()

    def test_settings_of_others_stay_and_are_named(self):
        for one in (*THEIRS, PULSE):
            one.parent.mkdir(parents=True, exist_ok=True)
            one.write_text("theirs\n")
        run("open")
        self.assertEqual(ends(), ["state ready", *(f"own {one}" for one in THEIRS)])
        self.assertEqual({one.read_text() for one in (*THEIRS, PULSE)}, {"theirs\n"})

    def test_a_link_in_place_of_the_folder_goes_and_what_it_leads_to_stays(self):
        for number, (user, mode) in enumerate((("root", 0o755), ("claude", 0o700))):
            with self.subTest(user=user):
                self.setUp()
                other = Path(f"/try/other-{number}")
                other.mkdir()
                other.chmod(mode)
                shutil.chown(other, user)
                FOLDER.symlink_to(other)
                run("open")
                self.assertEqual(ends(), ["state ready"])
                is_done()
                self.assertFalse(FOLDER.is_symlink())
                self.assertEqual((other.owner(), stat.S_IMODE(other.stat().st_mode)), (user, mode))


if __name__ == "__main__":
    if os.environ.get("ONLY_IN_A_CONTAINER") != "1" or os.getuid() != 0:
        sys.exit("It changes the system it runs in: use run.sh.")
    unittest.main(verbosity=2)
