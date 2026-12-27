#!/bin/bash
# Installs triple-c-web-updater on the server of the web service, or a newer one. Run it as
# root. It changes nothing in the service, and keeps a configuration that is there.
set -euo pipefail
cd "$(dirname "$0")"

if [ "$(id -u)" -ne 0 ]; then
  echo "Run it as root." >&2
  exit 1
fi
for PROGRAM in docker ssh-keygen systemctl; do
  if ! command -v "$PROGRAM" >/dev/null; then
    echo "$PROGRAM is missing." >&2
    exit 1
  fi
done
docker compose version >/dev/null
if ! /usr/bin/python3 -Ic 'import sys, zoneinfo; zoneinfo.ZoneInfo("Europe/Berlin"); sys.exit(sys.version_info < (3, 10))'; then
  echo "It needs /usr/bin/python3, 3.10 or later, and the package tzdata." >&2
  exit 1
fi

CONFIG=/etc/triple-c-web-updater.conf
install -m 755 triple-c-web-updater /usr/local/sbin/triple-c-web-updater
install -m 644 triple-c-web-updater.service triple-c-web-updater.timer /etc/systemd/system/
if [ ! -e "$CONFIG" ]; then
  install -m 600 updater.conf.example "$CONFIG"
fi
systemctl daemon-reload
systemctl enable --now triple-c-web-updater.timer
echo "Edit $CONFIG. Then run \`triple-c-web-updater first\` once: it replaces an image"
echo "that was built here with the newest release."
