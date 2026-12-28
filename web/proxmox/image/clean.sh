#!/bin/bash
# Removes from a machine what makes it one particular machine. Used for Proxmox and
# for AWS.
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
# An empty one gets a new ID at the next start. Were the file missing, systemd would
# also enable all units, Docker among them.
: >/etc/machine-id
rm -f /var/lib/dbus/machine-id
sync
fstrim -a
