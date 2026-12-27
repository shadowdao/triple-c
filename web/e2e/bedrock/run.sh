#!/usr/bin/env bash
# Tries whose credentials the real Claude Code uses in a terminal whose backend is on
# Amazon Bedrock, next to everything that a person can have there for AWS, in a container
# of its own without a network. No account is needed: aws.py stands in for this service,
# AWS and the API of Claude. start.json is what the service starts a terminal with, which
# tests/bedrock_start.rs checks. Run this when that changes, or for a new version of
# Claude Code.
# Usage: run.sh [IMAGE [VERSION]]
#
# IMAGE is one of the workspace. With VERSION (or "latest") that Claude Code is
# installed first, for which the container has a network until then.
set -euo pipefail
cd "$(dirname "$0")"

image=${1:-ghcr.io/shadowdao/triple-c-sandbox:latest}
version=${2:-}
name=${E2E_NAME:-tcw-e2e-bedrock-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')}
clean_up() {
    docker rm -f "$name" > /dev/null 2>&1 || true
}
trap clean_up EXIT

docker run -d --name "$name" --memory 4g --pids-limit 1024 --user claude --workdir /tmp \
    --entrypoint timeout "$image" 1800 sleep infinity > /dev/null
if [ -n "$version" ]; then
    docker exec "$name" bash -lc 'timeout 300 claude install "$1"' install "$version"
fi
for network in $(docker inspect -f '{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}' "$name"); do
    docker network disconnect "$network" "$name"
done
docker exec "$name" mkdir /tmp/try
# Not mounted: Docker may be on another machine than these files.
tar -c aws.py check.py start.json | docker exec -i "$name" tar -x -C /tmp/try
# Every name leads to aws.py, with a certificate that the programs there trust.
docker exec -u root "$name" sh -c '
    set -e
    cd /tmp/try
    names=$(python3 aws.py names)
    for one in $names; do echo "127.0.0.1 $one"; done >> /etc/hosts
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=trial -keyout key.pem -out cert.pem \
        -addext "subjectAltName=$(for one in $names; do printf "DNS:%s," "$one"; done | sed "s/,$//")" 2> /dev/null
    cp cert.pem /usr/local/share/ca-certificates/trial.crt
    update-ca-certificates > /dev/null 2>&1'
docker exec -d -u root "$name" python3 /tmp/try/aws.py serve
docker exec "$name" bash -lc 'exec timeout 1500 python3 /tmp/try/check.py'
