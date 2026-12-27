#!/usr/bin/python3 -I
"""Tries the kit on a real VM that is thrown away afterwards. It breaks things on purpose.

  python3 web/updates/trial.py pack >FILE       one file that carries the kit

In the workspace of the VM, as root:

  python3 FILE start --this-vm-may-be-destroyed
  python3 FILE next         the next step; again and again, also after each restart
  python3 FILE show         what came of the steps
  python3 FILE skip         goes on with the step after this one
  python3 FILE only NAME... only these steps from now on, from the first of them

Each step ends with YES or NO. If the VM restarts, or its power is cut, the connection
is lost: connect again and call `next`. Notes are in /workspace/.triple-c-trial, and
`output.txt` there has everything that was printed.
"""

import builtins
import json
import os
import re
import subprocess
import sys
import time
import uuid

KIT = SEND = None
PARTS = ("server/src/updates/triple-c-update", "server/src/updates/send.py")

NOTES = "/workspace/.triple-c-trial/notes.json"
SOCKET = "unix:///var/run/docker.sock"
PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
DOCKER_PACKAGES = ("docker.io", "docker-ce", "containerd", "containerd.io", "runc")
LOOSE = ("less", "nano", "tzdata")
MINUTE = 60


class No(Exception):
    """What was not as it should be."""


class Restarts(Exception):
    """The VM restarts, or will be cut off. The next part of the step is for later."""


def expect(is_so, text, *seen):
    if not is_so:
        raise No(" ".join([text, *(json.dumps(one) for one in seen)]))
    print(f"    good: {text}")


def print(*what, **how):  # noqa: A001
    """Also into a file, and at once: the power may be cut next."""
    builtins.print(*what, flush=True, **how)
    if os.path.isdir(os.path.dirname(NOTES)):
        with open(os.path.dirname(NOTES) + "/output.txt", "a") as file:
            builtins.print(*what, file=file, **how)
            file.flush()
            os.fsync(file.fileno())


# In the VM and in the workspace


def run(command, seconds=20 * MINUTE, env=None):
    done = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=seconds, env=env)
    return done.returncode, done.stdout, done.stderr


def image_of_workspace():
    code, image, said = run(["docker", "-H", SOCKET, "container", "inspect", "-f", "{{.Image}}", "workspace"])
    if code != 0:
        raise No(f"Docker does not answer: {said.strip()[:200]}")
    return image.strip()


def go_in(options, *command, env=None):
    """125 is Docker's own: the command has not begun. So it is while systemd executes
    itself anew, for a second or so."""
    end = time.monotonic() + 3 * MINUTE
    while True:
        try:
            done = run([*way_in(*options), *command], env=env)
        except No:
            done = 125, "", "Docker does not answer"
        if done[0] != 125 or time.monotonic() > end:
            return done
        print("    (Docker says 125, once more)")
        time.sleep(2)


def way_in(*more):
    """What the service will do: from the workspace into the VM."""
    os.makedirs("/tmp/triple-c-trial-docker", exist_ok=True)
    return [
        "docker", "--config", "/tmp/triple-c-trial-docker", "-H", SOCKET, "run", "--rm", "--privileged",
        "--pid=host", "--userns=host", "--network=none", "--entrypoint", "nsenter", *more, image_of_workspace(),
        "-t", "1", "-m", "-u", "-i", "-n", "-p", "--",
    ]  # fmt: skip


def kit(*arguments, env=None):
    """Calls it like the service will, and reads its line."""
    code, out, said = go_in(
        ("-e", "KIT"), "/usr/bin/python3", "-I", "-c", SEND, *arguments,
        env={**os.environ, "KIT": KIT, **(env or {})},
    )  # fmt: skip
    if code != 0 or out.count("\n") != 1:
        raise No(f"the kit said {code}: {out[:300]} {said[:500]}")
    if len(out) > 2048:
        raise No(f"the kit's answer has {len(out)} characters")
    return json.loads(out)


def vm(script, *arguments, may_fail=False):
    code, out, said = go_in(("-e", f"PATH={PATH}"), "/bin/bash", "-euc", script, "trial", *arguments)
    if code != 0 and not may_fail:
        raise No(f"in the VM: {script[:80]!r} said {code}: {said[-500:]}")
    return out


def vm_python(program, *arguments):
    return vm('exec /usr/bin/python3 -I -c "$@"', program, *arguments)


def workspace(script, *arguments):
    code, out, said = run(["/bin/bash", "-euc", script, "trial", *arguments])
    if code != 0:
        raise No(f"in the workspace: {script[:80]!r} said {code}: {said[-500:]}")
    return out


def background(name, program, *arguments):
    """Runs Python in the VM, beside us."""
    vm('systemd-run --quiet --collect --unit="$1" /usr/bin/python3 -I -c "${@:2}"', name, program, *arguments)


def boot():
    return vm("cat /proc/sys/kernel/random/boot_id").strip()


