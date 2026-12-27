#!/bin/bash
# server-tests.sh PART PARTS: every PARTS-th test program of the service, from the PART-th on
# (1 is the first), so that several machines share them. The first part has the tests in the
# library, the program and the documentation too. The list is Cargo's own: a new program is in
# one of the parts by itself. With LIST=1 it only says what it would run.
set -euo pipefail
cd "$(dirname "$0")/../server"
part=$1 parts=$2
[ "$part" -ge 1 ] && [ "$part" -le "$parts" ]
programs=$(cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name == "triple-c-web") | .targets[] | select(.kind == ["test"]) | .name' | LC_ALL=C sort)
targets=()
if [ "$part" = 1 ]; then targets+=(--lib --bins); fi
while read -r program; do targets+=(--test "$program"); done \
  < <(awk -v part="$part" -v parts="$parts" 'NR % parts == part % parts' <<< "$programs")
if [ -n "${LIST:-}" ]; then echo "${targets[@]}"; exit; fi
# All of them, so that one run names everything that fails.
failed=0
RUST_BACKTRACE=1 cargo test --locked --no-fail-fast "${targets[@]}" || failed=1
if [ "$part" = 1 ]; then cargo test --locked --doc || failed=1; fi
exit "$failed"
