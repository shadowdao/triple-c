#!/bin/bash
# Checks the program that looks into the folders of a system, web/server/src/files/triple-c-browse,
# with the Python that is here, and in containers without a network with the oldest one that it
# knows and with that of the workspace.
set -euo pipefail
cd "$(dirname "$0")/../../.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck web/files/tests/*.sh

# 3.9 and 3.14, as in web/moves/tests/run.sh.
IMAGES=(
  python:3.9-slim@sha256:2d97f6910b16bd338d3060f261f53f144965f755599aab1acda1e13cf1731b1b
  python:3.14-slim@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
)
# What web/ci/leftovers.sh removes, if this is stopped before its end.
NAME=tcw-ci-files-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')

# shellcheck disable=SC2317,SC2329
in_container() {
  tar -c web/files web/server/src/files web/server/static/files.js |
    docker run --rm -i --init --name "$NAME-$1" --network none --cap-drop ALL --memory 512m --pids-limit 100 \
      --user 1000:1000 --tmpfs /t:mode=1777,size=200m,nr_inodes=60000 -e TMPDIR=/t \
      --tmpfs /disks:mode=1777,size=20m --tmpfs /disks/small:mode=1777,size=1m \
      --tmpfs /disks/other:mode=1777,size=1m --tmpfs /disks/other/.triple-c-uploads:mode=700,uid=1000,size=1m \
      -e SMALL_DISK=/disks/small \
      "${IMAGES[$1]}" \
      sh -euc 'mkdir /t/web && tar -x -C /t/web && cd /t/web/web/files/tests && exec timeout 300 python3 -I -B test_browse.py'
}
# On some runners the tests run as root, to whom nothing is forbidden. There the containers
# are all.
# shellcheck disable=SC2317,SC2329
here() {
  if [ "$(id -u)" = 0 ]; then echo "not run here as root"; else python3 -I -B web/files/tests/test_browse.py; fi
}
# Nothing is left behind if this is stopped: the containers end by themselves.
named() {
  "${@:2}" 2>&1 | sed -u "s/^/$1: /"
}
RUNS=()
named here here &
RUNS+=($!)
for part in "${!IMAGES[@]}"; do
  named "container $part" in_container "$part" &
  RUNS+=($!)
done
failed=0
for run in "${RUNS[@]}"; do wait "$run" || failed=1; done
exit "$failed"