def restart():
    print("    The VM restarts. Connect again, then: next")
    vm("systemd-run --quiet --collect --on-active=3 systemctl reboot")
    raise Restarts


# Newer packages: the ones that are there, packed again with a higher version

NEWER = r"""
import glob, hashlib, os, re, subprocess, sys
number, script, names = sys.argv[1], sys.argv[2], sys.argv[3:]
here = "/var/tmp/triple-c-trial"
for part in ("base", "repo"):
    os.makedirs(f"{here}/{part}", exist_ok=True)
run = lambda *command, **more: subprocess.run(command, check=True, capture_output=True, text=True, **more).stdout
os.chmod(here, 0o755)
if not all(glob.glob(f"{here}/base/{name}_*.deb") for name in names):
    # A fresh system has no lists yet.
    run("apt-get", "-o", "DPkg::Lock::Timeout=600", "update")
for name in names:
    if not glob.glob(f"{here}/base/{name}_*.deb"):
        run("apt-get", "-o", "APT::Sandbox::User=root", "download", name, cwd=here + "/base")
    made = f"{here}/made"
    run("dpkg-deb", "-R", glob.glob(f"{here}/base/{name}_*.deb")[0], made)
    control = open(made + "/DEBIAN/control").read()
    control = re.sub(r"(?m)^(Version: .*)$", rf"\1+trial{number}", control)
    open(made + "/DEBIAN/control", "w").write(control)
    if script:
        open(made + "/DEBIAN/preinst", "w").write("#!/bin/sh\n" + script + "\n")
        os.chmod(made + "/DEBIAN/preinst", 0o755)
    run("rm", "-f", *glob.glob(f"{here}/repo/{name}_*"))
    run("dpkg-deb", "-Zgzip", "-z1", "-b", made, f"{here}/repo/{name}_{number}.deb")
    run("rm", "-r", made)
with open(here + "/repo/Packages", "w") as index:
    for path in sorted(glob.glob(here + "/repo/*.deb")):
        data = open(path, "rb").read()
        index.write(run("dpkg-deb", "-f", path).strip() + f"\nFilename: ./{os.path.basename(path)}\n"
                    f"Size: {len(data)}\nSHA256: {hashlib.sha256(data).hexdigest()}\n\n")
open("/etc/apt/sources.list.d/triple-c-trial.list", "w").write(f"deb [trusted=yes] copy:{here}/repo ./\n")
run("apt-get", "-o", "DPkg::Lock::Timeout=600", "update")
"""


def newer(notes, *names, in_workspace=False, script=""):
    """`script` runs before each of them is unpacked."""
    notes["newer"] = notes.get("newer", 0) + 1
    print(f"    packing again as newer: {' '.join(names)}")
    if in_workspace:
        workspace('exec /usr/bin/python3 -I -c "$@"', NEWER, str(notes["newer"]), script, *names)
    else:
        idle()
        vm_python(NEWER, str(notes["newer"]), script, *names)
    return f"+trial{notes['newer']}"


def versions(ask, *names):
    out = ask('dpkg-query -W -f \'${Package} ${db:Status-Abbrev} ${Version}\\n\' "$@"', *names)
    return {line.split()[0]: (line.split()[1], line.split()[2]) for line in out.splitlines()}


def expect_new(ask, end, *names):
    found = versions(ask, *names)
    expect(all(state == "ii" and version.endswith(end) for state, version in found.values()), f"installed is {end}", found)
    expect(ask("dpkg --audit") == "", "dpkg --audit is empty")


# Runs


def begin(notes, seconds=5 * MINUTE, identity=None):
    now = kit("state")
    notes["id"] = identity or str(uuid.uuid4())
    notes["boot"] = now["boot"]
    notes["began"] = time.time()
    save(notes)
    return kit("run", notes["id"], now["boot"], str(now["clock"] + seconds))["run"]


def wait(notes, minutes=90):
    """Until the run is over. The VM may restart meanwhile."""
    end = time.monotonic() + minutes * MINUTE
    last = None
    while time.monotonic() < end:
        try:
            now = kit("state")["run"]
        except (No, ValueError, subprocess.TimeoutExpired):
            now = None
        if now and now != last:
            print(f"    {time.strftime('%H:%M:%S')} {now['step']}, result {now['result']}, repairs {now['repairs']}")
            last = now
        if now and now["id"] == notes["id"] and now["step"] in ("ended", "cancelled"):
            print(f"    {time.time() - notes['began']:.0f} s since it was asked for")
            return now
        time.sleep(3)
    raise No(f"it did not end in {minutes} minutes")


def expect_run(notes, result, **more):
    now = wait(notes, **more)
    expect((now["step"], now["result"]) == ("ended", result), f"ended with {result}", now)
    return now


def log_lines():
    return int(vm("cat /var/log/dpkg.log 2>/dev/null | wc -l"))


