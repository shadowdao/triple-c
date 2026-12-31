#!/usr/bin/env bash
# Measures the sound of a call, from a real browser to a program in a workspace that listens as
# Claude does, and back: see web/server/tests/live_calls.rs. Needs Docker, cargo and 4 GB of
# memory, and no account.
# Usage: measure.sh BROWSERS [TRIAL]
#
# BROWSERS is a folder for Playwright's Chromium, which is put there if it is not. With TRIAL, the
# folder `spike/voice-trial` of the branch of that name, the trial is measured first, in the same
# way. What is measured can be chosen, each with commas:
#
#   CALL_LINES    same,20,5: between the service and the system nothing, 20 Mbit/s with 40 ms there
#                 and back, or 5 Mbit/s with 80 ms
#   CALL_LOADS    nothing,download,upload: what else goes over that line
#   CALL_SECONDS  how long each lasts, without the beginnings, which are looked at by themselves
#   IMAGE         of the workspace
#
# All of it runs in one container and a database beside it, with a network that only the two
# have a part in, but for the way out to where the packages are.
set -euo pipefail

browsers=$(realpath "$1")
trial=${2:+$(realpath "$2")}
cd "$(dirname "$0")"
image=${IMAGE:-ghcr.io/shadowdao/triple-c-sandbox:latest}
name=tcw-e2e-calls-$(od -An -N4 -tx4 /dev/urandom | tr -d ' ')
token=stand-in-agent-token-0123456789abcdef

export npm_config_cache=$browsers/npm PLAYWRIGHT_BROWSERS_PATH=$browsers
(cd ../page && npm ci --ignore-scripts --no-audit --no-fund && node node_modules/playwright-core/cli.js install --only-shell chromium)
shell=$(find "$browsers" -name chrome-headless-shell -type f | head -n 1)
harness=$(cd ../../server && cargo test --locked --release --test live_calls --no-run --message-format json |
    jq -r 'select(.executable and .target.name == "live_calls").executable')
# For the service on this machine it may do without TLS.
connector=$(cd ../../connector && cargo build --locked --release --features insecure-test --message-format json |
    jq -r 'select(.executable and .target.name == "triple-c-connector").executable')

clean_up() {
    docker stop -t 1 "$name-database" "$name" > /dev/null 2>&1 || true
}
trap clean_up EXIT
# Both go by themselves too. Without --init nothing would take care of what ended.
docker run -d --rm --init --name "$name" --memory 3g --cpus 4 --pids-limit 1024 --user claude \
    --entrypoint timeout "$image" 7200 sleep infinity > /dev/null
docker run -d --rm --name "$name-database" --network "container:$name" --memory 512m \
    --tmpfs /var/lib/postgresql:size=700m --env POSTGRES_PASSWORD=stand-in postgres:18-alpine \
    -c listen_addresses=127.0.0.1 -c max_wal_size=96MB > /dev/null

# Not mounted: Docker may be on another machine than these files.
there=/tmp/calls
docker exec "$name" mkdir -p "$there/trial"
put() { tar -c -C "$1" "${@:3}" | docker exec -i "$name" tar -x -C "$2"; }
put . "$there" call-echo listen.mjs page.html probe.js worklet.js
put ../page "$there" node_modules
put "$(dirname "$harness")" "$there" "$(basename "$harness")"
put "$(dirname "$connector")" "$there" triple-c-connector
put "$(dirname "$shell")" "$there" .
docker exec "$name" bash -c "cd $there && python3 -I call-echo file signal.wav"

# As the service will do it.
calls() { docker exec --user root "$name" sh -c "$(cat ../../server/src/calls/install.sh)" triple-c-calls "$1" "$(cat ../../server/src/calls/install.sh)"; }
calls open > /dev/null
until calls look | grep -qx 'state ready'; do
    calls look | grep -qx 'state installing' || { calls look; exit 1; }
    sleep 1
done
docker exec -d --user root --env "TRIPLEC_AGENT_TOKEN=$token" "$name" /usr/local/bin/triple-c-agent

measure() {
    docker exec --workdir "$there" --env "CALLS=$there" --env "CHROMIUM=$there/chrome-headless-shell" \
        --env "AGENT_TOKEN=$token" --env TRIAL_PORT=8790 --env TCW_LIVE_AGENT=127.0.0.1:47900 \
        --env TCW_TEST_DATABASE_URL=postgres://postgres:stand-in@127.0.0.1/postgres \
        --env "CALL_WHICH=$1" --env "CALL_LINES=${CALL_LINES:-same,20,5}" \
        --env "CALL_LOADS=${CALL_LOADS:-nothing,download,upload}" --env "CALL_SECONDS=${CALL_SECONDS:-25}" \
        "$name" timeout 7000 "./$(basename "$harness")" --ignored --nocapture
}
if [ -n "$trial" ]; then
    put "$trial" "$there/trial" voice-trial.html voice-trial-worklet.js voice-trial.py voice-trial.sh
    docker exec -d "$name" bash -c "exec bash $there/trial/voice-trial.sh > $there/trial/log 2>&1"
    sleep 5
    measure trial
    # Or Claude's stand-in would still open the trial's.
    docker exec "$name" bash "$there/trial/voice-trial.sh" undo
fi
measure ours
