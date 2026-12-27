# The image is the one that the workspace runs, so nothing is pulled. The socket is named,
# and so nothing in the workspace says which Docker is asked.
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
unset DOCKER_HOST DOCKER_CONTEXT DOCKER_CONFIG DOCKER_TLS_VERIFY DOCKER_CERT_PATH DOCKER_API_VERSION DOCKER_DEFAULT_PLATFORM
command -v docker > /dev/null && [ -S /var/run/docker.sock ] || exit 96
own=
# `timeout` ends it with signals, to each process, and then the shell does not do this by
# itself. What makes or removes the directory is not ended, or it would be left behind.
trap 'trap "" HUP INT TERM; [ -z "$own" ] || rm -rf "$own"' EXIT
trap 'exit 143' HUP INT TERM
own=$(trap "" HUP INT TERM; mktemp -d) || exit 1
mkdir "$own/config" || exit 1
ask() { docker --config "$own/config" -H unix:///var/run/docker.sock "$@" < /dev/null; }
image=$(ask container inspect -f '{{.Image}}' workspace 2> "$own/said") || {
  grep -q 'No such container' "$own/said" && exit 96
  exit 1
}
ask run --rm --pull never --privileged --pid=host --userns=host --network=none \
  --entrypoint nsenter -e KIT "$image" -t 1 -m -u -i -n -p -- \
  /usr/bin/python3 -I -c "$@" 2> /dev/null