def idle():
    """After a start Ubuntu's own timers and the workspace come first."""
    end = time.monotonic() + 15 * MINUTE
    while time.monotonic() < end:
        # The names are cut to 15 characters, so this one also finds a service of Ubuntu's
        # that always runs, and only waits for a shutdown.
        found = vm("pgrep -ax 'apt-get|dpkg|unattended-upgr' || true")
        if all("unattended-upgrade-shutdown" in line for line in found.splitlines()):
            return
        time.sleep(3)
    raise No("something else installs packages for 15 minutes")


HOLD = """
import fcntl, sys, time
file = open("/var/lib/dpkg/lock-frontend", "a")
fcntl.lockf(file, fcntl.LOCK_EX)
open("/run/triple-c-trial-held", "w").close()
time.sleep(float(sys.argv[1]))
"""


def hold_lock(seconds):
    idle()
    vm("rm -f /run/triple-c-trial-held")
    background("triple-c-trial-hold", HOLD, str(seconds))
    vm("for i in $(seq 100); do [ -e /run/triple-c-trial-held ] && exit 0; sleep 0.1; done; exit 1")


# The steps. A step is a list of parts; after a restart it goes on with the next one.


def way(notes):
    print(vm("uname -r; lsblk; findmnt /boot || echo '/boot is no disk of its own'; free -m; df -h /; "
             "systemctl is-enabled unattended-upgrades || true; ls -l /run/reboot-required 2>&1 || true"))  # fmt: skip
    real = vm("uname -r").strip()
    before = vm("cat /etc/hostname; dpkg-query -W | sha256sum")
    began = time.time()
    said = kit("check")
    print(f"    {time.time() - began:.1f} s for a check\n    {json.dumps(said)}")
    expect(said["vm"] and said["vm"]["kernel"] == real and said["boot"] == boot(), "it speaks of the VM")
    expect(said["workspace"] and said["workspace"]["claude"], "it sees the workspace and Claude Code")
    wrong = kit("check", env={"DOCKER_HOST": "tcp://192.0.2.1:1"})
    expect(wrong["vm"] == said["vm"], "a wrong DOCKER_HOST in the workspace changes nothing")
    expect(said["works"] is False, "nobody works without a terminal")
    workspace("cp /usr/bin/sleep /tmp/claude; setsid /tmp/claude 60 >/dev/null 2>&1 </dev/null &")
    time.sleep(1)
    expect(kit("check")["works"] is True, "a claude without a terminal is seen")
    workspace("pkill -xf '/tmp/claude 60'; rm /tmp/claude")
    expect(before == vm("cat /etc/hostname; dpkg-query -W | sha256sum"), "a check changes no package")


def prepare_restart(notes):
    restart()


def prepare(notes):
    print(f"    the VM is up for {vm('cut -d. -f1 /proc/uptime').strip()} s")
    before, began = log_lines(), time.time()
    kit("prepare")
    while (now := kit("state"))["preparing"]:
        if time.time() - began > 15 * MINUTE:
            raise No("it is still preparing after 15 minutes")
        time.sleep(3)
    print(f"    {time.time() - began:.0f} s, " + vm("du -sh /var/lib/triple-c-update/archives | cut -f1").strip())
    expect(now["prepare_failed"] is None and now["prepared_at"], "it is prepared", now)
    ours = vm("tail -n +$(($1 + 1)) /var/log/dpkg.log | grep -cE ' (install|upgrade) (docker.io|containerd)' || true", str(before))
    expect(ours.strip() == "0", "nothing of ours was installed")


def late(notes):
    hold_lock(60)
    before = log_lines()
    begin(notes, seconds=20)
    now = wait(notes, minutes=3)
    expect(now["step"] == "cancelled" or now["result"] == "locked", "it did not begin while the lock was held", now)
    time.sleep(70)
    expect(log_lines() == before, "nothing was installed after the lock was free")


def called_off(notes):
    hold_lock(60)
    before = log_lines()
    begin(notes)
    time.sleep(5)
    expect(kit("cancel", notes["id"])["run"]["step"] == "cancelled", "it is called off")
    other = str(uuid.uuid4())
    kit("cancel", other)
    expect(begin(notes, identity=other)["step"] == "cancelled", "a run that comes after it was called off does not begin")
    time.sleep(70)
    expect(log_lines() == before, "nothing was installed after the lock was free")


CUT_CONNECTION = """
import subprocess, time
time.sleep(4)
subprocess.run(["systemctl", "stop", "triple-c-connect.service"])
time.sleep(25)
subprocess.run(["systemctl", "start", "triple-c-connect.service"])
"""


def update(notes):
    workspace("docker -H $1 rm -f triple-c-trial-other >/dev/null 2>&1 || true; "
              "docker -H $1 run -d --name triple-c-trial-other --restart unless-stopped --entrypoint sleep $2 infinity",
              SOCKET, image_of_workspace())  # fmt: skip
    notes["new"] = newer(notes, "docker.io", "containerd")
    notes["lines"] = log_lines()
    print("    The connection is cut for 25 s now, and later the VM restarts. Connect again, then: next")
    advance(notes)
    begin(notes)
    background("triple-c-trial-connection", CUT_CONNECTION)
    wait(notes)


