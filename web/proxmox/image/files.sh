# What gets into an image beside Ubuntu, for Proxmox and for AWS. The scripts that
# build one read this file; they have a `die` that says why, and ends them.
# shellcheck shell=bash

KIT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
UNIT=$KIT/../connector/triple-c-connect.service
GUEST_FILES=(triple-c-guest triple-c-data.service triple-c-enrol.path triple-c-enrol.service
  triple-c-workspace.service docker.conf connect.conf tmpfiles.conf apt.conf)

# Whether all is there. The argument is the connector.
check_files() {
  local file
  for file in "${GUEST_FILES[@]/#/$KIT/guest/}" "$KIT/image/install.sh" "$KIT/image/clean.sh" "$UNIT" "$1"; do
    [ -f "$file" ] || die "$file is missing"
  done
  # It is not run here, only looked at: a program for Linux on x86_64 that needs
  # no interpreter, that is, no libraries of the system.
  python3 -I - "$1" <<'PY' || die "$1 is not the static connector for x86_64; see README.md"
import struct, sys
data = open(sys.argv[1], "rb").read()
if data[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", data, 18)[0] != 62:
    sys.exit(1)
start, size, count = *struct.unpack_from("<Q", data, 32), *struct.unpack_from("<HH", data, 54)
kinds = [struct.unpack_from("<I", data, start + size * i)[0] for i in range(count)]
sys.exit(3 in kinds)
PY
}

# Puts them into a new directory, as install.sh wants them.
copy_files() {
  local file
  mkdir "$2"
  for file in "${GUEST_FILES[@]}"; do cp "$KIT/guest/$file" "$2/"; done
  cp "$UNIT" "$2/triple-c-connect.service"
  cp "$1" "$2/triple-c-connector"
}
