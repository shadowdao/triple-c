#!/bin/bash
# Checks what runs on a Proxmox node and in a VM. Needs no root, KVM, Docker or
# Proxmox; only python3, shellcheck, systemd-analyze, e2fsprogs and util-linux.
set -euo pipefail
cd "$(dirname "$0")/.."

export PYTHONDONTWRITEBYTECODE=1
bash -n build-template.sh
shellcheck -x build-template.sh tests/run.sh
shellcheck -e SC2016 image/*.sh
python3 -I -c 'import ast, sys; ast.parse(open(sys.argv[1]).read())' guest/triple-c-guest

# The units, with programs that exist here and Docker's own unit left out.
UNITS=$(mktemp -d)
trap 'rm -r -- "$UNITS"' EXIT
mkdir "$UNITS/docker.service.d" "$UNITS/triple-c-connect.service.d"
cp guest/*.service guest/*.path ../connector/triple-c-connect.service "$UNITS"
cp guest/docker.conf "$UNITS/docker.service.d/triple-c.conf"
cp guest/connect.conf "$UNITS/triple-c-connect.service.d/triple-c.conf"
printf '[Service]\nExecStart=/bin/true\n' >"$UNITS/docker.service"
sed -i -E 's,^(Exec[A-Za-z]+=)/usr/local/\S+,\1/bin/true,' "$UNITS"/*.service
SAID=$(SYSTEMD_UNIT_PATH="$UNITS:" systemd-analyze verify --man=no \
  "$UNITS"/triple-c-*.{service,path} "$UNITS/docker.service" 2>&1) || { echo "$SAID"; exit 1; }
# It only warns about a setting that it does not know.
if grep -F "$UNITS" <<<"$SAID"; then exit 1; fi

python3 -I tests/test_guest.py
python3 -I tests/test_template.py
