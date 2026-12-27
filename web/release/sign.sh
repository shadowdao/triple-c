#!/bin/bash
# Signs a draft of a release and publishes it, on the maintainer's own machine:
#
#   TCW_FORGE=https://…/api/v1/repos/OWNER/NAME TCW_FORGE_TOKEN=… sign.sh VERSION KEY
#
# KEY is the file of the private key, with KEY.pub beside it. It is used here, and sent
# nowhere. The updater trusts whoever has it, so it belongs neither into the repository
# nor into the CI.
set -euo pipefail
NAMESPACE=triple-c-web-release

if [ $# -ne 2 ] || [ ! -f "$2" ] || [ ! -f "$2.pub" ]; then
  echo "Usage: sign.sh VERSION KEY, with KEY.pub beside KEY" >&2
  exit 2
fi
VERSION=$1
KEY=$2
HERE=$(cd "$(dirname "$0")" && pwd)
DIR=$(mktemp -d)
trap 'rm -f "$DIR/release.json" "$DIR/release.json.sig" "$DIR/allowed"; rmdir "$DIR"' EXIT
FILE="$DIR/release.json"

"$HERE/forge.py" fetch "$VERSION" "$FILE"
echo "This is signed:"
"$HERE/make-manifest.py" --read "$FILE" "$VERSION"
echo "Compare the image with what the workflow has said. Type the version to sign it:"
read -r TYPED
if [ "$TYPED" != "$VERSION" ]; then
  echo "Nothing was signed." >&2
  exit 1
fi

ssh-keygen -q -Y sign -f "$KEY" -n "$NAMESPACE" "$FILE"
# As the updater will.
echo "release namespaces=\"$NAMESPACE\" $(cat "$KEY.pub")" >"$DIR/allowed"
ssh-keygen -Y verify -f "$DIR/allowed" -I release -n "$NAMESPACE" -s "$FILE.sig" <"$FILE"
"$HERE/forge.py" publish "$VERSION" "$FILE"
