#!/bin/bash
# Builds the VM template of Triple-C on a Proxmox node. Run it there, as root.
#
#   build-template.sh VMID --connector FILE [--storage S] [--bridge B] [--pool P]
#
# See README.md. It changes nothing on the node but this one new VM, installs
# nothing, and uses only what is on a stock Proxmox VE 9. If it fails or is
# interrupted, it removes that VM and its own temporary folder.
set -euo pipefail

URL=https://cloud-images.ubuntu.com/releases/resolute/release
IMAGE=ubuntu-26.04-server-cloudimg-amd64.img
# UEC Image Automatic Signing Key <cdimage@ubuntu.com>. It is in the file beside
# this script, but what counts is this fingerprint.
KEY=D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81
# The service looks for this version in the template's description.
DESCRIPTION="Triple-C template version 1"
DISK_SIZE=20G

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
KEY_FILE=$HERE/ubuntu-cloud-image-key.asc
UNIT=$HERE/../connector/triple-c-connect.service
GUEST_FILES=(triple-c-guest triple-c-data.service triple-c-enrol.path triple-c-enrol.service
  triple-c-workspace.service docker.conf connect.conf tmpfiles.conf apt.conf)

say() { echo "[${SECONDS}s] $*"; }
die() { echo "build-template.sh: $*" >&2; exit 1; }
usage() {
  echo "usage: build-template.sh VMID --connector FILE [--storage S] [--bridge B] [--pool P]" >&2
  exit 2
}

VMID="" CONNECTOR="" STORAGE=local-zfs BRIDGE=vmbr0 POOL=triple-c-web
while [ $# -gt 0 ]; do
  case $1 in
    --connector | --storage | --bridge | --pool)
      [ $# -ge 2 ] || usage
      case $1 in
        --connector) CONNECTOR=$2 ;;
        --storage) STORAGE=$2 ;;
        --bridge) BRIDGE=$2 ;;
        --pool) POOL=$2 ;;
      esac
      shift 2 ;;
    -*) usage ;;
    *) [ -z "$VMID" ] || usage; VMID=$1; shift ;;
  esac
done
if [ -z "$VMID" ] || [ -z "$CONNECTOR" ]; then usage; fi

[[ $VMID =~ ^[1-9][0-9]{2,8}$ ]] || die "VMID must be a number from 100 to 999999999"
name='^[A-Za-z0-9][A-Za-z0-9._-]*$'
[[ $STORAGE =~ $name ]] || die "that is no name of a storage"
[[ $BRIDGE =~ $name ]] || die "that is no name of a bridge"
[[ $POOL =~ $name ]] || die "that is no name of a pool"

[ "$(id -u)" = 0 ] || die "must run as root, on the Proxmox node"
for tool in qm pvesh pvesm curl gpg gpgconf sha256sum genisoimage python3; do
  command -v "$tool" >/dev/null || die "$tool is missing; is this a Proxmox node?"
done
for file in "${GUEST_FILES[@]/#/$HERE/guest/}" "$UNIT" "$KEY_FILE" "$CONNECTOR"; do
  [ -f "$file" ] || die "$file is missing"