def updated(notes):
    expect_run(notes, "ok")
    said = kit("check")
    print(f"    {json.dumps(said)}")
    expect(said["boot"] != notes["boot"], "the VM has restarted")
    expect_new(vm, notes["new"], "docker.io", "containerd")
    expect(not said["old_runs"] and not said["still_old"], "nothing old runs")
    expect(said["vm"]["waiting"] == 0 and said["workspace"]["waiting"] == 0, "nothing waits")
    order = vm("tail -n +$(($1 + 1)) /var/log/dpkg.log | awk '$3 == \"upgrade\" || $3 == \"install\" { print $4 }'", str(notes["lines"]))
    names = [name.split(":")[0] for name in order.split()]
    first = min(names.index(name) for name in names if name in DOCKER_PACKAGES)
    print(f"    {len(names)} packages in the VM")
    expect(all(name in DOCKER_PACKAGES for name in names[first:]), "Docker came last", names[first:])
    expect(workspace("docker -H $1 inspect -f '{{.State.Running}}' triple-c-trial-other", SOCKET).strip() == "true", "the other container runs again")
    print(workspace("node --version; git --version; docker -H $1 version -f '{{.Server.Version}}'; ls / >/dev/null; "
                    "su claude -lc 'PATH=$HOME/.local/bin:$PATH claude --version'", SOCKET))  # fmt: skip
    print("    Look yourself: does a new terminal open?")


def again(notes):
    begin(notes)
    expect_run(notes, "ok", minutes=15)
    expect(boot() == notes["boot"], "it did not restart")


# Kernels

KERNELS = """
import importlib.machinery, importlib.util, json, os, re, subprocess, sys
loader = importlib.machinery.SourceFileLoader("kit", "/usr/local/lib/triple-c/triple-c-update")
kit = importlib.util.module_from_spec(importlib.util.spec_from_loader("kit", loader))
sys.dont_write_bytecode = True
loader.exec_module(kit)
"""
INSTALL_OLDER = KERNELS + r"""
newest = kit.newest_kernel()
found = subprocess.run(["apt-cache", "search", "--names-only", r"^linux-image-[0-9.]+-[0-9]+-generic$"], capture_output=True, text=True).stdout
found = [line.split()[0].removeprefix("linux-image-") for line in found.splitlines()]
older = [name for name in found if kit.kernel_key(name) < kit.kernel_key(newest)]
if older:
    old = max(older, key=kit.kernel_key)
    subprocess.run(["apt-get", "-y", "-q", "-o", "DPkg::Lock::Timeout=600", "install", "linux-image-" + old, "linux-modules-" + old],
                   check=True, stdout=2, env={**os.environ, "DEBIAN_FRONTEND": "noninteractive"})
    subprocess.run(["update-grub"], check=True, stdout=2)
print(json.dumps([old if older else None, newest]))
"""
START_WITH = KERNELS + """
subprocess.run(["rm", "-f", kit.KERNEL], check=True)
subprocess.run(["grub-reboot", kit.entry_of(sys.argv[1])], check=True)
"""


def older_kernel(notes):
    idle()
    vm("apt-get -q -o DPkg::Lock::Timeout=600 update >&2")
    notes["old"], notes["newest"] = json.loads(vm_python(INSTALL_OLDER))
    expect(notes["old"], f"Ubuntu's archive has a kernel older than {notes['newest']}; without one this cannot be shown")
    vm_python(START_WITH, notes["old"])
    advance(notes)
    restart()


def lies_unused(notes):
    said = kit("check")
    expect(said["vm"]["kernel"] == notes["old"], "the older kernel runs", said["vm"])
    expect(said["vm"]["kernel_new"] == notes["newest"] and said["old_runs"], "the kit sees that a newer one lies unused")
    print("    The VM restarts soon. Connect again, then: next")
    advance(notes)
    begin(notes)
    wait(notes)


def new_kernel(notes):
    expect_run(notes, "ok")
    expect(vm("uname -r").strip() == notes["newest"], "the newest kernel runs")
    end = time.monotonic() + 11 * MINUTE
    while "trying" in vm("cat /var/lib/triple-c-update/kernel.json") and time.monotonic() < end:
        time.sleep(3)
    saved = vm("grub-editenv - list")
    expect("saved_entry=gnulinux-advanced" in saved and f"gnulinux-{notes['newest']}-advanced" in saved, "it is the default", saved)
    advance(notes)
    restart()


def stays(notes):
    expect(vm("uname -r").strip() == notes["newest"], "after one more restart it still runs")
    expect(not kit("check")["old_runs"], "nothing old runs")


def broken_kernel(notes):
    expect(notes.get("old"), "there is an older kernel (step `kernel`)")
    vm_python(START_WITH, notes["old"])
    advance(notes)
    restart()


