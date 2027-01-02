"""Tests of guest/triple-c-guest, without root, a VM or Docker.

Each test has a directory that stands for the machine's root, with a file as
its data disk. `mount` and `docker` are stand-ins that keep their state there;
`blkid`, `mkfs.ext4` and `fsck.ext4` are the real ones, given that file. All are
recorded, with their arguments and environment.
"""

import json
import os
import random
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

GUEST = Path(__file__).resolve().parent.parent / "guest" / "triple-c-guest"
SYSTEM = "11111111-2222-4333-8444-555555555555"
OTHER = "99999999-2222-4333-8444-555555555555"
FIRST = "not-a-real-token-not-a-real-token-not-a-rea"
SECOND = "another-fake-token-another-fake-token-anoth"
IMAGE = "registry.example/workspace:1"
DISK = "dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1"
UUID = "0a0a0a0a-0000-4000-8000-000000000001\n"
MIB = 1 << 20
KILLED = 99

# Runs the program with its paths below another root. With `die` it ends, as if
# killed, right before the n-th thing it does to a file or with a command.
DRIVER = r"""
import importlib.machinery, importlib.util, os, sys
program, root, die, wait, verb = sys.argv[1:]
loader = importlib.machinery.SourceFileLoader("guest", program)
sys.dont_write_bytecode = True
guest = importlib.util.module_from_spec(importlib.util.spec_from_loader("guest", loader))
loader.exec_module(guest)
for name, value in list(vars(guest).items()):
    if name.isupper() and isinstance(value, str) and value.startswith("/"):
        setattr(guest, name, root + value)
guest.FILE_SECONDS = guest.DISK_SECONDS = float(wait)
# What must be on the disk before something else happens.
trace = open(root + "/trace", "a", buffering=1)
def traced(name, real):
    def call(*arguments):
        if name == "fsync":
            shown = [os.readlink(f"/proc/self/fd/{arguments[0]}")]
        else:
            shown = map(str, arguments)
        trace.write(" ".join([name, *shown]).replace(root, "") + "\n")
        return real(*arguments)
    return call
# Only noted: a busy disk can take longer for it than a test may.
os.fsync = traced("fsync", lambda descriptor: None)
os.sync = traced("sync", lambda: None)
os.rename = traced("rename", os.rename)
os.chown = traced("chown", lambda path, uid, gid: None)
left = int(die)
EVENTS = {"open", "os.mkdir", "os.rename", "os.remove", "os.rmdir", "os.chmod",
          "shutil.rmtree", "subprocess.Popen"}
def hook(event, arguments):
    global left
    if left and event in EVENTS and (event == "subprocess.Popen" or root in str(arguments[0])):
        left -= 1
        if not left:
            os._exit(99)
if left:
    sys.addaudithook(hook)
sys.argv = ["triple-c-guest", verb]
sys.exit(guest.main())
"""

TOOL = r"""#!/usr/bin/python3 -I
import json, os, shutil, sys
name, args = os.path.basename(sys.argv[0]), sys.argv[1:]
root = os.path.dirname(os.path.dirname(os.path.abspath(sys.argv[0])))
with open(root + "/calls", "a") as log:
    log.write(json.dumps({"call": [name, *args], "env": dict(os.environ)}) + "\n")
half = os.environ.get("HALF") == name
def real():
    path = shutil.which(name, path="/usr/sbin:/sbin:/usr/bin:/bin")
    return os.spawnv(os.P_WAIT, path, [name, *args])
def option(key):
    return [b for a, b in zip(args, args[1:]) if a == key]
data = root + "/data"
if name in ("blkid", "fsck.ext4"):
    sys.exit(real())
if name == "mkfs.ext4":
    if half:
        with open(args[-1], "r+b") as disk:
            disk.seek(3 << 20)
            disk.write(b"half an inode table")
        sys.exit(137)
    code = real()
    files = os.path.realpath(args[-1]) + ".files"
    shutil.rmtree(files, ignore_errors=True)
    os.makedirs(files + "/lost+found")
    sys.exit(code)
if name == "mountpoint":
    sys.exit(0 if os.path.islink(data) else 32)
if name == "mount":
    if os.path.islink(args[-1]):
        sys.exit("mounted twice")
    os.rmdir(args[-1])
    os.symlink(os.path.realpath(args[-2]) + ".files", args[-1])
    sys.exit(0)
if name == "umount":
    os.remove(args[-1])
    os.mkdir(args[-1])
    sys.exit(0)
if name != "docker":
    sys.exit("no stand-in for " + name)
path = root + "/docker.json"
state = {"images": [], "containers": {}}
if os.path.exists(path):
    state = json.load(open(path))
def save():
    json.dump(state, open(path, "w"))
if args[:2] == ["container", "inspect"]:
    print(state.get("made from", ""))
    sys.exit(0 if args[-1] in state["containers"] else 1)
if args[:2] == ["image", "inspect"]:
    sys.exit(0 if args[-1] in state["images"] else 1)
if args[0] == "pull":
    if os.environ.get("NO_REGISTRY") or half:
        sys.exit(1)
    state["images"].append(args[-1])
    save()
elif args[0] == "ps":
    print("\n".join(state["containers"]))
elif args[0] == "start":
    state["containers"][args[-1]] = "running"
    save()
elif args[0] == "rm":
    if state["containers"].pop(args[-1], None) is None:
        sys.exit(1)
    save()
elif args[0] == "run":
    container = option("--name")[0]
    if container in state["containers"]:
        sys.exit("the name is taken")
    state["containers"][container] = "created"
    save()
    if "--rm" in args:
        mount = dict(part.split("=") for part in option("--mount")[0].split(","))
        home = mount["src"] + "/home"
        if os.path.exists(home):
            sys.exit("cp would copy into the folder")
        os.mkdir(home)
        open(home + "/.bashrc", "w").write("from the image")
        if half:
            sys.exit(137)
        open(home + "/.profile", "w").write("from the image")
        del state["containers"][container]
    else:
        if half:
            sys.exit(137)
        state["containers"][container] = "running"
        state["made from"] = args[-1]
    save()
else:
    sys.exit("no stand-in for docker " + args[0])
"""


