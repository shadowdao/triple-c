#!/bin/bash
# Checks what a system needs for voice calls, in web/server/src/calls: triple-c-voice, which carries
# the sound, with the Python that is here, and in containers without a network with the oldest one
# that it knows and with that of the workspace; and install.sh, in a container of its own.
# And the ear by which web/e2e/calls/measure.sh finds what is lost.
# Without a sound card, and without the sound programs.
set -euo pipefail
cd "$(dirname "$0")/../../.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck web/calls/tests/*.sh web/e2e/calls/*.sh
shellcheck -s sh web/server/src/calls/install.sh

# 3.9 and 3.14, as in web/files/tests/run.sh.
IMAGES=(
  python:3.9-slim@sha256:2d97f6910b16bd338d3060f261f53f144965f755599aab1acda1e13cf1731b1b
  python:3.14-slim@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
)
# What web/ci/leftovers.sh removes, if this is stopped before its end.
NAME=tcw-ci-calls-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')

# Reads what the tests need, and runs the command that follows the options for Docker and `--`.
# shellcheck disable=SC2317,SC2329
in_container() {
  local options=()
  while [ "$1" != -- ]; do options+=("$1"); shift; done
  tar -c web/calls web/server/src/calls |
    docker run --rm -i --init --network none --memory 512m --pids-limit 200 "${options[@]}" \
      sh -euc "mkdir /t/web && tar -x --no-same-owner -C /t/web && cd /t/web/web/calls/tests && $2"
}
# shellcheck disable=SC2317,SC2329
voice() {
  in_container --name "$NAME-$1" --cap-drop ALL --user 1000:1000 --tmpfs /t:mode=1777,size=50m,exec -e TMPDIR=/t \
    "${IMAGES[$1]}" -- "exec timeout 600 python3 -I -B test_voice.py"
}
# shellcheck disable=SC2317,SC2329
installer() {
  in_container --name "$NAME-installer" --tmpfs /t:size=50m -e ONLY_IN_A_CONTAINER=1 "${IMAGES[1]}" -- \
    "useradd -m claude && exec timeout 600 python3 -I -B test_install.py"
}
# Nothing is left behind if this is stopped: the containers end by themselves.
named() {
  "${@:2}" 2>&1 | sed -u "s/^/$1: /"
}
RUNS=()
named here python3 -I -B web/calls/tests/test_voice.py &
RUNS+=($!)
python3 -I -B web/calls/tests/test_echo.py
for part in "${!IMAGES[@]}"; do
  named "container $part" voice "$part" &
  RUNS+=($!)
done
named installer installer &
RUNS+=($!)
failed=0
for run in "${RUNS[@]}"; do wait "$run" || failed=1; done
exit "$failed"