def break_it(notes):
    expect(vm("uname -r").strip() == notes["old"], "the older kernel runs")
    vm('cp -a "/boot/initrd.img-$1" /var/tmp/triple-c-trial/initrd; '
       'dd if=/dev/zero of="/boot/initrd.img-$1" bs=1M count=16 conv=fsync,notrunc 2>/dev/null; sync', notes["newest"])  # fmt: skip
    print("    The VM restarts and should NOT come up. Wait 5 minutes; if it is not there, switch it off\n"
          "    and on at Proxmox, once. Connect again, then: next")  # fmt: skip
    advance(notes)
    begin(notes)
    wait(notes)


def old_is_back(notes):
    expect(vm("uname -r").strip() == notes["old"], "the old kernel came back by itself")
    said = kit("check")
    expect(said["vm"]["kernel_failed"] == notes["newest"], "the kit says which one failed", said["vm"])
    expect(said["vm"]["kernel_new"] == notes["old"] and not said["old_runs"], "it does not try it again")
    vm('cp -a /var/tmp/triple-c-trial/initrd "/boot/initrd.img-$1"; rm -f /var/lib/triple-c-update/kernel.json; sync', notes["newest"])


# Power cuts. The kernel restarts the machine at once, without writing anything.

CUT = """
import os, re, sys, time
path, words = sys.argv[1:]
file = open(path)
file.seek(0, 2)
rest = ""
while True:
    rest = (rest + file.read())[-4096:]
    if re.search(words, rest):
        open("/proc/sysrq-trigger", "w").write("b")
    time.sleep(0.002)
"""
OFFLINE = """
import json, subprocess, time
start = time.monotonic()
def rules(what):
    for program in ("iptables", "ip6tables"):
        for chain in ("INPUT", "OUTPUT"):
            subprocess.run([program, "-w", what, chain, "!", "-i" if chain == "INPUT" else "-o", "lo", "-j", "DROP"])
rules("-I")
boot = open("/proc/sys/kernel/random/boot_id").read().strip()
while time.monotonic() - start < 600:
    run = json.load(open("/var/lib/triple-c-update/state.json"))["run"]
    if run["step"] == "ended" or (run["step"] == "restarting" and run["boot"] != boot):
        open("/var/tmp/triple-c-trial/finished-offline", "w").close()
        break
    time.sleep(1)
if not (run["step"] == "restarting" and run["boot"] == boot):
    subprocess.run(["systemctl", "disable", "triple-c-trial-offline.service"])
rules("-D")
"""
OFFLINE_UNIT = """[Unit]
DefaultDependencies=no
After=local-fs.target
Before=network-pre.target
Wants=network-pre.target
[Service]
Type=exec
ExecStart=/usr/bin/python3 -I /var/tmp/triple-c-trial/offline.py
[Install]
WantedBy=multi-user.target
"""
WRITE = "import sys; open(sys.argv[1], 'w').write(sys.argv[2])"


def cut(names, words, in_workspace=False, offline=False):
    """Two parts: the cut, and what came after it."""

    def do(notes):
        idle()
        chosen = [name.replace("KERNEL", vm("uname -r").strip()) for name in names]
        notes["names"] = chosen
        notes["new"] = newer(notes, *chosen, in_workspace=in_workspace)
        path = "/var/log/dpkg.log"
        if in_workspace:
            process = workspace("docker -H $1 inspect -f '{{.State.Pid}}' workspace", SOCKET).strip()
            path = f"/proc/{process}/root{path}"
        vm("rm -f /var/tmp/triple-c-trial/finished-offline")
        if offline:
            vm_python(WRITE, "/var/tmp/triple-c-trial/offline.py", OFFLINE)
            vm_python(WRITE, "/etc/systemd/system/triple-c-trial-offline.service", OFFLINE_UNIT)
            vm("systemctl daemon-reload; systemctl enable triple-c-trial-offline.service; sync")
        vm("touch $1", path)
        background("triple-c-trial-cut", CUT, path, words)
        print("    The power is cut soon. Connect again" + (" (up to 10 minutes without a network)" if offline else "") + ", then: next")
        advance(notes)
        begin(notes)
        wait(notes)
        vm("systemctl stop triple-c-trial-cut.service", may_fail=True)

    def look(notes):
        now = expect_run(notes, "cut_off")
        expect(now["repairs"] >= 1, "it was cut off, and the VM repaired itself")
        if offline:
            vm("test -e /var/tmp/triple-c-trial/finished-offline")
            print("    good: it finished without a network")
        if not in_workspace:
            expect_new(vm, notes["new"], *notes["names"])
        expect(vm("systemctl is-enabled triple-c-update-repair.service 2>&1 || true").strip() != "enabled", "the repair is switched off")
        # As the service will: once more, since nobody has looked at the workspace.
        print("    once more; the VM may restart. Connect again, then: next")
        advance(notes)
        begin(notes)
        wait(notes)

    def mended(notes):
        expect_run(notes, "ok")
        expect_new(workspace if in_workspace else vm, notes["new"], *notes["names"])
        expect(workspace("dpkg --audit") == "", "dpkg --audit is empty in the workspace")
        expect(not kit("check")["old_runs"], "nothing old runs")

    return [do, look, mended]