class Machine:
    def __init__(self, root, mib=80):
        self.root = Path(root)
        self.output = ""
        tools = self.root / "bin"
        tools.mkdir()
        (tools / "tool").write_text(TOOL)
        (tools / "tool").chmod(0o755)
        names = "blkid mkfs.ext4 fsck.ext4 mountpoint mount umount docker"
        for name in names.split():
            (tools / name).symlink_to("tool")
        for directory in ("run/triple-c/enrol", "var/lib", "data", "sys/class/dmi/id"):
            (self.root / directory).mkdir(parents=True)
        (self.root / "sys/class/dmi/id/product_uuid").write_text(UUID)
        self.disk = self.root / DISK
        self.disk.parent.mkdir(parents=True)
        with open(self.disk, "wb") as disk:
            disk.truncate(mib * MIB)

    def run(self, verb, die=0, wait=0.3, **environment):
        path = f"{self.root}/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        command = [sys.executable, "-I", "-c", DRIVER, GUEST, self.root, str(die), str(wait), verb]
        done = subprocess.run(
            command, env={"PATH": path, **environment}, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=120)
        self.output += done.stdout
        assert "Traceback" not in done.stdout, done.stdout
        return done.returncode

    def file(self, token=FIRST, new=True, system=SYSTEM):
        return {
            "version": 1, "system": system, "token": token,
            "connector": {"url": "wss://service.example/connect", "ca": None,
                          "agent": "127.0.0.1:47900"},
            "workspace": {"image": IMAGE}, "data": {"new": new},
        }

    def deliver(self, *args, **kwargs):
        self.write_enrol(json.dumps(self.file(*args, **kwargs)))

    def write_enrol(self, text):
        # As the guest agent does: readable for everybody.
        path = self.root / "run/triple-c/enrol/enrol.json"
        path.write_text(text)
        path.chmod(0o666)

    def restart(self):
        """Tmpfs is empty, nothing is mounted, and no process is left."""
        shutil.rmtree(self.root / "run")
        (self.root / "run/triple-c/enrol").mkdir(parents=True)
        data = self.root / "data"
        if data.is_symlink():
            data.unlink()
            data.mkdir()

    def path(self, path):
        return self.root / path

    def read(self, path):
        path = self.root / path
        return path.read_text() if path.exists() else None

    def calls(self, name=None):
        log = self.root / "calls"
        lines = log.read_text().splitlines() if log.exists() else []
        calls = [json.loads(line)["call"] for line in lines]
        return [call for call in calls if name in (None, call[0])]

    def fingerprint(self):
        """Where the disk is not zero, and what is there."""
        with open(self.disk, "rb") as disk:
            blocks = enumerate(iter(lambda: disk.read(MIB), b""))
            return {number: block for number, block in blocks if block.strip(b"\0")}

    def become(self, *args, **kwargs):
        """A machine that works."""
        self.deliver(*args, **kwargs)
        for verb in ("enrol", "data", "up"):
            assert self.run(verb) == 0, self.output


class GuestTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="triple-c-guest-")
        self.addCleanup(directory.cleanup)
        self.scratch = Path(directory.name)

    def machine(self, **kwargs):
        return Machine(tempfile.mkdtemp(dir=self.scratch), **kwargs)

    def assert_private(self, path):
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600, path)

    # Enrolling

    def test_the_file_becomes_the_files_of_the_machine(self):
        machine = self.machine()
        machine.deliver()
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        self.assertEqual(json.loads(machine.read("var/lib/triple-c/config.json")),
                         machine.file()["connector"])
        self.assertEqual(json.loads(machine.read("var/lib/triple-c/workspace.json")),
                         {"system": SYSTEM, "image": IMAGE})
        self.assertEqual(machine.read("run/triple-c/token"), FIRST)
        self.assertEqual(machine.read("var/lib/triple-c/machine"), UUID)
        agent = machine.read("var/lib/triple-c/agent-token")
        self.assertGreaterEqual(len(agent), 32)
        self.assertEqual(machine.read("var/lib/triple-c-agent/token"), agent)
        self.assertIsNone(machine.read("run/triple-c/enrol/enrol.json"))
        for path in ("var/lib/triple-c/config.json", "var/lib/triple-c/workspace.json",
                     "var/lib/triple-c/agent-token", "var/lib/triple-c-agent/token",
                     "var/lib/triple-c/machine", "run/triple-c/token"):
            self.assert_private(machine.path(path))
        # Again, with nothing there.
        self.assertEqual(machine.run("enrol"), 0)

    def test_what_the_service_sends_to_ec2_is_taken(self):
        # As the service writes it: its tests compare it with this text.
        text = (GUEST.parent.parent / "tests" / "user-data").read_text()
        first, config = text.split("\n", 1)
        self.assertEqual(first, "#cloud-config")
        (file,) = json.loads(config)["write_files"]
        self.assertEqual(file["path"], "/run/triple-c/enrol/enrol.json")
        self.assertEqual((file["owner"], file["permissions"]), ("root:root", "0600"))
        machine = self.machine()
        machine.write_enrol(file["content"])
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        self.assertEqual(json.loads(machine.read("var/lib/triple-c/workspace.json")),
                         {"system": SYSTEM, "image": IMAGE})
        self.assertEqual(machine.read("run/triple-c/token"), FIRST)
        self.assertIsNone(machine.read("run/triple-c/enrol/enrol.json"))

    def test_a_file_in_pieces_is_waited_for(self):
        machine = self.machine()
        text = json.dumps(machine.file())
        machine.write_enrol("")

        def pieces():
            for end in (1, len(text) // 2, len(text)):
                time.sleep(0.3)
                machine.write_enrol(text[:end])

        writer = threading.Thread(target=pieces)
        writer.start()
        code = machine.run("enrol", wait=10)
        writer.join()
        self.assertEqual(code, 0, machine.output)
        self.assertEqual(machine.read("run/triple-c/token"), FIRST)

    def test_a_file_that_makes_no_sense_changes_nothing_and_goes_away(self):
        good = self.machine().file()
        bad = {
            "never whole": json.dumps(good)[:-1],
            "no object": "[]",
            "version": json.dumps(good | {"version": 2}),
            "system": json.dumps(good | {"system": "../../etc"}),
            "token": json.dumps(good | {"token": FIRST + "\n"}),
            "url": json.dumps(good | {"connector": good["connector"] | {"url": "ws://x"}}),
            "option as image": json.dumps(good | {"workspace": {"image": "--privileged"}}),
            "new": json.dumps(good | {"data": {"new": "false"}}),
            "missing": json.dumps({"version": 1, "token": FIRST}),
        }
        for name, text in bad.items():
            with self.subTest(name):
                machine = self.machine()
                machine.write_enrol(text)
                self.assertEqual(machine.run("enrol"), 1)
                self.assertFalse(machine.path("run/triple-c/enrol/enrol.json").exists())
                self.assertFalse(machine.path("run/triple-c/token").exists())
                self.assertFalse(machine.path("var/lib/triple-c").exists())
                self.assertNotIn(FIRST, machine.output)

    def test_the_token_file_is_whole_or_absent(self):
        """Killed before each thing it does, and then started again."""
        for restarted in (False, True):
            for die in range(1, 200):
                machine = self.machine()
                machine.deliver()
                code = machine.run("enrol", die=die)
                for path in ("run/triple-c/token", "var/lib/triple-c/agent-token",
                             "var/lib/triple-c-agent/token"):
                    text = machine.read(path)
                    self.assertTrue(text is None or len(text) >= 43, (die, path, text))
                for path in machine.root.glob("var/lib/triple-c*/*"):
                    self.assert_private(path)
                if machine.read("run/triple-c/token"):
                    # Whoever sees the token finds the rest.
                    self.assertTrue(machine.read("var/lib/triple-c/config.json"))
                    self.assertTrue(machine.read("var/lib/triple-c/machine"))
                if code == 0:
                    break
                self.assertEqual(code, KILLED, machine.output)
                if restarted:
                    # The service sends another one.
                    machine.restart()
                    machine.deliver(SECOND)
                self.assertEqual(machine.run("enrol"), 0, machine.output)
                self.assertEqual(machine.read("run/triple-c/token"),
                                 SECOND if restarted else FIRST)
                self.assertEqual(machine.read("var/lib/triple-c/agent-token"),
                                 machine.read("var/lib/triple-c-agent/token"))
                self.assertFalse(list(machine.root.glob("var/lib/triple-c*/*.new")))
            self.assertGreater(die, 15)
            self.assertEqual(code, 0)

    def test_a_second_token_replaces_the_first(self):
        machine = self.machine()
        machine.deliver()
        machine.run("enrol")
        agent = machine.read("var/lib/triple-c/agent-token")
        inode = machine.path("var/lib/triple-c-agent/token").stat().st_ino
        machine.deliver(SECOND)
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        self.assertEqual(machine.read("run/triple-c/token"), SECOND)
        # The container has that very file mounted.
        self.assertEqual(machine.read("var/lib/triple-c/agent-token"), agent)
        self.assertEqual(machine.path("var/lib/triple-c-agent/token").stat().st_ino, inode)

    def test_a_file_that_arrives_meanwhile_is_not_lost(self):
        machine = self.machine()
        uuid = machine.path("sys/class/dmi/id/product_uuid")
        uuid.unlink()
        os.mkfifo(uuid)  # so that the program waits there
        machine.deliver(FIRST)

        def meanwhile():
            for token in (SECOND, None):
                with open(uuid, "w") as pipe:
                    if token:
                        machine.deliver(token)
                    pipe.write(UUID)
                time.sleep(0.3)

        writer = threading.Thread(target=meanwhile, daemon=True)
        writer.start()
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        self.assertEqual(machine.read("run/triple-c/token"), SECOND)
        self.assertIsNone(machine.read("run/triple-c/enrol/enrol.json"))
        writer.join(timeout=5)

    def test_nothing_is_renamed_before_it_is_on_the_disk(self):
        """Or a power cut leaves an empty file under the right name."""
        machine = self.machine()
        machine.become()
        trace = machine.read("trace").splitlines()
        whole = [number for number, line in enumerate(trace)
                 if line.startswith("rename") and not line.endswith("/data/workspace")]
        self.assertGreater(len(whole), 7)
        for number in whole:
            _, old, new = trace[number].split()
            # /data is a link here.
            folder = os.path.dirname(new).replace("/data", f"/{DISK}.files")
            before = "sync" if new == "/data/home" else "fsync " + old.replace(
                os.path.dirname(new), folder)
            self.assertEqual(trace[number - 1].strip(), before)
            self.assertEqual(trace[number + 1], f"fsync {folder}")
        made = trace.index("chown /data/.triple-c/workspace 1000 1000")
        self.assertEqual(trace[made + 1], "rename /data/.triple-c/workspace /data/workspace")

    def test_a_machine_without_a_uuid_does_not_enrol(self):
        machine = self.machine()
        machine.path("sys/class/dmi/id/product_uuid").write_text("")
        machine.deliver()
        self.assertEqual(machine.run("enrol"), 1)
        self.assertIsNone(machine.read("run/triple-c/token"))

    def test_a_damaged_workspace_file_is_said_and_can_be_replaced(self):
        for text in ("", "{", "[]", "{}"):
            with self.subTest(text):
                machine = self.machine()
                machine.become()
                machine.path("var/lib/triple-c/workspace.json").write_text(text)
                for verb in ("data", "up"):
                    self.assertEqual(machine.run(verb), 1)
                self.assertIn("workspace.json", machine.output)
                machine.deliver(SECOND, new=False)
                for verb in ("enrol", "data", "up"):
                    self.assertEqual(machine.run(verb), 0, machine.output)

    def test_an_existing_credential_is_left_alone(self):
        machine = self.machine()
        credential = machine.path("var/lib/triple-c/credential")
        credential.parent.mkdir()
        credential.write_text("fake")
        before = credential.stat()
        machine.deliver()
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        after = credential.stat()
        self.assertEqual((before.st_ino, before.st_mtime_ns), (after.st_ino, after.st_mtime_ns))

    def test_a_machine_does_not_become_another_system(self):
        machine = self.machine()
        machine.become()
        machine.path("run/triple-c/token").unlink()
        machine.deliver(SECOND, system=OTHER)
        self.assertEqual(machine.run("enrol"), 1)
        self.assertIsNone(machine.read("run/triple-c/token"))
        self.assertIn(SYSTEM, machine.read("var/lib/triple-c/workspace.json"))

    # The data disk

    def enrolled(self, new, **kwargs):
        machine = self.machine(**kwargs)
        machine.deliver(new=new)
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        return machine

    def content(self, machine, kind):
        """Puts something on the disk."""
        disk = str(machine.disk)
        noise = random.Random(1).randbytes(MIB)
        if kind == "ext4":
            subprocess.run(["/usr/sbin/mkfs.ext4", "-q", disk], check=True)
        elif kind == "ext4 with the label of somebody else":
            subprocess.run(["/usr/sbin/mkfs.ext4", "-q", "-L", "photos", disk], check=True)
        elif kind == "a partition table":
            with open(disk, "r+b") as file:
                file.seek(446)
                file.write(bytes.fromhex("80202100 83aa2809 00080000 00000200".replace(" ", "")))
                file.seek(510)
                file.write(b"\x55\xaa")
        elif kind != "blank":
            place = {"random bytes": 0, "one byte at 63 MiB": 63 * MIB,
                     "one byte at the end": machine.disk.stat().st_size - 1}[kind]
            with open(disk, "r+b") as file:
                file.seek(place)
                file.write(noise if kind == "random bytes" else b"x")

    def changed(self, before, after):
        """Each byte that is not the same: where, what it was, and what it is."""
        zeros = bytes(MIB)
        changed = []
        for number in sorted(before.keys() | after.keys()):
            old, new = before.get(number, zeros), after.get(number, zeros)
            if old != new:
                pairs = enumerate(zip(old, new))
                changed += [(number * MIB + at, *pair) for at, pair in pairs if pair[0] != pair[1]]
        return changed

    KINDS = ("ext4", "ext4 with the label of somebody else", "a partition table",
             "random bytes", "one byte at 63 MiB", "one byte at the end")

    # Of the superblock, at 1024: when it was last written, how much was written
    # so far, and its checksum. Debian's fsck.ext4 changes these also if the
    # filesystem is clean; Ubuntu's does not.
    WRITTEN = {1024 + at for at in (
        *range(0x30, 0x34), 0x274, *range(0x178, 0x180), *range(0x3FC, 0x400))}

    def refuses(self, machine, checked=False):
        """Nothing on the disk is changed. If its filesystem was `checked`, that
        can have been noted in the superblock."""
        before = machine.fingerprint()
        self.assertEqual(machine.run("data"), 1, machine.output)
        self.assertEqual(machine.calls("mkfs.ext4"), [])
        changed = self.changed(before, machine.fingerprint())
        if checked:
            changed = [change for change in changed if change[0] not in self.WRITTEN]
        self.assertEqual(changed[:50], [], f"{len(changed)} bytes: {machine.output}")
        self.assertFalse(machine.path("data").is_symlink(), "still mounted")

    def test_a_disk_not_called_new_is_never_formatted(self):
        for kind in ("blank", *self.KINDS):
            with self.subTest(kind):
                machine = self.enrolled(new=False)
                self.content(machine, kind)
                self.refuses(machine)

    def test_a_new_disk_with_data_is_not_formatted(self):
        for kind in self.KINDS:
            with self.subTest(kind):
                machine = self.enrolled(new=True)
                self.content(machine, kind)
                self.refuses(machine)

    def test_a_disk_that_blkid_is_not_sure_of_is_not_formatted(self):
        self.is_not_formatted_without_blkid(lambda: self.enrolled(new=True))

    def is_not_formatted_without_blkid(self, make):
        for code in (1, 4, 8):
            with self.subTest(code):
                machine = make()
                machine.path("bin/blkid").unlink()
                machine.path("bin/blkid").write_text(f"#!/bin/sh\nexit {code}\n")
                machine.path("bin/blkid").chmod(0o755)
                self.refuses(machine)

    def test_a_new_blank_disk_is_formatted_once(self):
        machine = self.enrolled(new=True)
        self.assertEqual(machine.run("data"), 0, machine.output)
        self.assertEqual(len(machine.calls("mkfs.ext4")), 1)
        self.assertEqual(machine.read("data/.triple-c/system"), SYSTEM)
        self.assertFalse(machine.path("run/triple-c/may-format").exists())
        machine.path("data/kept").write_text("kept")
        # It is called new again, since the service did not hear of it.
        for _ in range(3):
            machine.restart()
            machine.deliver(SECOND, new=True)
            self.assertEqual(machine.run("enrol"), 0, machine.output)
            self.assertEqual(machine.run("data"), 0, machine.output)
            self.assertEqual(machine.run("data"), 0, machine.output)
            self.assertEqual(machine.read("data/kept"), "kept")
        self.assertEqual(len(machine.calls("mkfs.ext4")), 1)

    def test_may_format_does_not_survive_a_restart(self):
        machine = self.enrolled(new=True)
        self.assertTrue(machine.path("run/triple-c/may-format").exists())
        self.assertFalse(list(machine.root.glob("var/**/may-format*")))
        machine.restart()
        self.refuses(machine)
        # Nor does it stay when a second file says otherwise.
        machine = self.enrolled(new=True)
        machine.deliver(SECOND, new=False)
        self.assertEqual(machine.run("enrol"), 0)
        self.refuses(machine)

    def test_a_disk_of_another_system_is_refused(self):
        first = self.machine()
        first.become()
        first.path("data/kept").write_text("kept")
        for new in (False, True):
            other = self.machine()
            shutil.copy(first.disk, other.disk)
            shutil.copytree(f"{first.disk}.files", f"{other.disk}.files", dirs_exist_ok=True)
            other.deliver(system=OTHER, new=new)
            self.assertEqual(other.run("enrol"), 0, other.output)
            self.refuses(other, checked=True)
            self.assertEqual(other.run("up"), 1)
            self.assertEqual(other.calls("docker"), [])
            self.assertEqual(Path(f"{other.disk}.files/kept").read_text(), "kept")

    def test_a_disk_that_names_no_system_is_taken_only_if_it_is_empty(self):
        for new, files, code in ((True, (), 0), (False, (), 1), (True, ("photo",), 1)):
            with self.subTest(new=new, files=files):
                machine = self.enrolled(new=True)
                self.assertEqual(machine.run("data"), 0, machine.output)
                shutil.rmtree(machine.path("data/.triple-c"))
                for name in files:
                    machine.path(f"data/{name}").write_text("kept")
                machine.restart()
                machine.deliver(SECOND, new=new)
                machine.run("enrol")
                self.assertEqual(machine.run("data"), code, machine.output)
                self.assertEqual(len(machine.calls("mkfs.ext4")), 1)

    def test_nothing_starts_before_the_machine_has_enrolled(self):
        machine = self.machine()
        self.assertEqual(machine.run("data"), 1)
        self.assertEqual(machine.run("up"), 1)
        self.assertEqual(machine.calls(), [])

    def test_a_missing_disk_is_an_error(self):
        machine = self.enrolled(new=True)
        machine.disk.unlink()
        self.assertEqual(machine.run("data"), 1)
        self.assertEqual(machine.calls("mount"), [])

    def test_a_disk_that_comes_late_is_waited_for(self):
        machine = self.enrolled(new=True)
        hidden = machine.disk.with_name("hidden")
        machine.disk.rename(hidden)
        timer = threading.Timer(1, lambda: hidden.rename(machine.disk))
        timer.start()
        self.assertEqual(machine.run("data", wait=20), 0, machine.output)
        timer.join()

    # On EC2

    EBS = "Amazon Elastic Block Store"
    STORAGE = "Amazon EC2 NVMe Instance Storage"

    def on_ec2(self, disks, root="nvme0n1", whole=False, vendor="Amazon EC2"):
        """An enrolled machine with a new disk, and these disks and models. `root` has
        a partition with the system, or is it as a `whole`. Each gets its own file."""
        machine = self.enrolled(new=True)
        blank = machine.disk
        machine.path("sys/class/dmi/id/sys_vendor").write_text(vendor + "\n")
        machine.path("sys/block").mkdir()
        machine.path("sys/dev/block").mkdir(parents=True)
        for name, model in disks.items():
            folder = machine.path(f"sys/devices/pci/{name}")
            (folder / "device").mkdir(parents=True)
            # The kernel fills it up to 40 characters.
            (folder / "device/model").write_text(f"{model:40}\n")
            machine.path(f"sys/block/{name}").symlink_to(folder)
            shutil.copy(blank, machine.path(f"dev/{name}"))
        if root:
            number = os.stat("/").st_dev
            carrier = machine.path(f"sys/devices/pci/{root}")
            if not whole:
                carrier = carrier / f"{root}p1"
                carrier.mkdir()
                (carrier / "partition").write_text("1\n")
            machine.path(f"sys/dev/block/{os.major(number)}:{os.minor(number)}").symlink_to(carrier)
        blank.unlink()
        return machine

    def assert_formatted(self, machine, name):
        [made] = machine.calls("mkfs.ext4")
        self.assertEqual(made[-1], str(machine.path(f"dev/{name}")))
        [mounted] = machine.calls("mount")
        self.assertIn(str(machine.path(f"dev/{name}")), mounted)

    def test_on_ec2_the_disk_without_the_system_is_the_data_disk(self):
        both = {"nvme0n1": self.EBS, "nvme1n1": self.EBS}
        for root, data in (("nvme0n1", "nvme1n1"), ("nvme1n1", "nvme0n1")):
            for whole in (False, True):
                with self.subTest(root=root, whole=whole):
                    machine = self.on_ec2(both, root, whole)
                    self.assertEqual(machine.run("data"), 0, machine.output)
                    self.assert_formatted(machine, data)

    def test_on_ec2_the_storage_of_the_host_is_never_taken(self):
        machine = self.on_ec2(
            {"nvme0n1": self.STORAGE, "nvme1n1": self.EBS, "nvme2n1": self.EBS}, "nvme1n1")
        self.assertEqual(machine.run("data"), 0, machine.output)
        self.assert_formatted(machine, "nvme2n1")

    def test_on_ec2_nothing_is_taken_unless_it_is_exactly_one(self):
        ebs, storage = self.EBS, self.STORAGE
        for name, disks, root, said in (
            ("none", {"nvme0n1": ebs}, "nvme0n1", "no data disk"),
            ("two", {"nvme0n1": ebs, "nvme1n1": ebs, "nvme2n1": ebs}, "nvme1n1", "more than one"),
            ("only storage of the host", {"nvme0n1": ebs, "nvme1n1": storage}, "nvme0n1",
             "no data disk"),
            ("the system on something else", {"nvme0n1": ebs, "nvme1n1": storage}, "nvme1n1",
             "not clear"),
            ("the system on what is unknown", {"nvme0n1": ebs, "nvme1n1": ebs}, None, "not clear"),
            ("a longer name of the model", {"nvme0n1": ebs, "nvme1n1": ebs + " 2"}, "nvme0n1",
             "no data disk"),
        ):
            with self.subTest(name):
                machine = self.on_ec2(disks, root)
                self.assertEqual(machine.run("data"), 1)
                self.assertIn(said, machine.output)
                for tool in ("blkid", "mkfs.ext4", "fsck.ext4", "mount"):
                    self.assertEqual(machine.calls(tool), [])

    def test_disks_of_ec2_count_only_on_ec2(self):
        machine = self.on_ec2({"nvme0n1": self.EBS, "nvme1n1": self.EBS}, vendor="QEMU")
        self.assertEqual(machine.run("data"), 1)
        self.assertEqual(machine.calls("mount"), [])

    def test_on_ec2_a_disk_that_comes_late_is_waited_for(self):
        machine = self.on_ec2({"nvme0n1": self.EBS, "nvme1n1": self.EBS})
        link, hidden = machine.path("sys/block/nvme1n1"), machine.path("hidden")
        link.rename(hidden)
        timer = threading.Timer(1, lambda: hidden.rename(link))
        timer.start()
        self.assertEqual(machine.run("data", wait=20), 0, machine.output)
        timer.join()

    # What nothing recognises. A new encrypted disk of EC2 is not zero, but noise.
    UNKNOWN = ("random bytes", "one byte at 63 MiB", "one byte at the end")

    def with_a_data_disk(self, kind):
        machine = self.on_ec2({"nvme0n1": self.EBS, "nvme1n1": self.EBS})
        machine.disk = machine.path("dev/nvme1n1")
        self.content(machine, kind)
        return machine

    def test_on_ec2_a_new_disk_need_not_be_zero(self):
        for kind in ("blank", *self.UNKNOWN):
            with self.subTest(kind):
                machine = self.with_a_data_disk(kind)
                self.assertEqual(machine.run("data"), 0, machine.output)
                self.assert_formatted(machine, "nvme1n1")
                self.assertEqual(machine.read("data/.triple-c/system"), SYSTEM)

    def test_on_ec2_a_disk_with_something_on_it_is_not_formatted(self):
        for kind in self.KINDS:
            if kind not in self.UNKNOWN:
                with self.subTest(kind):
                    self.refuses(self.with_a_data_disk(kind))

    def test_on_ec2_a_disk_that_blkid_is_not_sure_of_is_not_formatted(self):
        self.is_not_formatted_without_blkid(lambda: self.with_a_data_disk("blank"))

    def test_only_a_disk_of_ec2_need_not_be_zero(self):
        # A VM on Proxmox can be given any name of a vendor.
        machine = self.enrolled(new=True)
        machine.path("sys/class/dmi/id/sys_vendor").write_text("Amazon EC2\n")
        self.content(machine, "random bytes")
        self.refuses(machine)

    def test_names_of_files_that_a_repair_finds_are_not_said(self):
        machine = self.enrolled(new=True)
        self.assertEqual(machine.run("data"), 0, machine.output)
        machine.restart()
        machine.path("bin/fsck.ext4").unlink()
        machine.path("bin/fsck.ext4").write_text(
            "#!/bin/sh\necho \"Entry 'a-secret-name' CLEARED\"\n"
            "echo \"Entry 'a-secret-name' CLEARED\" >&2\nexit 1\n")
        machine.path("bin/fsck.ext4").chmod(0o755)
        self.assertEqual(machine.run("data"), 0, machine.output)
        self.assertNotIn("a-secret-name", machine.output)

    def test_what_it_says_can_be_read_from_outside(self):
        for name in ("enrol", "data", "workspace"):
            unit = self.unit(f"triple-c-{name}.service")
            self.assertEqual(unit["StandardOutput"], ["journal+console"])

    def test_on_ec2_a_disk_not_called_new_is_never_formatted(self):
        for kind in ("blank", *self.KINDS):
            with self.subTest(kind):
                machine = self.with_a_data_disk(kind)
                machine.path("run/triple-c/may-format").unlink()
                self.refuses(machine)

    def test_on_ec2_the_data_is_found_again_when_the_names_have_changed(self):
        machine = self.on_ec2({"nvme0n1": self.EBS, "nvme1n1": self.EBS})
        self.assertEqual(machine.run("data"), 0, machine.output)
        machine.path("data/kept").write_text("kept")
        machine.restart()
        first, second = machine.path("dev/nvme0n1"), machine.path("dev/nvme1n1")
        for end in ("", ".files"):
            old = Path(f"{second}{end}")
            if end == "":
                first.unlink()
            old.rename(f"{first}{end}")
        shutil.copy(first, second)
        [link] = machine.path("sys/dev/block").iterdir()
        link.unlink()
        link.symlink_to(machine.path("sys/devices/pci/nvme1n1"))
        self.assertEqual(machine.run("data"), 0, machine.output)
        self.assertEqual(machine.read("data/kept"), "kept")
        self.assertEqual(len(machine.calls("mkfs.ext4")), 1)

    def test_a_damaged_filesystem_is_not_mounted(self):
        machine = self.machine()
        machine.become()
        machine.restart()
        # The group descriptors, behind the superblock.
        with open(machine.disk, "r+b") as disk:
            disk.seek(2048)
            disk.write(b"\xff" * 10240)  # for blocks of 1 and of 4 KiB
        mounts = len(machine.calls("mount"))
        self.assertEqual(machine.run("data"), 1, machine.output)
        self.assertEqual(len(machine.calls("mount")), mounts)
        self.assertEqual(len(machine.calls("mkfs.ext4")), 1)

    def test_data_can_be_interrupted_anywhere(self):
        for restarted in (False, True):
            for die in range(1, 200):
                machine = self.enrolled(new=True)
                code = machine.run("data", die=die)
                if code == 0:
                    break
                self.assertEqual(code, KILLED, machine.output)
                if restarted:
                    machine.restart()
                    machine.deliver(SECOND, new=True)
                    machine.run("enrol")
                self.assertEqual(machine.run("data"), 0, (die, machine.output))
                self.assertEqual(machine.read("data/.triple-c/system"), SYSTEM)
                self.assertEqual(len(machine.calls("mkfs.ext4")), 1, die)
            self.assertGreater(die, 8)

    def test_half_a_filesystem_is_not_formatted_again(self):
        """Nobody can tell it from data. The service gives such a VM up."""
        machine = self.enrolled(new=True)
        self.assertEqual(machine.run("data", HALF="mkfs.ext4"), 1)
        before = machine.fingerprint()
        self.assertEqual(machine.run("data"), 1)
        self.assertEqual(len(machine.calls("mkfs.ext4")), 1)
        self.assertEqual(machine.fingerprint(), before)

    # The container

    def ready(self):
        machine = self.enrolled(new=True)
        self.assertEqual(machine.run("data"), 0, machine.output)
        return machine

    def state(self, machine):
        return json.loads(machine.read("docker.json"))

    def test_the_container_gets_its_folders_and_a_port_on_loopback_only(self):
        machine = self.ready()
        self.assertEqual(machine.run("up"), 0, machine.output)
        [run] = [call for call in machine.calls("docker") if call[1:3] == ["run", "-d"]]
        pairs = list(zip(run, run[1:]))
        root = machine.root
        for source, target in (
            (f"{root}/data/home", "/home/claude"), (f"{root}/data/workspace", "/workspace"),
            ("/var/run/docker.sock", "/var/run/docker.sock"),
            (f"{root}/var/lib/triple-c-agent/token", "/run/triple-c-agent-token,readonly"),
        ):
            self.assertIn(("--mount", f"type=bind,src={source},dst={target}"), pairs)
        self.assertEqual([b for a, b in pairs if a in ("-p", "--publish")],
                         ["127.0.0.1:47900:47900"])
        self.assertIn(("-e", "TRIPLEC_AGENT_TOKEN_FILE=/run/triple-c-agent-token"), pairs)
        self.assertIn(("--restart", "unless-stopped"), pairs)
        self.assertIn("--init", run)
        self.assertEqual(run[-1], IMAGE)
        self.assertEqual(self.state(machine)["containers"], {"workspace": "running"})
        self.assertTrue(machine.path("data/workspace").is_dir())

    def test_the_home_is_seeded_once(self):
        machine = self.ready()
        self.assertEqual(machine.run("up"), 0, machine.output)
        self.assertEqual(machine.read("data/home/.profile"), "from the image")
        machine.path("data/home/.profile").write_text("mine")
        machine.path("data/home/.bashrc").unlink()
        machine.path("data/workspace/work").write_text("mine")
        # After a restart, and with a new OS disk after a rebuild.
        for rebuilt in (False, True):
            machine.restart()
            if rebuilt:
                machine.path("docker.json").unlink()
                shutil.rmtree(machine.path("var/lib/triple-c"))
                shutil.rmtree(machine.path("var/lib/triple-c-agent"))
                machine.deliver(SECOND, new=False)
                self.assertEqual(machine.run("enrol"), 0, machine.output)
            self.assertEqual(machine.run("data"), 0, machine.output)
            self.assertEqual(machine.run("up"), 0, machine.output)
            self.assertEqual(machine.read("data/home/.profile"), "mine")
            self.assertIsNone(machine.read("data/home/.bashrc"))
            self.assertEqual(machine.read("data/workspace/work"), "mine")
            self.assertEqual(self.state(machine)["containers"], {"workspace": "running"})

    def test_an_interrupted_seed_starts_again(self):
        machine = self.ready()
        self.assertEqual(machine.run("up", HALF="docker"), 1)  # no image yet
        self.state_with_image(machine)
        self.assertEqual(machine.run("up", HALF="docker"), 1)
        self.assertFalse(machine.path("data/home").exists())
        self.assertTrue(machine.path("data/.triple-c/seed/home/.bashrc").exists())
        self.assertEqual(machine.run("up"), 0, machine.output)
        self.assertEqual(machine.read("data/home/.profile"), "from the image")
        self.assertEqual(self.state(machine)["containers"], {"workspace": "running"})

    def state_with_image(self, machine):
        machine.path("docker.json").write_text(
            json.dumps({"images": [IMAGE], "containers": {}}))

    def test_up_can_be_interrupted_anywhere(self):
        for die in range(1, 200):
            machine = self.ready()
            code = machine.run("up", die=die)
            if code == 0:
                break
            self.assertEqual(code, KILLED, machine.output)
            home = machine.path("data/home")
            self.assertTrue(not home.exists() or (home / ".profile").exists(), die)
            self.assertEqual(machine.run("up"), 0, (die, machine.output))
            self.assertEqual(machine.read("data/home/.profile"), "from the image")
            self.assertTrue(machine.path("data/workspace").is_dir())
            self.assertEqual(self.state(machine)["containers"], {"workspace": "running"})
        self.assertGreater(die, 10)

    def test_a_container_that_was_made_and_not_started_is_started(self):
        machine = self.ready()
        self.assertEqual(machine.run("up"), 0, machine.output)
        state = self.state(machine)
        state["containers"] = {"my-workspace": "running", "workspace": "created"}
        machine.path("docker.json").write_text(json.dumps(state))
        self.assertEqual(machine.run("up"), 0, machine.output)
        self.assertEqual(self.state(machine)["containers"]["workspace"], "running")

    def test_the_seed_container_has_no_network(self):
        machine = self.ready()
        self.assertEqual(machine.run("up"), 0, machine.output)
        [seed] = [call for call in machine.calls("docker") if "workspace-seed" in call and "run" in call]
        self.assertIn(("--network", "none"), list(zip(seed, seed[1:])))

    def test_another_image_is_not_ignored_in_silence(self):
        machine = self.machine()
        machine.become()
        file = machine.file(SECOND, new=False)
        file["workspace"]["image"] = "registry.example/workspace:2"
        machine.write_enrol(json.dumps(file))
        self.assertEqual(machine.run("enrol"), 0, machine.output)
        self.assertEqual(machine.run("up"), 0, machine.output)
        self.assertIn("made from another image", machine.output)
        # Nor is it pulled for nothing.
        self.assertEqual(self.state(machine)["images"], [IMAGE])

    def test_an_image_that_cannot_be_pulled_leaves_nothing_half_done(self):
        machine = self.ready()
        self.assertEqual(machine.run("up", NO_REGISTRY="1"), 1)
        self.assertFalse(machine.path("data/home").exists())
        self.assertEqual(machine.run("up"), 0, machine.output)

    def test_nothing_starts_without_the_data_disk(self):
        machine = self.ready()
        machine.restart()
        self.assertEqual(machine.run("up"), 1)
        self.assertEqual(machine.calls("docker"), [])

    # The units and settings

    def unit(self, name):
        """The settings in a unit, each with all its values."""
        settings = {}
        for line in (GUEST.parent / name).read_text().splitlines():
            if "=" in line and not line.startswith("#"):
                key, value = line.split("=", 1)
                settings.setdefault(key, []).append(value)
        return settings

    def test_docker_cannot_run_without_the_data_disk(self):
        docker, data = self.unit("docker.conf"), self.unit("triple-c-data.service")
        self.assertEqual(docker["Requires"], ["triple-c-data.service"])
        self.assertEqual(docker["After"], ["triple-c-data.service data.mount"])
        self.assertEqual(data["ExecStart"], ["/usr/local/lib/triple-c/triple-c-guest data"])
        # Or it would be mounted again for each start of Docker.
        self.assertEqual(data["RemainAfterExit"], ["yes"])
        # A unit with a condition counts as started when it was skipped.
        self.assertFalse([key for key in data if "Condition" in key])

    def test_the_workspace_is_tried_again_for_ever(self):
        unit = self.unit("triple-c-workspace.service")
        for key, value in {
            "ConditionPathExists": "/var/lib/triple-c/workspace.json",
            "ExecStartPre": "/usr/bin/systemctl start docker.service",
            "ExecStart": "/usr/local/lib/triple-c/triple-c-guest up",
            "Restart": "on-failure", "RestartSec": "15", "StartLimitIntervalSec": "0",
            "TimeoutStartSec": "30min", "RemainAfterExit": "yes",
        }.items():
            self.assertEqual(unit.get(key), [value], key)
        self.assertNotIn("Requires", unit)

    def test_the_enrolment_file_is_always_watched_for(self):
        unit = self.unit("triple-c-enrol.service")
        self.assertEqual((unit["Restart"], unit["StartLimitIntervalSec"]), (["on-failure"], ["0"]))
        self.assertEqual(self.unit("triple-c-enrol.path")["PathExists"],
                         ["/run/triple-c/enrol/enrol.json"])

    def test_only_a_new_token_restarts_the_connector(self):
        """A file that was refused must not cut the connection."""
        after = self.unit("triple-c-enrol.service")["ExecStartPost"]
        for has_token in (False, True):
            root = Path(tempfile.mkdtemp(dir=self.scratch))
            (root / "systemctl").write_text(f'#!/bin/sh\necho "$@" >>{root}/calls\n')
            (root / "systemctl").chmod(0o755)
            if has_token:
                (root / "token").write_text(FIRST)
            for line in after:
                command = [part.replace("/run/triple-c/token", f"{root}/token")
                           .replace("/usr/bin/systemctl", f"{root}/systemctl")
                           for part in shlex.split(line)]
                subprocess.run(command, check=True)
            calls = (root / "calls").read_text()
            self.assertIn("--no-block start triple-c-workspace.service", calls)
            self.assertEqual("--no-block restart triple-c-connect.service" in calls, has_token)

    def test_the_connector_does_not_start_on_a_copy_of_the_machine(self):
        unit = self.unit("connect.conf")
        self.assertEqual(unit["ConditionPathExists"], ["/var/lib/triple-c/config.json"])
        [check] = unit["ExecStartPre"]
        # A file like that of the UUID: it says that it is 4096 bytes long.
        uuid = Path("/sys/class/net/lo/mtu")
        self.assertNotEqual(uuid.stat().st_size, len(uuid.read_bytes()))
        machine = self.scratch / "machine"
        command = check.replace("/sys/class/dmi/id/product_uuid", str(uuid))
        command = shlex.split(command.replace("/var/lib/triple-c/machine", str(machine)))
        self.assertIn(str(uuid), command)
        self.assertIn(str(machine), command)

        def refused():
            return subprocess.run(command, capture_output=True).returncode != 0

        self.assertTrue(refused(), "without the file")
        machine.write_bytes(uuid.read_bytes())
        self.assertFalse(refused())
        machine.write_text("another\n")
        self.assertTrue(refused())

    def test_the_directories_are_closed(self):
        lines = (GUEST.parent / "tmpfiles.conf").read_text().splitlines()
        modes = {line.split()[1]: line.split()[2:] for line in lines if line.startswith("d ")}
        self.assertEqual(modes, {
            "/run/triple-c": ["0711", "root", "root"],
            "/run/triple-c/enrol": ["0700", "root", "root"],
            "/var/lib/triple-c": ["0700", "root", "root"],
            "/var/lib/triple-c-agent": ["0700", "root", "root"],
        })

    def test_docker_is_not_upgraded_by_itself(self):
        text = (GUEST.parent / "apt.conf").read_text()
        self.assertIn("Unattended-Upgrade::Package-Blacklist {", text)
        patterns = re.findall(r'^ +"(.*)";$', text, re.M)
        for name, is_kept in (("docker.io", True), ("containerd", True), ("dockerXio", False),
                              ("linux-image-generic", False), ("containernetworking-plugins", False)):
            self.assertEqual(any(re.match(pattern, name) for pattern in patterns), is_kept, name)

    def test_nothing_starts_on_the_disk_of_another_system(self):
        machine = self.ready()
        machine.path("data/.triple-c/system").write_text(OTHER)
        self.assertEqual(machine.run("up"), 1)
        self.assertEqual(machine.calls("docker"), [])

    # Secrets

    def test_the_agent_token_is_no_argument_and_no_variable(self):
        machine = self.machine()
        machine.become()
        agent = machine.read("var/lib/triple-c/agent-token")
        calls = machine.read("calls")
        self.assertIn("docker", calls)
        for secret in (agent, FIRST):
            self.assertNotIn(secret, calls)
            self.assertNotIn(secret, machine.read("docker.json"))

    def test_no_output_has_a_token(self):
        machine = self.machine()
        machine.write_enrol(json.dumps(machine.file())[:-1])
        machine.run("enrol")
        machine.write_enrol(json.dumps(machine.file() | {"version": FIRST, "system": FIRST}))
        machine.run("enrol")
        machine.become()
        agent = machine.read("var/lib/triple-c/agent-token")
        machine.deliver(SECOND, system=OTHER)
        machine.run("enrol")
        # A file that cannot be written.
        machine.path("run/triple-c/token").unlink()
        machine.path("run/triple-c/token").mkdir()
        machine.deliver(SECOND)
        self.assertEqual(machine.run("enrol"), 1)
        self.assertIn("triple-c", machine.output)
        for secret in (FIRST, SECOND, agent):
            self.assertNotIn(secret, machine.output)


if __name__ == "__main__":
    unittest.main()
