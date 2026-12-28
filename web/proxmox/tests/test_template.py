"""Tests of build-template.sh, with stand-ins for everything that belongs to a
Proxmox node or the internet. They keep a list of VMs in a file and record their
calls. Nothing here needs root."""

import json
import os
import re
import shutil
import signal
import stat
import struct
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
SCRIPT = HERE / "build-template.sh"
KEY_FILE = HERE / "ubuntu-cloud-image-key.asc"
KEY = re.search(r"^KEY=(\w+)$", SCRIPT.read_text(), re.M)[1]

TOOL = r"""#!/usr/bin/python3 -I
import hashlib, json, os, shutil, signal, sys, time
name, args = os.path.basename(sys.argv[0]), sys.argv[1:]
root = os.path.dirname(os.path.dirname(os.path.abspath(sys.argv[0])))
bad = os.environ.get("BAD", "")
with open(root + "/calls", "a") as log:
    log.write(json.dumps([name, *args]) + "\n")
with open(root + "/calls") as log:
    number = len(log.readlines())
how, _, when = os.environ.get("FAIL", ":0").partition(":")
is_turn = number == int(when)
if is_turn and how == "before":
    sys.exit(1)
vms = json.load(open(root + "/vms"))
def option(key):
    return args[args.index(key) + 1]
def finish(code=0):
    json.dump(vms, open(root + "/vms", "w"))
    if is_turn and how == "after":
        code = 1
    if is_turn and how == "killed":
        os.kill(int(os.environ["SCRIPT"]), signal.SIGTERM)
    sys.exit(code)
IMAGE = b"not a real image"
if name == "id":
    print(os.environ.get("UID_SHOWN", "0"))
elif name == "curl":
    out, url = option("-o"), args[-1]
    if not url.startswith("https://cloud-images.ubuntu.com/") or option("--proto") != "=https":
        sys.exit("not https, or another server")
    content = IMAGE
    if out == "SHA256SUMS":
        content = (hashlib.sha256(IMAGE).hexdigest() + " *ubuntu-26.04-server-cloudimg-amd64.img\n").encode()
        if bad == "image":
            content = content.replace(b" *", b"0 *")[1:]
    open(out, "wb").write(content)
elif name == "gpg":
    if "--import" in args and args[-1] != os.environ["KEY_FILE"]:
        sys.exit("another key")
    if "--verify" in args:
        key = "0" * 40 if bad == "key" else os.environ["KEY"]
        print("[GNUPG:] GOODSIG 0000 " + os.environ["KEY"])
        print("[GNUPG:] VALIDSIG " + key + " 2026-12-14 1 0 4 0 1 10 00 " + key)
        if bad == "signature":
            sys.exit(1)
elif name == "genisoimage":
    shutil.copytree(args[-1], root + "/seed")
    open(option("-o"), "w").write("iso")
elif name == "pvesh":
    if args[1] == "/cluster/nextid":
        if option("--vmid") in vms or bad == "outside the range":
            print("400 Parameter verification failed.\nvmid: a reason of Proxmox", file=sys.stderr)
            finish(1)
        finish()
    finish(args[1:] != ["/pools", "--poolid", "triple-c-web"])
elif name == "pvesm":
    if args[0] == "status":
        if option("--storage") not in ("local-zfs", "off", "thick"):
            finish(1)
        state = "disabled" if option("--storage") == "off" else "active"
        print("Name Type Status Total Used Available %")
        print(option("--storage") + " " + ("lvm" if option("--storage") == "thick" else "zfspool") + " " + state + " 1 1 1 1%")
    elif args[0] == "list":
        print("Volid Format Type Size VMID")
        if bad == "volumes":
            print("local-zfs:vm-9000-disk-0 raw images 1 9000")
    else:
        sys.exit("pvesm " + args[0])
elif name == "qm":
    verb, vmid = args[0], args[1]
    if verb in ("disk", "guest"):
        verb, vmid = verb + " " + args[1], args[2]
    vm = vms.get(vmid)
    if verb == "create":
        if bad == "taken meanwhile":
            vms[vmid] = {"description": "somebody else's", "scsi0": "x"}
            finish(1)
        if bad == "create cut off":
            vms[vmid] = {"lock": "create"}
            finish(1)
        if vm is not None:
            finish(1)
        vms[vmid] = {"description": option("--description"), "power": "stopped"}
    elif vm is None:
        finish(2)
    elif verb == "config":
        print("".join(f"{key}: {value}\n" for key, value in vm.items()))
    elif verb == "disk import":
        slot = option("--target-disk")
        vm[slot] = f"local-zfs:vm-{vmid}-disk-{slot[-1]},size=4G"
    elif verb == "disk unlink":
        if option("--force") != "1" or vm["power"] != "stopped":
            finish(1)
        del vm[option("--idlist")]
        if bad == "a disk too many":
            vm["unused0"] = "local-zfs:vm-9000-disk-1"
    elif verb == "set":
        for key, value in zip(args[2::2], args[3::2]):
            vm[key.lstrip("-")] = value
    elif verb == "start":
        vm["power"] = "running"
    elif verb in ("stop", "shutdown"):
        vm["power"] = "stopped"
    elif verb == "guest exec":
        if bad == "hangs":
            json.dump(vms, open(root + "/vms", "w"))
            open(root + "/hanging", "w").write(str(os.getpid()))
            os.kill(int(os.environ["SCRIPT"]), getattr(signal, os.environ["SIGNAL"]))
            time.sleep(50)
        print(json.dumps({"exited": 1, "exitcode": 1 if bad == "inside" else 0, "out-data": "said\n"}))
    elif verb == "template":
        vm["template"] = 1
    elif verb == "destroy":
        if vm["power"] != "stopped":
            finish(1)
        del vms[vmid]
    elif verb not in ("guest cmd", "disk resize"):
        sys.exit("qm " + verb)
finish()
"""

