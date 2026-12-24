#!/usr/bin/env bash
# Runs the tests in tests/terminals.rs in a container of their own, without a
# network. The first argument names the container and its image, which are
# removed at the end; the default is unique.
set -euo pipefail
cd "$(dirname "$0")"

name=${1:-tcw-e2e-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')}
context=$(mktemp -d)
clean_up() {
    docker rm -f "$name" > /dev/null 2>&1 || true
    docker rmi -f "$name" > /dev/null 2>&1 || true
    rm -r "$context"
}
trap clean_up EXIT

binary=$(cargo test --locked --no-run --test terminals --message-format json \
    | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
test -x "$binary"
cp Dockerfile ../../container/entrypoint-lib.sh ../../container/triple-c-tmux.conf "$context"

docker build -q -t "$name" "$context"
docker create --name "$name" --network none --memory 2g --pids-limit 512 "$name" \
    timeout 300 terminals --ignored --test-threads=1 > /dev/null
# Not mounted: Docker may be on another machine than these files. And not in the
# image: it is large, and would stay in Docker's build cache with every run.
docker cp -q "$binary" "$name:/usr/local/bin/terminals"
docker start --attach "$name"
