#!/bin/bash
# Checks the program that puts a copied project into a system, web/server/src/moves/triple-c-move
# and triple-c-files, with the Python and the git that are here, and in containers without a network
# with the oldest Python that it knows and with that of the workspace. There it also gets a disk
# that is really full, and has no git: what needs it is only tested here.
set -euo pipefail
cd "$(dirname "$0")/../../.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck web/moves/tests/*.sh

# 3.9 and 3.14.
IMAGES=(
  python:3.9-slim@sha256:2d97f6910b16bd338d3060f261f53f144965f755599aab1acda1e13cf1731b1b
  python:3.14-slim@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
)
git --version
# What web/ci/leftovers.sh removes, if this is stopped before its end.
NAME=tcw-ci-move-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')
LOGS=$(mktemp -d)
# Called by the trap.
# shellcheck disable=SC2317,SC2329
clean() {
  for part in "${!IMAGES[@]}"; do
    docker rm -f "$NAME-$part" >/dev/null 2>&1 || true
  done
  rm -f "$LOGS"/* && rmdir "$LOGS"
}
trap clean EXIT

in_container() {
  tar -c web/moves web/server/src/moves docs/superpowers/specs/2026-12-2[89]-web-move-format*.md |
    docker run --rm -i --init --name "$NAME-$1" --network none --cap-drop ALL --memory 1g --pids-limit 100 \
      --user 1000:1000 --tmpfs /t:mode=1777,size=600m --tmpfs /small:mode=1777,size=64m -e TMPDIR=/t "${IMAGES[$1]}" \
      sh -euc 'mkdir /t/web && tar -x -C /t/web && cd /t/web/web/moves/tests
        python3 -I -B test_move.py
        FILL_SMALL_DISK=yes python3 -I -B test_move.py --small-disk /small
        python3 -I -B test_files.py
        FILL_SMALL_DISK=yes python3 -I -B test_files.py --small-disk /small'
}
declare -A RUNS
python3 -I -B web/moves/tests/test_move.py >"$LOGS/here" 2>&1 &
RUNS[here]=$!
python3 -I -B web/moves/tests/test_files.py >"$LOGS/files" 2>&1 &
RUNS[files]=$!
for part in "${!IMAGES[@]}"; do
  in_container "$part" >"$LOGS/container-$part" 2>&1 &
  RUNS[container-$part]=$!
done
failed=0
for name in "${!RUNS[@]}"; do
  wait "${RUNS[$name]}" || failed=1
  echo "=== $name"
  cat "$LOGS/$name"
done
exit "$failed"
