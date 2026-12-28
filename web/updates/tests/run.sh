#!/bin/bash
# Checks the kit, web/server/src/updates/triple-c-update. The first part needs only
# python3 and systemd-analyze. The second one needs Docker: it runs in a container
# without a network or any rights, on packages made for it.
set -euo pipefail
cd "$(dirname "$0")/../.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck updates/tests/*.sh

NAME=${KIT_TEST_NAME:-triple-c-kit-test-$$}
PARTS=5
LOGS=$(mktemp -d)
# Called by the trap.
# shellcheck disable=SC2317,SC2329
clean() {
  for part in $(seq "$PARTS"); do
    docker rm -f "$NAME-$part" >/dev/null 2>&1 || true
  done
  docker rmi "$NAME" >/dev/null 2>&1 || true
  rm -f "$LOGS"/* && rmdir "$LOGS"
}
trap clean EXIT
docker build -q --memory 2g -t "$NAME" updates/tests >/dev/null

# All at the same time: they mostly wait. The workspace gets its /dev/null as a mount:
# some runners are containers, in which nobody may make a device, nor --device give one
# another path.
apt_part() {
  tar -c updates/tests server/src/updates |
    docker run --rm -i --init --name "$NAME-$1" --network none --memory 1g --pids-limit 500 \
      -v /dev/null:/ws/dev/null "$NAME" \
      sh -c 'mkdir /t && tar -x -C /t && exec python3 -I /t/updates/tests/test_apt.py --part "$@"' sh "$1" "$PARTS"
}
declare -A RUNS
python3 -I -B updates/tests/test_kit.py >"$LOGS/kit" 2>&1 &
RUNS[kit]=$!
for part in $(seq "$PARTS"); do
  apt_part "$part" >"$LOGS/apt-$part" 2>&1 &
  RUNS[apt-$part]=$!
done
failed=0
for name in "${!RUNS[@]}"; do
  wait "${RUNS[$name]}" || failed=1
  echo "=== $name"
  cat "$LOGS/$name"
done
exit "$failed"