# A program that looks old after each start

SELF_UNIT = """[Service]
ExecStart=/bin/sh -c 'cp "$$(readlink -f /usr/bin/python3)" /usr/bin/triple-c-trial-self; /usr/bin/triple-c-trial-self -c "import time; time.sleep(1e8)" & sleep 2; rm /usr/bin/triple-c-trial-self; wait'
[Install]
WantedBy=multi-user.target
"""


def small_one(ask):
    return next(name for name in LOOSE if ask("dpkg-query -W $1 2>/dev/null || true", name).strip())


def refuses(notes):
    notes["vm"], notes["ws"] = small_one(vm), "git"
    newer(notes, notes["vm"], script="exit 1")
    newer(notes, notes["ws"], script="exit 1", in_workspace=True)
    notes["other"] = newer(notes, "containerd")
    print("    The VM restarts soon. Connect again, then: next")
    advance(notes)
    begin(notes)
    wait(notes)


def says_so(notes):
    now = expect_run(notes, "dpkg")
    expect(now["stayed"] == 2, "it says that 2 packages stayed old", now)
    expect_new(vm, notes["other"], "containerd")
    expect(workspace("dpkg --audit") == "", "dpkg --audit is empty in the workspace")
    notes["new_vm"] = newer(notes, notes["vm"])
    notes["new_ws"] = newer(notes, notes["ws"], in_workspace=True)
    print("    The same packages, which refuse no more. The VM may restart. Connect again, then: next")
    advance(notes)
    begin(notes)
    wait(notes)


def goes_well_then(notes):
    now = expect_run(notes, "ok")
    expect(now["stayed"] == 0, "nothing stayed old")
    expect_new(vm, notes["new_vm"], notes["vm"])
    expect_new(workspace, notes["new_ws"], notes["ws"])


def refused_restart(notes):
    # Only until the next start, whoever brings that about.
    vm("systemctl mask --runtime reboot.target")
    newer(notes, "containerd")
    print("    systemd refuses the restart now. The kit asks for 5 minutes and then uses force:\n"
          "    the VM restarts after 6 to 8 minutes. If it has not after 25, there is a NO.\n"
          "    Connect again, then: next")  # fmt: skip
    advance(notes)
    begin(notes)
    wait(notes)


def came_all_the_same(notes):
    now = expect_run(notes, "ok")
    if boot() == notes["boot"]:
        vm("systemctl unmask --runtime reboot.target")
        raise No(f"it did not restart, but it ended {json.dumps(now)}")
    said = kit("check")
    expect(not said["old_runs"], "it restarted, and nothing old runs")
    print(vm("grep -c 'systemctl reboot' /var/log/triple-c-update.log; grep -A3 -- '--force reboot' /var/log/triple-c-update.log || true"))
    expect("--force reboot" in vm("cat /var/log/triple-c-update.log"), "it needed force")


# Somebody else's installation, which runs when the restart is due

SOMEBODY = r"""
import json, os, re, subprocess, sys, time
where, path = sys.argv[1:]
if where == "vm":
    # Just before the kit uses force.
    state = "/var/lib/triple-c-update/state.json"
    while not os.path.exists(state) or json.load(open(state))["run"]["step"] != "restarting":
        time.sleep(0.1)
    time.sleep(280)
    enter = []
else:
    # Later Docker may not start anything, and earlier it could be over too soon.
    log = open("/var/log/dpkg.log")
    log.seek(0, 2)
    seen = ""
    while not re.search(r" upgrade containerd", seen):
        seen += log.read()
        time.sleep(0.01)
    enter = ["docker", "-H", "unix:///var/run/docker.sock", "exec", "-d", "-e", "PATH=/usr/sbin:/usr/bin:/sbin:/bin", "workspace"]
subprocess.run([*enter, "dpkg", "--force-confdef", "--force-confold", "-i", path], stdin=subprocess.DEVNULL)
"""
HERE = "/var/tmp/triple-c-trial"
SLOW = f"date +%s >{HERE}/began; sync; sleep 60; date +%s >{HERE}/went-on; sync"


