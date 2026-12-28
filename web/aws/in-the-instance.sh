#!/bin/bash
# Runs as root in the instance that becomes the image, when cloud-init has started it.
# build-image.sh reads on the console how it went. Whatever happens, the instance
# turns itself off.
#
#   in-the-instance.sh MARK SHA256     the link to the archive is in the file `link` beside it
set -uo pipefail
cd "$(dirname "$0")" || exit 1
CONSOLE=${CONSOLE:-/dev/console}

if [ "$1" = work ]; then
  set -e
  # Ubuntu's own updates, and Docker.
  cloud-init status --wait --long || { tail -n 30 /var/log/cloud-init-output.log; exit 1; }
  # Not as an argument, which everybody on the machine could read.
  printf 'url = "%s"\n' "$(cat link)" \
    | curl -fsS --proto '=https' --retry 5 --max-time 600 -o files.tar --config -
  echo "$2  files.tar" | sha256sum --check --strict --quiet \
    || { echo "the archive is not the one that was sent"; exit 1; }
  mkdir unpacked
  tar -xf files.tar --no-same-owner -C unpacked
  # Ubuntu's images for AWS have an agent through which the account's administrators
  # can get into a machine. Nobody signs in here.
  if command -v snap >/dev/null; then
    # Ubuntu's own snaps are still being put in place at the first start.
    snap wait system seed.loaded
    # On its own line, so that a failure of it is none of "there is no agent".
    snaps=$(snap list)
    if grep -q '^amazon-ssm-agent ' <<<"$snaps"; then snap remove --purge amazon-ssm-agent; fi
    snaps=$(snap list)
    if grep -q '^amazon-ssm-agent ' <<<"$snaps"; then echo "the SSM agent is still there"; exit 1; fi
  fi
  if [ -e /usr/bin/amazon-ssm-agent ]; then echo "there is an SSM agent that is no snap"; exit 1; fi
  bash unpacked/install.sh
  bash unpacked/clean.sh
  exit 0
fi

if bash "$0" work "$2" >log 2>&1; then result="ok"; else result="failed"; fi
{
  [ "$result" = ok ] || { echo; tail -n 30 log; }
  # Several times: the kernel may write into the middle of a line.
  for _ in 1 2 3; do printf '\ntriple-c-image %s %s\n' "$1" "$result"; done
} >"$CONSOLE"
sync
# AWS collects what is on the console from time to time.
sleep 30
systemctl poweroff
