#!/bin/bash
# Installs the files beside this in a machine with Ubuntu. Used for Proxmox and for AWS.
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