def somebody_installs(in_workspace):
    """The kit has to wait. In the workspace systemd would not. In the VM apt's inhibitor would
    hold only until the kit uses force, so there the restart is refused for 5 minutes."""
    ask = workspace if in_workspace else vm

    def do(notes):
        idle()
        ask("mkdir -p $1; rm -f $1/began $1/went-on", HERE)
        notes["theirs"] = "git" if in_workspace else small_one(vm)
        path = f"{HERE}/{notes['theirs']}.deb"
        notes["their_version"] = newer(notes, notes["theirs"], in_workspace=in_workspace, script=SLOW)
        # Not offered: the kit must not install it.
        ask('cd $1; mv repo/$2_*.deb "$3"; sed -i "/^Package: $2$/,/^$/d" repo/Packages; '
            "apt-get -q -o DPkg::Lock::Timeout=600 update >/dev/null", HERE, notes["theirs"], path)  # fmt: skip
        notes["new"] = newer(notes, "containerd")
        if not in_workspace:
            vm("systemctl mask --runtime reboot.target")
        background("triple-c-trial-somebody", SOMEBODY, "workspace" if in_workspace else "vm", path)
        print(f"    When the restart is due, somebody installs a package for a minute. The VM restarts\n"
              f"    in about {2 if in_workspace else 7} minutes. Connect again, then: next")  # fmt: skip
        advance(notes)
        begin(notes)
        wait(notes)

    def look(notes):
        expect_run(notes, "ok")
        expect(boot() != notes["boot"], "the VM has restarted")
        expect(ask("ls $1", HERE).split().count("began") == 1, "the other installation had begun")
        times = ask("cat $1/began; cat $1/went-on || true", HERE).split()
        expect(len(times) == 2, "it went on to its end before the restart", times)
        expect_new(ask, notes["their_version"], notes["theirs"])
        expect_new(vm, notes["new"], "containerd")
        if not in_workspace:
            expect("--force reboot" in vm("cat /var/log/triple-c-update.log"), "then the kit used force")

    return [do, look]


# The kit alone is killed while the workspace's packages are installed

KILL = """
import os, signal, subprocess, sys, time
while not os.path.exists(sys.argv[1]):
    time.sleep(0.02)
subprocess.run(["systemctl", "kill", "--kill-whom=main", "--signal=KILL", "triple-c-update-run.service"], check=True)
open("/run/triple-c-trial-killed", "w").close()
"""


def killed_alone(is_switched_off):
    def do(notes):
        idle()
        process = workspace("docker -H $1 inspect -f '{{.State.Pid}}' workspace", SOCKET).strip()
        workspace("mkdir -p $1; rm -f $1/began $1/went-on", HERE)
        vm("rm -f /run/triple-c-trial-killed")
        notes["new"] = newer(notes, "git", in_workspace=True, script=SLOW)
        background("triple-c-trial-kill", KILL, f"/proc/{process}/root{HERE}/began")
        begin(notes)
        vm("for i in $(seq 1200); do [ -e /run/triple-c-trial-killed ] && exit 0; sleep 0.1; done; exit 1")
        # The question that starts the repair.
        kit("state")
        time.sleep(10)
        now = kit("state")["run"]
        expect(not os.path.exists(f"{HERE}/went-on"), "the kit was killed, and dpkg still works in the workspace")
        expect(now["step"] == "installing", "so it is not over", now)
        print("    The VM may restart. Connect again, then: next")
        advance(notes)
        if is_switched_off:
            restart()
        wait(notes)

    def look(notes):
        now = expect_run(notes, "cut_off")
        # At a shutdown systemd waits for the kit, and only then ends Docker.
        expect(os.path.exists(f"{HERE}/went-on"), "it was over only when dpkg had ended", now)
        print("    once more, as the service will. The VM may restart. Connect again, then: next")
        advance(notes)
        begin(notes)
        wait(notes)

    def mended(notes):
        now = expect_run(notes, "ok")
        expect(now["stayed"] == 0, "nothing stayed old")
        expect_new(workspace, notes["new"], "git")

    return [do, look, mended]


def replaces_itself(notes):
    vm_python(WRITE, "/etc/systemd/system/triple-c-trial-self.service", SELF_UNIT)
    vm("systemctl daemon-reload; systemctl enable --now triple-c-trial-self.service; sleep 4; pgrep -f /usr/bin/triple-c-trial-self >/dev/null")
    notes["new"] = newer(notes, small_one(vm))
    print("    The VM restarts soon. Connect again, then: next")
    advance(notes)
    begin(notes)
    wait(notes)


def only_once(notes):
    expect_run(notes, "ok")
    expect(boot() != notes["boot"], "it restarted once")
    time.sleep(3)
    said = kit("check")
    expect(said["still_old"] and not said["old_runs"], "it says that something still looks old", said["old_runs"], said["still_old"])
    begin(notes)
    expect_run(notes, "ok", minutes=15)
    expect(boot() == notes["boot"], "it does not restart again")
    vm("systemctl disable --now triple-c-trial-self.service")


