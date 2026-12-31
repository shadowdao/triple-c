#!/bin/bash
# leftovers.sh: for the jobs of .gitea/workflows/web.yml, removes what earlier ones of them
# left on this runner. The last step of a job does not run if the job was cancelled, or its
# runner stopped, and what stays has filled a runner's disk.
#
# Others use the same Docker. Only what has a name that these jobs give, and is older than
# any of them can be, is removed. What goes wrong here fails no job.
set -uo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Only for the runners" >&2; exit 1; }
OLD=$(($(date +%s) - 6 * 3600))

# is_old KIND NAME
is_old() {
  local made
  made=$(docker inspect --type "$1" --format '{{.Created}}' "$2" 2>/dev/null) || return 1
  made=$(date -d "$made" +%s 2>/dev/null) || return 1
  [ "$made" -lt "$OLD" ]
}

docker ps -a --format '{{.Names}}' | grep -E '^(buildx_buildkit_)?tcw-ci-[a-z0-9-]+$' | while read -r name; do
  is_old container "$name" || continue
  echo "Left by an earlier job: $name"
  # The runner could not remove the network of that job while this was in it, and does not try
  # again. A runner has room for about thirty, and without room no job of anybody starts there.
  networks=$(docker inspect --type container "$name" --format \
    '{{range $network, $_ := .NetworkSettings.Networks}}{{println $network}}{{end}}' 2>/dev/null |
    grep -E '^GITEA-ACTIONS-TASK-[0-9]+_WORKFLOW-Web-Service_JOB-[a-zA-Z0-9-]+$')
  docker rm -f -v "$name" </dev/null || continue
  # Docker refuses it for one that something is still in.
  for network in $networks; do docker network rm "$network" </dev/null; done
  case $name in
    # What a builder keeps is in a volume with a name.
    buildx_buildkit_*) docker volume rm "${name}_state" </dev/null ;;
  esac
done

# An image is as old as its last build, which is that of the job.
docker images --format '{{.Repository}}:{{.Tag}}' | grep -E '^tcw-ci-[a-z0-9-]+:[a-z0-9-]+$' | while read -r name; do
  is_old image "$name" || continue
  echo "Left by an earlier job: $name"
  docker rmi "$name" </dev/null
done
exit 0
