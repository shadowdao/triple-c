#!/usr/bin/env bash
# Tries the shared memory with nothing left out: the real service with its database, two
# systems with the real connector, agent and Claude Code, and a note that goes from one to
# the other. Only the API of Claude is not real: see ../reports/api.py. All is built here
# and runs in containers of its own on a network of its own, which leads nowhere. No account
# is needed.
# Usage: service.sh [IMAGE [VERSION]]
#
# IMAGE is one of the workspace. With VERSION (or "latest") that Claude Code is installed
# first, for which the systems have a network until then.
set -euo pipefail
cd "$(dirname "$0")"

image=${1:-ghcr.io/shadowdao/triple-c-sandbox:latest}
version=${2:-}
name=tcw-e2e-memory-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')
clean_up() {
    docker rm -f "$name-db" "$name-service" "$name-one" "$name-two" > /dev/null 2>&1 || true
    docker network rm "$name" > /dev/null 2>&1 || true
}
trap clean_up EXIT

built() {
    (cd "$1" && cargo build --locked --message-format json "${@:3}" | sed -n "s/.*\"executable\":\"\([^\"]*\/$2\)\".*/\1/p" | tail -1)
}
service=$(built ../../server triple-c-web)
connector=$(built ../../connector triple-c-connector --features insecure-test)
agent=$(built ../../../container/triple-c-agent triple-c-agent)

docker network create --internal "$name" > /dev/null
docker run -d --name "$name-db" --network "$name" --network-alias db --memory 1g --tmpfs /var/lib/postgresql \
    -e POSTGRES_PASSWORD=fake -e POSTGRES_USER=tcw -e POSTGRES_DB=tcw postgres:18-alpine > /dev/null
docker create --name "$name-service" --network "$name" --network-alias service --memory 1g --user claude \
    -e TCW_PUBLIC_URL=http://127.0.0.1:8080 -e TCW_LISTEN=0.0.0.0:8080 \
    -e TCW_DATABASE_URL=postgres://tcw:fake@db:5432/tcw -e TCW_MASTER_KEY="$(head -c 32 /dev/urandom | base64 -w 0)" \
    -e TCW_OIDC_ISSUER=https://id.example.com -e TCW_OIDC_CLIENT_ID=fake -e TCW_OIDC_CLIENT_SECRET=fake \
    -e TCW_ADMIN_GROUP=admins -e TCW_ALLOW_ALL_USERS=true -e RUST_LOG=trace \
    --entrypoint /usr/local/bin/triple-c-web "$image" > /dev/null
docker cp -q "$service" "$name-service:/usr/local/bin/triple-c-web"
for system in one two; do
    docker run -d --name "$name-$system" --memory 3g --pids-limit 1024 --user claude --workdir /tmp \
        --entrypoint timeout "$image" 2400 sleep infinity > /dev/null
    if [ -n "$version" ]; then
        docker exec "$name-$system" bash -lc 'timeout 300 claude install "$1"' install "$version"
    fi
    docker network disconnect bridge "$name-$system"
    docker network connect "$name" "$name-$system"
    docker exec "$name-$system" mkdir /tmp/try
    # Not mounted: Docker may be on another machine than these files.
    tar -c box.py -C ../reports api.py | docker exec -i "$name-$system" tar -x -C /tmp/try
    docker cp -q "$connector" "$name-$system:/tmp/try/connector"
    docker cp -q "$agent" "$name-$system:/tmp/try/agent"
done
timeout 2000 python3 service.py "$name"