STEPS = [
    ("way", "The way into the VM, and a check", [way]),
    ("prepare", "Preparing right after a start", [prepare_restart, prepare]),
    ("late", "A lock that is held past the time", [late]),
    ("cancel", "Calling off, and a run that comes after it", [called_off]),
    ("update", "An update with a new Docker, and a lost connection", [update, updated]),
    ("again", "Once more, with nothing to do", [again]),
    ("kernel", "A newer kernel that somebody else installed, and a second restart", [older_kernel, lies_unused, new_kernel, stays]),
    ("cut-containerd", "Power cut while containerd is exchanged", cut(["containerd"], r"status half-installed containerd:")),
    ("cut-docker", "Power cut while docker.io is exchanged, then no network", cut(["docker.io"], r"status half-installed docker\.io:", offline=True)),
    ("cut-kernel", "Power cut while a kernel is set up", cut(["linux-image-KERNEL"], r"status half-configured linux-image-")),
    ("cut-workspace", "Power cut during the workspace's packages", cut(["git"], r"status half-installed git:", in_workspace=True)),
    ("self", "A program that always looks old", [replaces_itself, only_once]),
    ("refuses", "Packages that refuse to be installed", [refuses, says_so, goes_well_then]),
    ("refused-restart", "A restart that systemd refuses", [refused_restart, came_all_the_same]),
    ("others-vm", "Somebody installs a package in the VM when the restart is due", somebody_installs(False)),
    ("others-workspace", "The same in the workspace", somebody_installs(True)),
    ("killed", "The kit alone is killed while the workspace installs", killed_alone(False)),
    ("killed-stopped", "The same, and then the VM is restarted", killed_alone(True)),
    ("broken-kernel", "A kernel that does not start", [broken_kernel, break_it, old_is_back]),
]  # fmt: skip


# Going on


def load():
    try:
        with open(NOTES) as file:
            return json.load(file)
    except FileNotFoundError:
        sys.exit("First: start --this-vm-may-be-destroyed")


def save(notes):
    os.makedirs(os.path.dirname(NOTES), exist_ok=True)
    with open(NOTES + ".new", "w") as file:
        json.dump(notes, file)
        file.flush()
        os.fsync(file.fileno())
    os.rename(NOTES + ".new", NOTES)
    descriptor = os.open(os.path.dirname(NOTES), os.O_RDONLY)
    os.fsync(descriptor)
    os.close(descriptor)


def advance(notes):
    """From here on `next` goes on with the next part, whatever happens to us."""
    notes["part"] += 1
    save(notes)


def steps(notes):
    only = notes.get("only")
    return [step for step in STEPS if not only or step[0] in only]


def finish(notes, result):
    name, title, _ = steps(notes)[notes["step"]]
    notes["results"][name] = result
    notes["step"] += 1
    notes["part"] = 0
    save(notes)
    print(f"{result.split(':')[0]}  {name}: {title}{result.partition(':')[1]}{result.partition(':')[2]}")
    if notes["step"] < len(steps(notes)):
        name, title, _ = steps(notes)[notes["step"]]
        print(f"Then: next  ({name}: {title})")


def go_on(notes):
    mine = steps(notes)
    if notes["step"] >= len(mine):
        return show(notes)
    name, title, parts = mine[notes["step"]]
    print(f"--- {notes['step'] + 1} of {len(mine)}, {name}: {title} (part {notes['part'] + 1} of {len(parts)})")
    try:
        while notes["part"] < len(parts):
            part = notes["part"]
            if parts[part] is prepare_restart:
                advance(notes)
            parts[part](notes)
            if notes["part"] == part:
                advance(notes)
    except Restarts:
        return None
    except (No, ValueError, KeyError, subprocess.TimeoutExpired) as no:
        return finish(notes, f"NO: {type(no).__name__ + ' ' if not isinstance(no, No) else ''}{no}")
    return finish(notes, "YES")


def show(notes):
    for name, title, _ in steps(notes):
        result, _, why = notes["results"].get(name, "-").partition(": ")
        print(f"{result:7}  {name}: {title}" + (f"\n         {why}" if why else ""))


def pack():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    kit_text, send_text = (open(os.path.join(here, part)).read() for part in PARTS)
    with open(__file__) as file:
        text = file.read()
    print(text.replace("\nKIT = SEND = None\n", f"\nKIT = {kit_text!r}\nSEND = {send_text!r}\n", 1), end="")


def main():
    verb = sys.argv[1:]
    if verb == ["pack"]:
        return pack()
    if KIT is None:
        sys.exit("Pack it first: python3 web/updates/trial.py pack >FILE")
    if verb == ["start", "--this-vm-may-be-destroyed"]:
        if os.getuid() != 0:
            sys.exit("It has to run as root, in the workspace.")
        save({"step": 0, "part": 0, "results": {}})
        return print("Then: next")
    if verb == ["next"]:
        return go_on(load())
    if verb == ["show"]:
        return show(load())
    if verb[:1] == ["only"] and verb[1:]:
        if unknown := set(verb[1:]) - {name for name, _, _ in STEPS}:
            sys.exit(f"There is no step {', '.join(sorted(unknown))}.")
        notes = load()
        notes |= {"only": verb[1:], "step": 0, "part": 0}
        save(notes)
        return print("Then: next")
    if verb == ["skip"]:
        return finish(load(), "skipped")
    sys.exit(__doc__)


if __name__ == "__main__":
    main()
