#!/bin/bash
# editor-version.sh < RELEASE.json: whether the editor that the service puts on systems is still
# the newest. RELEASE.json is GitHub's answer about the latest release of coder/code-server. It
# fails if there is a newer one, and says what belongs into `server/src/editor/pinned.rs`; and
# if what GitHub has for this one is not what is written there.
set -euo pipefail
pinned=$(dirname "$0")/../server/src/editor/pinned.rs
release=$(cat)
newest=$(jq -er '.tag_name | ltrimstr("v")' <<< "$release")
[[ $newest =~ ^[0-9]+(\.[0-9]+)+$ ]] || { echo "this is no version" >&2; exit 2; }
# The first there is the newest that the service knows.
ours=$(sed -n 's/^ *version: "\(.*\)",$/\1/p' "$pinned" | head -n 1)
mapfile -t sums < <(sed -n 's/^ *sha256: "\(.*\)",$/\1/p' "$pinned" | head -n 2)
failed=0
i=0
for machine in amd64 arm64; do
  name=code-server-$newest-linux-$machine.tar.gz
  asset=$(jq -er --arg name "$name" '.assets[] | select(.name == $name) | "\(.digest | ltrimstr("sha256:")) \(.size)"' <<< "$release")
  [[ $asset =~ ^[0-9a-f]{64}\ [0-9]+$ ]] || { echo "GitHub has no SHA-256 for $name" >&2; exit 2; }
  if [ "$newest" != "$ours" ]; then
    echo "$name: SHA-256 and size are $asset"
  elif [ "${asset% *}" != "${sums[$i]}" ]; then
    echo "$name is ${asset% *} at GitHub, and ${sums[$i]} here"
    failed=1
  fi
  i=$((i + 1))
done
if [ "$newest" != "$ours" ] && [ "$(printf '%s\n' "$newest" "$ours" | sort -V | tail -n 1)" = "$newest" ]; then
  echo "code-server $newest is out, and systems get $ours: see server/static/vendor/README.md"
  failed=1
fi
exit "$failed"
