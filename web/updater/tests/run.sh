#!/bin/bash
# Checks the updater. test_compose.py needs Docker, and all that it makes there has names
# that begin with UPDATER_TEST_NAME.
set -euo pipefail
cd "$(dirname "$0")"

export PYTHONDONTWRITEBYTECODE=1
shellcheck run.sh ../install.sh
shellcheck -s sh triple-c-web

export UPDATER_TEST_NAME=${UPDATER_TEST_NAME:-triple-c-updater-test-$$}
KINDS="1.0.0:good 1.1.0:good 1.1.1:bad-migration 1.1.2:sick 1.1.3:late 1.1.4:slow 1.1.5:other"
PARTS=7
LOGS=$(mktemp -d)
# Called by the trap.
# shellcheck disable=SC2317,SC2329
clean() {
  docker ps -aq --filter "name=^$UPDATER_TEST_NAME-" | xargs -r docker rm -f >/dev/null || true
  docker network ls -q --filter "name=^$UPDATER_TEST_NAME-" | xargs -r docker network rm >/dev/null || true
  docker volume ls -q --filter "name=^$UPDATER_TEST_NAME-" | xargs -r docker volume rm >/dev/null || true
  for kind in $KINDS; do
    docker rmi -f "$UPDATER_TEST_NAME-web:${kind%:*}" >/dev/null 2>&1 || true
  done
  rm -f "$LOGS"/* && rmdir "$LOGS"
}
trap clean EXIT
for kind in $KINDS; do
  docker build -q --memory 1g --build-arg "VERSION=${kind%:*}" --build-arg "KIND=${kind#*:}" \
    -t "$UPDATER_TEST_NAME-web:${kind%:*}" . >/dev/null
done

# All at the same time: they mostly wait.
declare -A RUNS
python3 -I -B test_updater.py >"$LOGS/fast" 2>&1 &
RUNS[fast]=$!
for part in $(seq "$PARTS"); do
  python3 -I -B test_compose.py --part "$part" "$PARTS" >"$LOGS/compose-$part" 2>&1 &
  RUNS[compose-$part]=$!
done
failed=0
for name in "${!RUNS[@]}"; do
  wait "${RUNS[$name]}" || failed=1
  echo "=== $name"
  cat "$LOGS/$name"
done
exit "$failed"