OTHERS = {"100": {"description": "a service of the user", "power": "running"}}


def program(kinds):
    """The head of a program for x86_64 with these program headers."""
    head = b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHIQQQI", 2, 62, 1, 0, 64, 0, 0)
    head += struct.pack("<HHHHHH", 64, 56, len(kinds), 0, 0, 0)
    return head + b"".join(struct.pack("<I", kind) + bytes(52) for kind in kinds)


class TemplateTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="triple-c-template-test-")
        self.addCleanup(directory.cleanup)
        self.scratch = Path(directory.name)
        self.connector = self.scratch / "connector"
        self.connector.write_bytes(program([1, 1]))

    def build(self, *args, vms=OTHERS, **environment):
        self.root = Path(tempfile.mkdtemp(dir=self.scratch))
        (self.root / "bin").mkdir()
        (self.root / "tmp").mkdir()
        (self.root / "bin/tool").write_text(TOOL)
        (self.root / "bin/tool").chmod(0o755)
        for name in "id curl gpg gpgconf genisoimage pvesh pvesm qm".split():
            (self.root / "bin" / name).symlink_to("tool")
        (self.root / "vms").write_text(json.dumps(vms))
        args = args or ("9000", "--connector", str(self.connector))
        done = subprocess.run(
            ["bash", "-c", 'export SCRIPT=$$; exec "$0" "$@"', SCRIPT, *args],
            env={"PATH": f"{self.root}/bin:/usr/bin:/bin", "KEY": KEY, "KEY_FILE": str(KEY_FILE),
                 "TMPDIR": f"{self.root}/tmp", **environment},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, timeout=60,
            # Whoever runs the tests in the background has it ignored, and then
            # bash cannot catch it.
            preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
        self.output = done.stdout
        self.assertEqual(list((self.root / "tmp").iterdir()), [], "temporary files are left")
        return done.returncode

    def vms(self):
        return json.loads((self.root / "vms").read_text())

    def calls(self):
        log = self.root / "calls"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def changes(self):
        """What was done to VMs or storage."""
        reading = {("qm", "config"), ("pvesm", "status"), ("pvesm", "list")}
        return [call for call in self.calls()
                if call[0] in ("qm", "pvesm") and tuple(call[:2]) not in reading]

    def test_a_template_is_made(self):
        self.assertEqual(self.build(), 0, self.output)
        vm = self.vms()["9000"]
        self.assertEqual(vm["description"], "Triple-C template version 1")
        self.assertEqual(vm["tags"], "triple-c-template")
        self.assertEqual(vm["ciupgrade"], "0")
        self.assertEqual((vm["template"], vm["power"]), (1, "stopped"))
        self.assertEqual([key for key in vm if key.startswith(("scsi", "unused"))], ["scsi0"])
        self.assertEqual(self.vms()["100"], OTHERS["100"])
        for call in self.changes():
            self.assertIn("9000", call)
        [create] = [call for call in self.changes() if call[1] == "create"]
        agent = create[create.index("--agent") + 1].split(",")
        self.assertIn("enabled=1", agent)

    def test_the_connector_may_be_named_from_where_one_is(self):
        # As the README does; the script goes to a folder of its own.
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(self.scratch)
        self.assertEqual(self.build("9000", "--connector", "connector"), 0, self.output)

    def test_every_file_of_the_guest_gets_into_the_vm(self):
        self.assertEqual(self.build(), 0, self.output)
        seed = self.root / "seed"
        install = (seed / "install.sh").read_text()
        for source in (HERE / "guest").iterdir():
            self.assertEqual((seed / "files" / source.name).read_bytes(), source.read_bytes())
        for file in (seed / "files").iterdir():
            name = re.sub(r"triple-c-(data|enrol|workspace|connect)\.service",
                          "triple-c-{data,enrol,workspace,connect}.service", file.name)
            self.assertIn(name, install)
        for script in ("install.sh", "clean.sh"):
            subprocess.run(["shellcheck", "-s", "bash", "-e", "SC2016", seed / script], check=True)

    def test_a_failure_at_any_call_leaves_nothing(self):
        """Each call fails without having worked, or having worked all the same,
        or the script is killed after it."""
        self.assertEqual(self.build(), 0, self.output)
        count = len(self.calls())
        self.assertGreater(count, 25)
        failed = 0
        for how in ("before", "after", "killed"):
            # The first is `id`, whose answer is all that counts.
            for number in range(2, count + 1):
                with self.subTest(how=how, call=number):
                    code = self.build(FAIL=f"{how}:{number}")
                    call = self.calls()[number - 1]
                    if call[:3] == ["qm", "guest", "cmd"] and how != "killed":
                        self.assertEqual(code, 0)  # asked again
                        continue
                    vms = self.vms()
                    if call[:4] == ["qm", "set", "9000", "--description"] and how != "before":
                        # It is finished, though nobody was told.
                        self.assertEqual(vms["9000"]["template"], 1)
                        continue
                    if call[0] == "gpgconf":  # when all is over
                        continue
                    self.assertNotEqual(code, 0, (call, self.output))
                    self.assertEqual(vms, OTHERS, (call, self.output))
                    failed += 1
        self.assertGreater(failed, 60)

    def test_a_vm_of_somebody_else_is_never_touched(self):
        other = {"9000": {"description": "a service of the user", "power": "running"}}
        self.assertEqual(self.build(vms=other), 1)
        self.assertEqual(self.vms(), other)
        self.assertEqual(self.changes(), [])
        # It appears between the check and the creation.
        self.assertEqual(self.build(BAD="taken meanwhile"), 1)
        self.assertEqual(self.vms()["9000"]["description"], "somebody else's")
        self.assertNotIn("destroy", [call[1] for call in self.changes()])
        self.assertNotIn("stop", [call[1] for call in self.changes()])

    def test_the_image_must_be_the_signed_one(self):
        for bad in ("image", "key", "signature"):
            with self.subTest(bad):
                self.assertEqual(self.build(BAD=bad), 1)
                self.assertEqual(self.changes(), [])
                self.assertIn("Ubuntu image", self.output)

    def test_a_failure_inside_the_vm_is_a_failure(self):
        self.assertEqual(self.build(BAD="inside"), 1)
        self.assertEqual(self.vms(), OTHERS)

    def test_a_disk_too_many_is_a_failure(self):
        self.assertEqual(self.build(BAD="a disk too many"), 1)
        self.assertIn("a disk too many", self.output)
        self.assertEqual(self.vms(), OTHERS)

    def test_only_disks_of_that_vm_are_destroyed(self):
        """Not those that merely have its number."""
        self.assertEqual(self.build(BAD="inside"), 1)
        [destroy] = [call for call in self.changes() if call[1] == "destroy"]
        self.assertEqual(destroy, ["qm", "destroy", "9000", "--purge", "1",
                                   "--destroy-unreferenced-disks", "0"])

    def test_a_signal_is_not_kept_waiting_by_a_command_in_the_vm(self):
        for name, code in (("SIGTERM", 143), ("SIGHUP", 143), ("SIGINT", 130)):
            with self.subTest(name):
                begun = time.monotonic()
                self.assertEqual(self.build(BAD="hangs", SIGNAL=name), code, self.output)
                self.assertLess(time.monotonic() - begun, 20)
                self.assertEqual(self.vms(), OTHERS)
                pid = (self.root / "hanging").read_text()
                self.assertFalse(Path("/proc", pid).exists(), "qm goes on")

    def test_a_creation_that_was_cut_off_is_named(self):
        """Such a VM has no description yet, so nobody can tell whose it is."""
        self.assertEqual(self.build(BAD="create cut off"), 1)
        self.assertEqual(self.vms()["9000"], {"lock": "create"})
        self.assertIn("qm config 9000", self.output)

    def test_what_proxmox_says_about_the_vmid_is_shown(self):
        self.assertEqual(self.build(BAD="outside the range"), 1)
        self.assertIn("a reason of Proxmox", self.output)
        self.assertEqual(self.changes(), [])

    def test_the_key_is_the_pinned_one(self):
        with tempfile.TemporaryDirectory(dir=self.scratch) as home:
            shown = subprocess.run(
                ["gpg", "--homedir", home, "--batch", "--with-colons", "--show-keys", KEY_FILE],
                stdout=subprocess.PIPE, text=True, check=True).stdout
        self.assertEqual(re.findall(r"^fpr:+(\w+):", shown, re.M), [KEY])

    def in_the_vm(self, script, shadow="root:*:1::::::\nubuntu:!:1::::::\n"):
        """Runs a script of the seed disk with another directory as the root."""
        root = self.vm = Path(tempfile.mkdtemp(dir=self.scratch))
        for directory in ("etc/systemd/system etc/apt/apt.conf.d etc/tmpfiles.d etc/ssh "
                          "etc/default/grub.d boot/grub usr/local/bin var/lib/docker/x "
                          "var/lib/containerd/x var/lib/dbus root/.ssh stubs").split():
            (root / directory).mkdir(parents=True)
        (root / "etc/shadow").write_text(shadow)
        (root / "etc/machine-id").write_text("0123\n")
        (root / "etc/ssh/ssh_host_fake_key").write_text("fake")
        (root / "root/.ssh/authorized_keys").write_text("fake")
        for name in "systemctl apt-get cloud-init fstrim sync update-grub".split():
            stub = root / "stubs" / name
            stub.write_text(f'#!/bin/sh\necho {name} "$@" >>{root}/calls\n')
            stub.chmod(0o755)
        with open(root / "stubs/update-grub", "a") as stub:
            stub.write(f"cat {root}/etc/default/grub.d/*.cfg >{root}/boot/grub/grub.cfg\n")
        with open(root / "stubs/cloud-init", "a") as stub:
            stub.write(f"echo uninitialized >{root}/etc/machine-id\n")
        seed = root / "seed"
        shutil.copytree(self.root / "seed", seed)
        (seed / "files/triple-c-connector").write_text("#!/bin/sh\necho 1.2.3\n")
        text = (seed / script).read_text()
        body = re.sub(r"(?<![\w.{}*])/(?=(etc|usr|boot|var|root|home)/)", f"{root}/", text)
        self.assertNotRegex(body.replace(str(root), ""), r"(?m)^[^#]* /(etc|usr|boot|var|root|home)/$")
        (seed / script).write_text(body)
        done = subprocess.run(
            ["bash", seed / script], env={"PATH": f"{root}/stubs:/usr/bin:/bin"},
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=30)
        self.said = done.stdout
        log = root / "calls"
        self.vm_calls = log.read_text().splitlines() if log.exists() else []
        return done.returncode

    def test_what_is_installed_in_the_vm(self):
        self.assertEqual(self.build(), 0, self.output)
        self.assertEqual(self.in_the_vm("install.sh"), 0, self.said)
        unit = "etc/systemd/system/"
        for path, source, mode in (
            ("usr/local/lib/triple-c/triple-c-guest", "triple-c-guest", 0o755),
            ("usr/local/bin/triple-c-connector", None, 0o755),
            (unit + "triple-c-data.service", "triple-c-data.service", 0o644),
            (unit + "triple-c-enrol.service", "triple-c-enrol.service", 0o644),
            (unit + "triple-c-enrol.path", "triple-c-enrol.path", 0o644),
            (unit + "triple-c-workspace.service", "triple-c-workspace.service", 0o644),
            (unit + "triple-c-connect.service", "../../connector/triple-c-connect.service", 0o644),
            (unit + "docker.service.d/triple-c.conf", "docker.conf", 0o644),
            (unit + "triple-c-connect.service.d/triple-c.conf", "connect.conf", 0o644),
            ("etc/tmpfiles.d/triple-c.conf", "tmpfiles.conf", 0o644),
            ("etc/apt/apt.conf.d/52triple-c", "apt.conf", 0o644),
        ):
            installed = self.vm / path
            self.assertEqual(stat.S_IMODE(installed.stat().st_mode), mode, path)
            if source:
                self.assertEqual(installed.read_bytes(), (HERE / "guest" / source).read_bytes())
        self.assertIn("net.ifnames=0", (self.vm / "boot/grub/grub.cfg").read_text())
        for call in (
            "systemctl disable --now docker.service docker.socket",
            "systemctl enable triple-c-enrol.path triple-c-workspace.service triple-c-connect.service",
            "systemctl mask ssh.service ssh.socket",
        ):
            self.assertIn(call, self.vm_calls)
        self.assertEqual(len([call for call in self.vm_calls if " enable " in call]), 1)

    def test_a_user_with_a_password_is_a_failure(self):
        self.assertEqual(self.build(), 0, self.output)
        for field in ("$y$fake", ""):
            code = self.in_the_vm("install.sh", shadow=f"root:*:1::::::\nubuntu:{field}:1::::::\n")
            self.assertEqual(code, 1, field)
            self.assertIn("a user has a password", self.said)

    def test_the_template_is_no_particular_machine(self):
        self.assertEqual(self.build(), 0, self.output)
        self.assertEqual(self.in_the_vm("clean.sh"), 0, self.said)
        # There and empty: without the file, systemd enables all units.
        self.assertEqual((self.vm / "etc/machine-id").read_text(), "")
        for path in ("var/lib/docker", "var/lib/containerd", "etc/ssh/ssh_host_fake_key",
                     "root/.ssh/authorized_keys"):
            self.assertFalse((self.vm / path).exists(), path)
        self.assertEqual(self.vm_calls[0],
                         "systemctl stop docker.socket docker.service containerd.service")
        self.assertIn("cloud-init clean --logs --machine-id --configs all", self.vm_calls)
        # apt's own timer may be at work.
        self.assertIn("apt-get -o DPkg::Lock::Timeout=300 -y autoremove --purge", self.vm_calls)

    def test_the_commands_of_the_readme_work_when_pasted(self):
        """Into an interactive bash, which has its own idea of an exclamation mark."""
        blocks = re.findall(r"^```bash\n(.*?)^```$", (HERE / "README.md").read_text(), re.M | re.S)
        root = Path(tempfile.mkdtemp(dir=self.scratch))
        for name in "pveum pvesh qm docker ssh".split():
            stub = root / name
            stub.write_text("#!/usr/bin/python3 -I\nimport json, sys\n"
                            f"open('{root}/calls', 'a').write(json.dumps(['{name}', *sys.argv[1:]]) + '\\n')\n"
                            + ("sys.stdin.buffer.read()\n" if name == "ssh" else ""))
            stub.chmod(0o755)
        (root / "proxmox").mkdir()
        (root / "proxmox/build-template.sh").symlink_to(root / "qm")
        text = "".join(blocks).replace("cd /root/triple-c", "cd " + str(root))
        text = text.replace("tar -cf - ", f"tar -C {HERE.parent} --ignore-failed-read -cf - ")
        # The last line shows that all before it was read.
        done = subprocess.run(
            ["bash", "--norc", "--noprofile", "-i"], input=text + "\nqm finished\n", text=True,
            cwd=root, env={"PATH": f"{root}:/usr/bin:/bin", "HOME": str(root)}, timeout=30,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
        for trouble in ("event not found", "command not found", "syntax error", "unexpected"):
            self.assertNotIn(trouble, done.stdout)
        calls = [json.loads(line) for line in (root / "calls").read_text().splitlines()]
        self.assertEqual(calls[-1], ["qm", "finished"])
        acls = sorted(call[3:] for call in calls if call[:3] == ["pveum", "acl", "modify"])
        self.assertEqual(acls, sorted(
            [path, option, who, "--roles", role]
            for path, role in (("/pool/triple-c-web", "TripleCVMs"),
                               ("/storage/local-zfs", "TripleCStorage"),
                               ("/sdn/zones/localnetwork/vmbr0", "TripleCNetwork"))
            for option, who in (("--users", "triple-c@pve"), ("--tokens", "triple-c@pve!web"))))
        roles = {call[3]: call[5].split() for call in calls if call[:3] == ["pveum", "role", "add"]}
        self.assertEqual({name: len(privileges) for name, privileges in roles.items()},
                         {"TripleCVMs": 14, "TripleCStorage": 2, "TripleCNetwork": 1})
        # The service goes on without it, so nothing else would say that it is missing.
        self.assertIn("VM.Snapshot", roles["TripleCVMs"])
        # What is copied to the node is all that the script wants.
        copied = re.search(r"^tar -cf - (.*?) \|$", (HERE / "README.md").read_text(), re.M | re.S)[1]
        copied = copied.replace("\\\n", " ").split()
        self.assertEqual(sorted(copied), sorted([
            "proxmox/build-template.sh", "proxmox/ubuntu-cloud-image-key.asc", "proxmox/guest",
            "proxmox/image", "connector/triple-c-connect.service", "connector/dist/triple-c-connector"]))

    def test_old_disks_of_that_number_are_left_alone(self):
        self.assertEqual(self.build(BAD="volumes"), 1)
        self.assertEqual(self.changes(), [])

    def test_arguments_are_checked_before_anything_is_done(self):
        good = ("9000", "--connector", str(self.connector))
        text = self.scratch / "text"
        text.write_text("#!/bin/sh\n")
        dynamic = self.scratch / "dynamic"
        dynamic.write_bytes(program([1, 3]))
        for args in (
            ("9000",), ("--connector", str(self.connector)), (*good, "9001"), (*good, "--storage"),
            (*good, "--force"), ("99", *good[1:]), ("9000;reboot", *good[1:]), ("09000", *good[1:]),
            ("9000", "--connector", "/nowhere"), ("9000", "--connector", str(text)),
            ("9000", "--connector", str(dynamic)),
            (*good, "--storage", "--all"), (*good, "--storage", "nowhere"), (*good, "--storage", "off"),
            (*good, "--storage", "thick"),
            (*good, "--bridge", "vmbr0,firewall=0"), (*good, "--pool", "../x"), (*good, "--pool", "none"),
        ):
            with self.subTest(args):
                self.assertNotEqual(self.build(*args), 0)
                self.assertEqual(self.changes(), [])
                self.assertNotIn("curl", [call[0] for call in self.calls()])
        self.assertEqual(self.build(UID_SHOWN="1000"), 1)
        self.assertIn("root", self.output)

    def test_it_can_be_started_as_it_is(self):
        for path in (SCRIPT, HERE / "guest/triple-c-guest"):
            self.assertTrue(path.stat().st_mode & stat.S_IXUSR and os.access(path, os.X_OK))


if __name__ == "__main__":
    unittest.main()
