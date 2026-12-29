#!/usr/bin/env bash
# Runs the tests in tests/terminals.rs and tests/ssh_keys.rs, each in a container
# of its own, without a network. The first argument names the container and its
# image, which are removed at the end; the default is unique.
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

cp Dockerfile ../../container/entrypoint-lib.sh ../../container/triple-c-tmux.conf "$context"

docker build -q -t "$name" "$context"
# The tests of $1, as the user $2.
run() {
    binary=$(cargo test --locked --no-run --test "$1" --message-format json \
        | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
    test -x "$binary"
    docker create --name "$name" --user "$2" --network none --memory 2g --pids-limit 512 \
        "$name" timeout 900 "$1" --ignored --test-threads=1 > /dev/null
    # Not mounted: Docker may be on another machine than these files. And not in the
    # image: it is large, and would stay in Docker's build cache with every run.
    docker cp -q "$binary" "$name:/usr/local/bin/$1"
    docker start --attach "$name"
    docker rm "$name" > /dev/null
}
run terminals claude
# As the agent of a system: what tells ssh of the keys is written as root.
run ssh_keys root