done
CONNECTOR=$(realpath -- "$CONNECTOR")
# It is not run here, only looked at: a program for Linux on x86_64 that needs
# no interpreter, that is, no libraries of the system.
python3 -I - "$CONNECTOR" <<'PY' || die "$CONNECTOR is not the static connector for x86_64; see README.md"
import struct, sys
data = open(sys.argv[1], "rb").read()
if data[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", data, 18)[0] != 62:
    sys.exit(1)
start, size, count = *struct.unpack_from("<Q", data, 32), *struct.unpack_from("<HH", data, 54)
kinds = [struct.unpack_from("<I", data, start + size * i)[0] for i in range(count)]
sys.exit(3 in kinds)
PY

# It is taken, or the datacenter's options do not allow it. Proxmox says which.
SAID=$(pvesh get /cluster/nextid --vmid "$VMID" 2>&1) || die "VMID $VMID cannot be used: $SAID"
pvesh get /pools --poolid "$POOL" >/dev/null 2>&1 || die "there is no pool $POOL"
TYPE=$(pvesm status --storage "$STORAGE" --content images 2>/dev/null \
  | awk -v name="$STORAGE" '$1 == name && $3 == "active" { print $2 }') || TYPE=""
[ -n "$TYPE" ] || die "storage $STORAGE is not active here, or not for the disks of VMs"
[ "$TYPE" != lvm ] || die "storage $STORAGE is plain LVM, which cannot hold templates; LVM-thin can"
# Disks that an earlier VM of this number left behind are not ours.
volumes() { pvesm list "$STORAGE" --vmid "$VMID" | tail -n +2; }
LEFT=$(volumes) || die "storage $STORAGE cannot be listed"
[ -z "$LEFT" ] || die "$STORAGE has disks of an earlier VM $VMID; take another VMID"

# How a VM is known to be the one made here: whatever happens, no other is
# removed. If `qm create` is interrupted, nothing else tells whether it worked.
MARK=building-$(od -An -N8 -tx8 /dev/urandom | tr -d ' ')
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/triple-c-template.XXXXXXXX")
TRIED=0 DONE=0 WAITING=""

# Runs a command that may take minutes. A signal ends it and the script at once:
# in the foreground, bash would first wait for it to finish.
patiently() {
  local code=0
  "$@" &
  WAITING=$!
  wait "$WAITING" || code=$?
  WAITING=""
  return "$code"
}

cleanup() {
  trap '' INT TERM HUP PIPE
  set +e
  [ -z "$WAITING" ] || kill "$WAITING" 2>/dev/null
  GNUPGHOME=$WORK/gpg gpgconf --kill all >/dev/null 2>&1
  rm -rf -- "${WORK:?}"
  [ "$TRIED" = 1 ] && [ "$DONE" = 0 ] || return
  if ! qm config "$VMID" 2>/dev/null | grep -q "^description: .*$MARK"; then
    echo "build-template.sh: not finished; there is no VM that is surely of this run, so none was removed." >&2
    echo "If creating it was cut off, there may be an empty one: see qm config $VMID" >&2
    return
  fi
  echo "build-template.sh: not finished; removing VM $VMID, which this run made" >&2
  qm stop "$VMID" >/dev/null 2>&1
  qm destroy "$VMID" --purge 1 --destroy-unreferenced-disks 0 >/dev/null \
    || echo "build-template.sh: VM $VMID could not be removed" >&2
  if [ -n "$(volumes 2>/dev/null)" ]; then
    echo "build-template.sh: look at what is left: pvesm list $STORAGE --vmid $VMID" >&2
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

say "downloading Ubuntu and checking its signature"
cd "$WORK"
for file in SHA256SUMS SHA256SUMS.gpg "$IMAGE"; do
  patiently curl -fsS --proto '=https' --retry 3 -o "$file" "$URL/$file"
done
export GNUPGHOME=$WORK/gpg
mkdir -m 700 "$GNUPGHOME"
gpg --quiet --batch --import "$KEY_FILE"
gpg --batch --status-fd 1 --verify SHA256SUMS.gpg SHA256SUMS >signature 2>/dev/null \
  || die "the signature of the Ubuntu image is not good"
grep -Eq "^\[GNUPG:\] VALIDSIG .* $KEY\$" signature \
  || die "the Ubuntu image is not signed with the expected key"
grep -Fx "$(sha256sum "$IMAGE" | cut -d' ' -f1) *$IMAGE" SHA256SUMS >/dev/null \
  || die "the Ubuntu image is not the one that was signed"

say "making the disk with our files"
mkdir -p seed/files
for file in "${GUEST_FILES[@]}"; do cp "$HERE/guest/$file" seed/files/; done
cp "$UNIT" seed/files/triple-c-connect.service
cp "$CONNECTOR" seed/files/triple-c-connector
echo "instance-id: $MARK" >seed/meta-data
cat >seed/user-data <<'YAML'
#cloud-config
package_update: true
package_upgrade: true
packages: [qemu-guest-agent, docker.io]
runcmd:
  - [systemctl, start, qemu-guest-agent]
YAML

# Runs in the VM, from that disk.
cat >seed/install.sh <<'VM'
#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/files"
units=/etc/systemd/system
systemctl disable --now docker.service docker.socket
install -D -m 0755 triple-c-guest /usr/local/lib/triple-c/triple-c-guest
install -D -m 0755 triple-c-connector /usr/local/bin/triple-c-connector
install -m 0644 triple-c-{data,enrol,workspace,connect}.service triple-c-enrol.path "$units"
install -D -m 0644 docker.conf "$units/docker.service.d/triple-c.conf"
install -D -m 0644 connect.conf "$units/triple-c-connect.service.d/triple-c.conf"
install -m 0644 tmpfiles.conf /etc/tmpfiles.d/triple-c.conf
install -m 0644 apt.conf /etc/apt/apt.conf.d/52triple-c
/usr/local/bin/triple-c-connector --version
systemctl daemon-reload
# Docker is started by triple-c-workspace.service only.
systemctl enable triple-c-enrol.path triple-c-workspace.service triple-c-connect.service
systemctl mask ssh.service ssh.socket
# Nobody signs in here: a field that does not begin with ! or * is a password,
# or none at all.
if awk -F: '$2 !~ /^[!*]/ { found = 1 } END { exit !found }' /etc/shadow; then
  echo "a user has a password"
  exit 1
fi
# The initrd of Ubuntu 26.04 calls the network card ens18, and cloud-init cannot
# rename it to the eth0 of Proxmox's configuration: the start would wait two
# minutes for a network that never comes. So the kernel's own name is kept.
echo 'GRUB_CMDLINE_LINUX="$GRUB_CMDLINE_LINUX net.ifnames=0"' >/etc/default/grub.d/99-triple-c.cfg
update-grub 2>/dev/null
grep -q net.ifnames=0 /boot/grub/grub.cfg
VM

# And this at the end. An empty machine-id gets a new one at the next start.
# Were the file missing, systemd would also enable all units, Docker among them.
cat >seed/clean.sh <<'VM'
#!/bin/bash
set -euo pipefail
systemctl stop docker.socket docker.service containerd.service
rm -rf /var/lib/docker /var/lib/containerd
apt-get -o DPkg::Lock::Timeout=300 -y autoremove --purge >/dev/null
apt-get clean
rm -rf /var/lib/apt/lists/*
rm -f /etc/ssh/ssh_host_* /root/.ssh/authorized_keys /home/*/.ssh/authorized_keys
rm -f /var/lib/systemd/random-seed /var/lib/systemd/credential.secret
rm -rf /var/lib/dhcp/* /var/lib/systemd/network/* /var/log/journal/*
cloud-init clean --logs --machine-id --configs all
: >/etc/machine-id
rm -f /var/lib/dbus/machine-id
sync
fstrim -a
VM
genisoimage -quiet -V cidata -J -r -o seed.iso seed

say "creating VM $VMID"
TRIED=1
qm create "$VMID" --name triple-c-template --pool "$POOL" --description "$MARK" \
  --ostype l26 --machine q35 --cpu x86-64-v2-AES --cores 2 --memory 2048 \
  --scsihw virtio-scsi-single --net0 "virtio,bridge=$BRIDGE" \
  --serial0 socket --vga serial0 --agent enabled=1,fstrim_cloned_disks=1 >/dev/null
qm disk import "$VMID" "$IMAGE" "$STORAGE" --target-disk scsi0 >/dev/null
OS=$(qm config "$VMID" | sed -n 's/^scsi0: \([^,]*\).*/\1/p')
[ -n "$OS" ] || die "the OS disk was not attached"
qm set "$VMID" --scsi0 "$OS,discard=on,ssd=1,iothread=1" --boot order=scsi0 >/dev/null
qm disk resize "$VMID" scsi0 "$DISK_SIZE" >/dev/null
qm disk import "$VMID" seed.iso "$STORAGE" --target-disk scsi9 >/dev/null

say "starting it; Ubuntu updates itself now, which takes some minutes"
qm start "$VMID" >/dev/null
# Runs a command in the VM, shows what it says and fails if it fails.
inside() {
  patiently qm guest exec "$VMID" --timeout "$1" -- /bin/bash -c "$2" >"$WORK/said" || return
  python3 -I -c '
import json, sys
result = json.load(open(sys.argv[1]))
sys.stdout.write(result.get("out-data", "") + result.get("err-data", ""))
sys.exit(0 if result.get("exitcode") == 0 else 1)' "$WORK/said"
}
UNTIL=$((SECONDS + 600))
until qm guest cmd "$VMID" ping >/dev/null 2>&1; do
  [ $SECONDS -lt $UNTIL ] || die "the guest agent did not answer; does $BRIDGE have DHCP and internet?"
  sleep 2
done
inside 1200 'cloud-init status --wait --long || { tail -n 50 /var/log/cloud-init-output.log; exit 1; }' \
  || die "Ubuntu's first start went wrong"

say "installing our files"
inside 120 'mkdir -p /run/seed && mount -o ro /dev/disk/by-label/cidata /run/seed && bash /run/seed/install.sh' \
  || die "the installation went wrong"

say "removing what makes it one particular machine"
inside 300 'cp /run/seed/clean.sh /run/clean.sh && umount /run/seed && bash /run/clean.sh' \
  || die "the clean-up in the VM went wrong"
qm shutdown "$VMID" --timeout 180 >/dev/null

say "making it a template"
qm disk unlink "$VMID" --idlist scsi9 --force 1 >/dev/null
qm set "$VMID" --ide2 "$STORAGE:cloudinit" --ipconfig0 ip=dhcp --ciupgrade 0 \
  --tags triple-c-template >/dev/null
CONFIG=$(qm config "$VMID")
if grep -Eq '^(scsi[1-9]|unused)' <<<"$CONFIG"; then die "the VM has a disk too many"; fi
qm template "$VMID" >/dev/null
# From here on the service accepts it, and nothing removes it any more.
qm set "$VMID" --description "$DESCRIPTION" >/dev/null
DONE=1
say "template $VMID is ready"
