#!/usr/bin/env bash
# Tests the page in a real browser, with the PostgreSQL of TCW_TEST_DATABASE_URL.
# Usage: run.sh DIRECTORY
#
# What it fetches goes into DIRECTORY, an empty one, and into node_modules here.
# Whoever starts it removes both. On the system it only installs libraries that
# the browser misses, and changes none that is there.
set -euo pipefail

directory=$(realpath "$1")
cd "$(dirname "$0")"

# The machine's Node.js, if it is new enough for playwright-core.
if ! command -v npm >/dev/null || [ "$(node -p 'parseInt(process.versions.node)')" -lt 20 ]; then
    node="node-v22.24.0-linux-x64"
    curl --proto '=https' -fsSL "https://nodejs.org/dist/v22.24.0/$node.tar.gz" -o "$directory/node.tar.gz"
    echo "041b90ba23e6cdf953295aa9eb437e4eba1e161eb492d52b63c1860ae428a463  $directory/node.tar.gz" | sha256sum -c -
    tar -xzf "$directory/node.tar.gz" -C "$directory"
    export PATH="$directory/$node/bin:$PATH"
fi

export npm_config_cache="$directory/npm"
export PLAYWRIGHT_BROWSERS_PATH="$directory/browsers"
npm ci --ignore-scripts --no-audit --no-fund
playwright=node_modules/playwright-core/cli.js
node "$playwright" install --only-shell chromium
browser=$(find "$PLAYWRIGHT_BROWSERS_PATH" -name chrome-headless-shell -type f)
if ldd "$browser" | grep 'not found'; then
    echo 'APT::Get::Upgrade "false";' > "$directory/apt.conf"
    sudo env NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive \
        APT_CONFIG="$directory/apt.conf" "$(command -v node)" "$playwright" install-deps chromium-headless-shell
fi

# Each has a browser of its own, and the runners are small.
cd ../../server
cargo test --locked --test browser -- --ignored --test-threads 3
# The live test through the page, with a Proxmox that is not real.
exec cargo test --locked --test live_proxmox page_test -- --ignored --test-threads 3
