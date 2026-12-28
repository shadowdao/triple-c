#!/bin/bash
# Checks what makes the image for AWS, and what sets up an account. Needs no account and
# no network; only python3, python3-jmespath and shellcheck. The programs in the machines
# are tested in web/proxmox/tests.
set -euo pipefail
cd "$(dirname "$0")/.."

export PYTHONDONTWRITEBYTECODE=1
shellcheck -x ./*.sh tests/run.sh

# At the same time, since each starts very many programs: a script fails at each of its calls.
SAID=$(mktemp -d)
trap 'rm -r -- "$SAID"' EXIT
declare -A RUNS
begin() {
  local name=$1
  shift
  python3 -I "$@" >"$SAID/$name" 2>&1 &
  RUNS[$name]=$!
}
begin image tests/test_image.py ImageTest
for way in a_failure_at_any_call_nothing an_answer_that_was_lost_nothing an_interruption_nothing; do
  begin "$way" tests/test_image.py "FailureTest.test_after_${way}_is_left"
done
begin away tests/test_image.py AwayTest
begin setup tests/test_setup.py SetupTest
begin network tests/test_setup.py FailureTest.test_after_a_failure_at_any_call_it_goes_on
begin access tests/test_setup.py FailureTest.test_after_a_failure_at_any_call_the_access_goes_on
CODE=0
for name in "${!RUNS[@]}"; do
  wait "${RUNS[$name]}" || CODE=1
  echo "== $name"
  cat "$SAID/$name"
done
exit $CODE
