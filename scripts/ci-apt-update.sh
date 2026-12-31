#!/usr/bin/env bash
# `apt-get update` for CI. A new runner may still be installing things of its own, and unlike an
# install, an update does not wait for the lock of the lists, whatever DPkg::Lock::Timeout says.
# So this tries again for ten minutes at most, and only because of a lock.
set -euo pipefail

for _ in $(seq 120); do
    code=0
    said=$(sudo env LC_ALL=C NEEDRESTART_SUSPEND=1 NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive \
        apt-get update 2>&1) || code=$?
    printf '%s\n' "$said"
    [ "$code" -eq 0 ] && exit 0
    grep -qE 'Could not get lock|Unable to (acquire|lock)' <<<"$said" || exit "$code"
    sleep 5
done
echo "Something else has had the lock of apt for ten minutes." >&2
exit 1
