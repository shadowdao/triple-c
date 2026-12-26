#!/bin/bash
# Checks the kit, web/server/src/updates/triple-c-update. The first part needs only
# python3 and systemd-analyze. The second one needs Docker: it runs in a container
# without a network or any rights, on packages made for it.
set -euo pipefail
cd "$(dirname "$0")/../.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck updates/tests/*.sh
[ "$(wc -c <server/src/updates/triple-c-update)" -le 49152 ]
python3 -I updates/tests/test_kit.py

NAME=${KIT_TEST_NAME:-triple-c-kit-test-$$}
docker build -q --memory 2g -t "$NAME" updates/tests >/dev/null
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true; docker rmi "$NAME" >/dev/null' EXIT
tar -c updates/tests server/src/updates |
  docker run --rm -i --init --name "$NAME" --network none --memory 2g --pids-limit 500 "$NAME" \
    sh -c 'mkdir /t && tar -x -C /t && exec python3 -I /t/updates/tests/test_apt.py "$@"' sh "$@"
