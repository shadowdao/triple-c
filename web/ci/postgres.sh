#!/bin/bash
# postgres.sh NAME: for the jobs of .gitea/workflows/web.yml, a database that later steps
# find in TCW_TEST_DATABASE_URL, and that the last one removes as PG_NAME.
#
# The runners are shared: the name begins with NAME and is unique, no port is published.
# Some runners run a job in a container and others on the machine itself. In a container
# only its own network is reachable, so the database joins that; on the machine, Docker's
# default one is. Nothing of it is kept, so it never waits for the disk. On a runner with a
# busy one that took longer than the 30 s the service waits for a database.
set -euo pipefail
"$(dirname "$0")/leftovers.sh"
PG_NAME="$1-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')"
echo "PG_NAME=$PG_NAME" >> "$GITHUB_ENV"
NETWORK=$(docker inspect --type container "$(hostname)" --format \
  '{{range $name, $_ := .NetworkSettings.Networks}}{{println $name}}{{end}}' \
  2>/dev/null | head -n1 || true)
docker run -d --name "$PG_NAME" --network "${NETWORK:-bridge}" \
  -e POSTGRES_USER=tcw -e POSTGRES_PASSWORD=tcw -e POSTGRES_DB=tcw \
  postgres:18-alpine -c max_connections=300 \
  -c fsync=off -c full_page_writes=off -c synchronous_commit=off
# Over TCP: the temporary server that runs while the database is being initialised listens
# on the Unix socket only.
for _ in $(seq 60); do
  docker exec "$PG_NAME" pg_isready -q -h 127.0.0.1 -U tcw && break
  sleep 1
done
docker exec "$PG_NAME" pg_isready -h 127.0.0.1 -U tcw
ADDRESS=$(docker inspect "$PG_NAME" --format \
  '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}')
test -n "$ADDRESS"
echo "TCW_TEST_DATABASE_URL=postgres://tcw:tcw@$ADDRESS:5432/tcw" >> "$GITHUB_ENV"
