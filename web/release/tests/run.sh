#!/bin/bash
# Checks how a release of the web service is made and signed. Needs python3, jq,
# ssh-keygen and shellcheck, and no network.
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1
shellcheck ./*.sh tests/*.sh
python3 -I tests/test_release.py
