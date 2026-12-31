#!/usr/bin/env bash
# Tests the packages in a real Chromium and a real Firefox.
# Usage: run.sh DIRECTORY [TEST | --screenshots]
#
# What it fetches goes into DIRECTORY, an empty one, and into the node_modules of
# web/e2e/page, whose version of Playwright this uses. Whoever starts it removes
# both. On the system it only installs libraries that the browsers miss, and
# changes none that is there. CHROMIUM, or FIREFOX with GECKODRIVER, are used
# instead of fetching one. With --screenshots it tests nothing and makes the
# pictures for the stores, in DIRECTORY/screenshots.
set -euo pipefail

directory=$(realpath "$1")
here=$(dirname "$(realpath "$0")")

fetch() { # URL SHA256 FILE
    curl --proto '=https' --retry 5 --retry-all-errors --connect-timeout 20 -fsSL "$1" -o "$3"
    echo "$2  $3" | sha256sum -c -
}

# The machine's Node.js, if it is new enough: as in web/e2e/page/run.sh.
if ! command -v npm >/dev/null || [ "$(node -p 'parseInt(process.versions.node)')" -lt 20 ]; then
    node="node-v22.24.0-linux-x64"
    fetch "https://nodejs.org/dist/v22.24.0/$node.tar.gz" \
        041b90ba23e6cdf953295aa9eb437e4eba1e161eb492d52b63c1860ae428a463 "$directory/node.tar.gz"
    tar -xzf "$directory/node.tar.gz" -C "$directory"
    export PATH="$directory/$node/bin:$PATH"
fi

export npm_config_cache="$directory/npm"
(cd "$here/../../e2e/page" && npm ci --ignore-scripts --no-audit --no-fund)
playwright="$here/../../e2e/page/node_modules/playwright-core/cli.js"

misses() { # BROWSER FILE [LIBRARIES]: installs what is not found
    if LD_LIBRARY_PATH="${3:-}" ldd "$2" 2>/dev/null | grep 'not found'; then
        "$here/../../../scripts/ci-apt-update.sh"
        echo 'APT::Get::Upgrade "false"; DPkg::Lock::Timeout "600";' > "$directory/apt.conf"
        sudo env NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive \
            APT_CONFIG="$directory/apt.conf" "$(command -v node)" "$playwright" install-deps "$1"
    fi
}

if [ -z "${CHROMIUM:-}" ]; then
    # The small one of the page's tests knows no extensions.
    export PLAYWRIGHT_BROWSERS_PATH="$directory/browsers"
    node "$playwright" install --no-shell chromium
    misses chromium "$(find "$PLAYWRIGHT_BROWSERS_PATH" -name chrome -type f)"
fi
if [ -z "${FIREFOX:-}" ] && [ "${2:-}" != --screenshots ]; then
    # Mozilla's own: that of Playwright is changed. The sums are from
    # ftp.mozilla.org/pub/firefox/releases/162.0.2/SHA256SUMS and from the file
    # of the release on GitHub.
    fetch https://ftp.mozilla.org/pub/firefox/releases/162.0.2/linux-x86_64/en-US/firefox-162.0.2.tar.xz \
        3d49013a713e8b3d17782bfc691fc1990f8a29b95c6548b6916b9c7a15106a31 "$directory/firefox.tar.xz"
    fetch https://github.com/mozilla/geckodriver/releases/download/v0.37.1/geckodriver-v0.37.1-linux64.tar.gz \
        e815130ea95983e162ae91843b48d3a3ce991735635fce83a647afde21e09f7e "$directory/geckodriver.tar.gz"
    tar -xf "$directory/firefox.tar.xz" -C "$directory"
    tar -xzf "$directory/geckodriver.tar.gz" -C "$directory"
    export FIREFOX="$directory/firefox/firefox" GECKODRIVER="$directory/geckodriver"
    misses firefox "$directory/firefox/libxul.so" "$directory/firefox"
fi

# For servers that exist only during a test.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 -subj /CN=service.example \
    -addext subjectAltName=DNS:service.example,DNS:other.example,DNS:provider.example \
    -keyout "$directory/key.pem" -out "$directory/cert.pem" 2>/dev/null

if [ "${2:-}" = --screenshots ]; then
    timeout 600 node "$here/screenshots.mjs" "$directory" "$here/../src"
    exit
fi

python3 "$here/package_test.py"
"$here/../package.py" "$directory/packages"
for browser in chromium firefox; do
    file=$(find "$directory/packages" -name "*-$browser.*")
    unpacked="$directory/$browser-unpacked"
    python3 -m zipfile -e "$file" "$unpacked"
    timeout 1800 node "$here/tests.mjs" "$directory" "$browser" "$unpacked" "$file" ${2:+"$2"}
done

# With the service itself, for which it needs a database.
if [ -n "${TCW_TEST_DATABASE_URL:-}" ] && [ -z "${2:-}" ]; then
    cd "$here/../../server"
    EXTENSION_DIR=$directory cargo test --locked --test extension -- --ignored --test-threads 1 --nocapture
else
    echo "not tested with the service itself: that needs TCW_TEST_DATABASE_URL, and all tests"
fi
