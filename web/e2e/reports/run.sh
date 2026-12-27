#!/usr/bin/env bash
# Tries hook.sh, look.sh and said.sh of src/reports, and src/updates/in_use.sh, with the real
# Claude Code and tmux, in a container of its own without a network. No account is needed:
# api.py stands in for the API. Run it when one of the scripts changes, or for a new version
# of Claude Code.
# Usage: run.sh [IMAGE [VERSION]]
#
# IMAGE is one of the workspace. With VERSION (or "latest") that Claude Code is
# installed first, for which the container has a network until then.
set -euo pipefail
cd "$(dirname "$0")"

image=${1:-ghcr.io/shadowdao/triple-c-sandbox:latest}
version=${2:-}
name=tcw-e2e-reports-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')
clean_up() {
    docker rm -f "$name" > /dev/null 2>&1 || true
}
trap clean_up EXIT

docker run -d --name "$name" --memory 4g --pids-limit 1024 --user claude --workdir /tmp \
    --entrypoint timeout "$image" 900 sleep infinity > /dev/null
if [ -n "$version" ]; then
    docker exec "$name" bash -lc 'timeout 300 claude install "$1"' install "$version"
fi
for network in $(docker inspect -f '{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}' "$name"); do
    docker network disconnect "$network" "$name"
done
docker exec "$name" mkdir /tmp/try
# Not mounted: Docker may be on another machine than these files.
tar -c api.py check.py in_use.py -C ../../server/src/reports hook.sh look.sh said.sh -C ../updates in_use.sh |
    docker exec -i "$name" tar -x -C /tmp/try
# What an update looks at before it ends terminals.
docker exec "$name" bash -lc 'exec timeout 100 python3 -I /tmp/try/in_use.py'
docker exec "$name" bash -lc 'exec timeout 600 python3 /tmp/try/check.py'
