#!/bin/bash
# Makes a release, on the maintainer's own machine:
#
#   sign.sh release VERSION KEY --from OLDEST [--critical] [--by-hand]
#   sign.sh renew VERSION KEY
#
# `release` builds the image here, from the commit that is checked out, pushes it, signs
# the digest of what it has pushed, and publishes that. Nothing that the forge, the registry
# or the CI says gets into what is signed. `renew` says for 90 more days that VERSION is
# the newest one. Each release does that by itself.
#
# KEY is the file of the private key, with KEY.pub beside it. It is used here, and sent
# nowhere. TCW_FORGE is https://…/api/v1/repos/OWNER/NAME, TCW_FORGE_TOKEN a token that
# may write releases, and TCW_IMAGE the image's name in a registry, without a tag, where
# `docker login` was done.
set -euo pipefail
# What builds. It could put anything into the image, so it is named by its digest: v0.35.2.
BUILDKIT=moby/buildkit@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c

if [ $# -lt 3 ] || [[ "$1" != release && "$1" != renew ]] || [ ! -f "$3" ] || [ ! -f "$3.pub" ]; then
  sed -n '2,6p' "$0" >&2
  exit 2
fi
case "$(realpath "$3")" in
  "$(realpath -m "$HOME/.ssh")"/*)
    # In the file of a hardware key there is no key.
    if [[ "$(cat "$3.pub")" != sk-* ]]; then
      echo "Not with a key in ~/.ssh: Triple-C gives that directory to its containers. See the README." >&2
      exit 1
    fi
    ;;
esac
VERB=$1
VERSION=$2
KEY=$3
shift 3
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
DIR=$(mktemp -d)
BUILDER=
# Called by the trap.
# shellcheck disable=SC2317,SC2329
clean() {
  if [ -n "$BUILDER" ]; then docker buildx rm "$BUILDER" >/dev/null || true; fi
  rm -rf "$DIR"
}
trap clean EXIT
mkdir "$DIR/files" "$DIR/source"
echo "release $(cat "$KEY.pub")" >"$DIR/allowed"

confirm() {
  echo "Type the version to go on:"
  read -r TYPED
  if [ "$TYPED" != "$VERSION" ]; then
    echo "Nothing was done." >&2
    exit 1
  fi
}

# Signs a file, and checks that as the updater will.
sign() {
  ssh-keygen -q -Y sign -f "$KEY" -n "$2" "$1"
  ssh-keygen -Y verify -f "$DIR/allowed" -I release -n "$2" -s "$1.sig" <"$1" >/dev/null
}

# The line and its signature in one file, so nobody ever sees one without the other.
newest() {
  "$HERE/make-manifest.py" --newest "$VERSION" >"$DIR/newest"
  sign "$DIR/newest" triple-c-web-newest
  NEWEST="newest-$(date -u +%F).txt"
  cat "$DIR/newest" "$DIR/newest.sig" >"$DIR/files/$NEWEST"
}

if [ "$VERB" = renew ]; then
  echo "This says that $VERSION is the newest release. You have to know that: the forge could hide one."
  confirm
  newest
  "$HERE/forge.py" renew "$VERSION" "$DIR/files/$NEWEST"
  exit
fi

COMMIT=$(git -C "$ROOT" rev-parse HEAD)
if [ -n "$(git -C "$ROOT" status --porcelain)" ]; then
  echo "There are changes in $ROOT that are not in the commit." >&2
  exit 1
fi
if TAGGED=$(git -C "$ROOT" rev-parse -q --verify "refs/tags/web-v$VERSION^{commit}") && [ "$TAGGED" != "$COMMIT" ]; then
  echo "The tag web-v$VERSION is another commit: $TAGGED." >&2
  exit 1
fi
manifest() {
  "$HERE/make-manifest.py" --version "$VERSION" --commit "$COMMIT" --image "$1" \
    --notes "${TCW_FORGE/\/api\/v1\/repos\//\/}/releases/tag/web-v$VERSION" "${@:2}" >"$DIR/files/release.json"
}
# With a digest that is none yet, to see that the rest is good before anything is built.
manifest "$TCW_IMAGE@sha256:$(printf '0%.0s' {1..64})" "$@"
"$HERE/forge.py" check "$VERSION" "$COMMIT"
echo "This commit is built and released. Whoever installs it trusts you to know what is in it:"
git -C "$ROOT" log -1 --format='  %H%n  %an, %ad%n  %s' "$COMMIT"
confirm

# From the commit, and not from the directory: that may have files which git leaves out.
git -C "$ROOT" archive "$COMMIT" web | tar -x -C "$DIR/source"
BUILDER="tcw-release-$(od -An -N8 -tx4 /dev/urandom | tr -d ' ')"
docker buildx create --name "$BUILDER" --driver docker-container --driver-opt "image=$BUILDKIT"
docker buildx build --builder "$BUILDER" --platform linux/amd64 --provenance=false --push \
  -t "$TCW_IMAGE:$VERSION" --metadata-file "$DIR/pushed" "$DIR/source/web"
# This digest was made here, over what was built here.
DIGEST=$(python3 -Ic 'import json, sys; print(json.load(open(sys.argv[1]))["containerimage.digest"])' "$DIR/pushed")
if [ "sha256:$(docker buildx imagetools inspect --raw "$TCW_IMAGE@$DIGEST" | sha256sum | cut -d' ' -f1)" != "$DIGEST" ]; then
  echo "The registry does not have what was built." >&2
  exit 1
fi

manifest "$TCW_IMAGE@$DIGEST" "$@"
echo "This is signed:"
"$HERE/make-manifest.py" --read "$DIR/files/release.json" "$VERSION"
sign "$DIR/files/release.json" triple-c-web-release
newest
"$HERE/forge.py" publish "$VERSION" "$COMMIT" "$DIR/files"
