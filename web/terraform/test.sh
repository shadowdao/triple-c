#!/usr/bin/env bash
# Tests the provider with the service itself, a database of its own, OpenTofu and Terraform.
# Usage: test.sh DIRECTORY [NAME]
#
# What it fetches goes into DIRECTORY, an empty one, which whoever starts it removes. NAME is the
# database's container, which is removed at the end; the default is unique.
set -euo pipefail

directory=$(realpath "$1")
name=${2:-tcw-tf-pg-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')}
cd "$(dirname "$0")"

# From the lists of checksums that the projects publish. The licence of Terraform allows its use in tests.
go=1.27.5
tofu=1.13.13
terraform=1.17.3
get() { # URL SHA-256 FILE
    curl --proto '=https' -fsSL --retry 3 "$1" -o "$directory/$3"
    echo "$2  $directory/$3" | sha256sum -c -
}
get "https://go.dev/dl/go$go.linux-amd64.tar.gz" \
    174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91 go.tar.gz
get "https://github.com/opentofu/opentofu/releases/download/v$tofu/tofu_${tofu}_linux_amd64.tar.gz" \
    a3abfbe70027d0fe860b3c47d8fb4cdc7c306a74cc7ffaf1761cd7a99234088f tofu.tar.gz
get "https://releases.hashicorp.com/terraform/$terraform/terraform_${terraform}_linux_amd64.zip" \
    c020da3e2b9e6ab1484119034bfe4233aa2b1669fc10e2455edded020ccd0510 terraform.zip
tar -xzf "$directory/go.tar.gz" -C "$directory"
tar -xzf "$directory/tofu.tar.gz" -C "$directory" tofu
python3 -I -m zipfile -e "$directory/terraform.zip" "$directory/hashicorp"
chmod +x "$directory/hashicorp/terraform"
export PATH="$directory/go/bin:$PATH"
export GOPATH="$directory/gopath" GOCACHE="$directory/gocache" GOTOOLCHAIN=local GOFLAGS="-mod=readonly -modcacherw"

(cd ../server && exec cargo build --locked) &
service=$!
# Also if one of the next steps fails.
trap 'kill "$service" 2> /dev/null || true; docker rm -f -v "$name" > /dev/null 2>&1 || true' EXIT
test -z "$(gofmt -l . | tee /dev/stderr)"
go vet ./...
go mod verify
go test ./internal/service
# Known vulnerabilities in what is used.
go run golang.org/x/vuln/cmd/govulncheck@v1.11.0 -test ./...
wait "$service"

# Some runners run a job in a container and others on the machine itself. In a container only its own
# network is reachable, so the database joins that.
network=$(docker inspect --type container "$(hostname)" --format \
    '{{range $name, $_ := .NetworkSettings.Networks}}{{println $name}}{{end}}' 2> /dev/null | head -n1 || true)
docker run -d --name "$name" --network "${network:-bridge}" --memory 1g \
    -e POSTGRES_USER=tcw -e POSTGRES_PASSWORD=tcw -e POSTGRES_DB=tcw \
    postgres:18-alpine -c fsync=off -c full_page_writes=off -c synchronous_commit=off > /dev/null
# Over TCP: while it is being initialised it listens on the Unix socket only.
for _ in $(seq 60); do
    docker exec "$name" pg_isready -q -h 127.0.0.1 -U tcw && break
    sleep 1
done
address=$(docker inspect "$name" --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}')
export TRIPLEC_TEST_DATABASE="postgres://tcw:tcw@$address:5432/tcw"
export TRIPLEC_TEST_PSQL="docker exec -i $name psql -U tcw -d tcw"
export TRIPLEC_TEST_SERVICE="$PWD/../server/target/debug/triple-c-web"
export TF_ACC=1

# Each has a service and a schema of its own, so both run at once.
go test -count=1 -c -o "$directory/provider.test" ./internal/provider
run() {
    (cd internal/provider && TF_ACC_TERRAFORM_PATH="$1" "$directory/provider.test" -test.timeout 8m)
}
failed=0
run "$directory/tofu" > "$directory/tofu.log" 2>&1 &
of_tofu=$!
run "$directory/hashicorp/terraform" > "$directory/terraform.log" 2>&1 || failed=1
wait "$of_tofu" || failed=1
for log in tofu terraform; do
    echo "== $log"
    cat "$directory/$log.log"
done
exit "$failed"
