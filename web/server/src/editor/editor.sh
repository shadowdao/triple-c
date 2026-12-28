# The editor of a system, as its user. `$1` says what to do:
#
#   look    says how it is, in lines of `name value`
#   open    sees to it that it runs, and ends before that is done
#   work    the part of `open` that takes its time
#   stop    ends it, and an installation too
#
# What is in the environment is the user's and goes on to the editor. So nothing for this
# script is there, and its variables have names that are nobody else's.
set -u
ed_do=$1 ed_version=$2 ed_url=$3
# For each machine the SHA-256 of the archive and its size.
ed_amd64=$4 ed_arm64=$5
ed_port=$6 ed_settings=$7
# One to be installed too, or nothing.
ed_extension=$8
# This text.
ed_self=$9
ed_umask=$(umask)
umask 077
ed_home=$HOME/.local/share/triple-c/editor
ed_program=$ed_home/$ed_version
ed_part=$ed_home/$ed_version.tar.gz.part
# The archive, what is in it, and room to work.
NEEDS_KB=1572864

say() { printf '%s\n' "$1" > "$ed_home/state.new" && mv -f "$ed_home/state.new" "$ed_home/state"; }
fail() { say "failed $1"; exit 1; }
answers() { curl -q -fsS -m 3 --noproxy '*' -o /dev/null "http://127.0.0.1:$ed_port/healthz" 2> /dev/null; }
is_taken() {
  grep -qsE "^ *[0-9]+: [0-9A-F]+:$(printf '%04X' "$ed_port") [0-9A-F]+:0000 0A " \
    /proc/net/tcp /proc/net/tcp6
}
size_of_part() { stat -c %s "$ed_part" 2> /dev/null || echo 0; }

# When a process began. No later one with its number has that too.
began() { sed 's/.*) //' "/proc/$1/stat" 2> /dev/null | cut -d ' ' -f 20; }
note() { printf '%s %s %s\n' "$2" "$(began "$2")" "$ed_version" > "$ed_home/$1"; }
# Whether the process that `note` wrote down as `$1` is there: then `ed_pid` is its number.
is_there() {
  ed_pid='' ed_began='' ed_runs=''
  read -r ed_pid ed_began ed_runs 2> /dev/null < "$ed_home/$1" || return 1
  case $ed_pid in '' | *[!0-9]*) return 1 ;; esac
  [ -n "$ed_began" ] && [ "$(began "$ed_pid")" = "$ed_began" ]
}
# Ends it with all of its session's group.
end() {
  is_there "$1" || return 0
  kill -s TERM -- "-$ed_pid" 2> /dev/null
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    is_there "$1" || return 0
    sleep 0.5
  done
  kill -s KILL -- "-$ed_pid" 2> /dev/null
}

how() {
  ed_state=none
  if is_there editor && answers; then
    ed_state=running
  elif [ -r "$ed_home/state" ]; then
    read -r ed_state < "$ed_home/state"
    case $ed_state in
      failed*) ;;
      installing | extension | starting) is_there worker || ed_state=none ;;
      *) ed_state=none ;;
    esac
  fi
}
look() {
  how
  # The worker can have said how it ended just between two of these steps.
  [ "$ed_state" != none ] || how
  [ "$ed_state" != running ] || printf 'version %s\n' "$ed_runs"
  printf 'state %s\n' "$ed_state"
  [ "$ed_state" != installing ] || printf 'bytes %s\n' "$(size_of_part)"
  [ ! -x "$ed_program/bin/code-server" ] || echo 'installed 1'
  [ ! -e "$ed_home/no-extension" ] || echo 'no-extension 1'
  awk '$1 == "MemAvailable:" { print "memory", int($2 / 1024) }' /proc/meminfo
}

# Goes on with what is there, and says why it did not come.
download() {
  ed_why=download
  for ed_wait in 0 2 5 10 20; do
    sleep "$ed_wait"
    [ "$(size_of_part)" -lt "$ed_size" ] || return 0
    curl -q -fsSL --proto '=https' --connect-timeout 20 --speed-limit 1024 --speed-time 30 \
      -C - -o "$ed_part" "$1" && return 0
    case $? in 5 | 6 | 7 | 28 | 35 | 60) ed_why=reach ;; *) ed_why=download ;; esac
  done
  return 1
}
is_right() { printf '%s  %s\n' "$ed_sum" "$ed_part" | sha256sum -c --status 2> /dev/null; }

install() {
  case $(uname -m) in
    x86_64) ed_name=amd64 ed_wanted=$ed_amd64 ;;
    aarch64) ed_name=arm64 ed_wanted=$ed_arm64 ;;
    *) fail machine ;;
  esac
  for ed_tool in tar gzip sha256sum; do command -v "$ed_tool" > /dev/null || fail tools; done
  say installing
  ed_free=$(df -Pk "$ed_home" | awk 'NR == 2 { print $4 }')
  [ "${ed_free:-0}" -ge "$NEEDS_KB" ] || fail space
  ed_sum=${ed_wanted% *} ed_size=${ed_wanted#* }
  ed_from=$ed_url/v$ed_version/code-server-$ed_version-linux-$ed_name.tar.gz
  # What an earlier try left may be of something else: then once more from the start.
  [ -s "$ed_part" ] && ed_was_there=1 || ed_was_there=
  download "$ed_from" || fail "$ed_why"
  if ! is_right && [ -n "$ed_was_there" ]; then
    rm -f "$ed_part"
    download "$ed_from" || fail "$ed_why"
  fi
  is_right || { rm -f "$ed_part"; fail sum; }
  rm -rf "$ed_program.new"
  mkdir "$ed_program.new" &&
    tar -xzf "$ed_part" -C "$ed_program.new" --strip-components 1 --no-same-owner &&
    mv "$ed_program.new" "$ed_program" || { rm -rf "$ed_program.new"; fail unpack; }
  rm -f "$ed_part"
}

run() {
  ! is_taken || fail port
  ed_user=$HOME/.local/share/code-server/User
  # Only for the first time: all that is there is the user's own.
  if [ ! -e "$ed_user/settings.json" ] && mkdir -p "$ed_user"; then
    printf '%s\n' "$ed_settings" > "$ed_user/settings.json"
  fi
  # Or it would read, or write, one that people have for a code-server of their own.
  printf 'cert: false\n' > "$ed_home/config.yaml" || fail space
  # These count for more than what is said below, or lead to another editor.
  unset CODE_SERVER_IDLE_TIMEOUT_SECONDS CODE_SERVER_RECONNECTION_GRACE_TIME VSCODE_OPTIONS
  unset CODE_SERVER_HOST PORT VSCODE_IPC_HOOK_CLI
  cd /workspace 2> /dev/null || cd || :
  umask "$ed_umask"
  if [ -n "$ed_extension" ]; then
    say extension
    rm -f "$ed_home/no-extension"
    timeout 300 "$ed_program/bin/code-server" --config "$ed_home/config.yaml" \
      --install-extension "$ed_extension" || : > "$ed_home/no-extension"
  fi
  say starting
  # In a session of its own, which ends as a whole.
  setsid "$ed_program/bin/code-server" --auth none --bind-addr "127.0.0.1:$ed_port" \
    --config "$ed_home/config.yaml" --disable-telemetry --disable-update-check --disable-proxy \
    --idle-timeout-seconds 3600 --reconnection-grace-time 3600 "$PWD" \
    < /dev/null > "$ed_home/log" 2>&1 9>&- &
  note editor "$!"
  ed_tries=0
  while [ "$ed_tries" -lt 120 ]; do
    is_there editor || fail start
    if answers; then
      say running
      # The versions before, and what is left of them.
      for ed_other in "$ed_home"/[0-9]*; do
        [ "$ed_other" = "$ed_program" ] || rm -rf "$ed_other"
      done
      return
    fi
    ed_tries=$((ed_tries + 1))
    sleep 0.5
  done
  end editor
  fail start
}

case $ed_do in
  look) look ;;
  open)
    mkdir -p "$ed_home" && exec 9> "$ed_home/lock" || exit 3
    # Somebody else sees to it.
    flock -n 9 || exit 0
    if is_there editor && answers; then exit 0; fi
    say starting || exit 3
    # It keeps the lock, and goes on once this command has ended.
    umask "$ed_umask"
    setsid sh -c "$ed_self" triple-c-editor work "$ed_version" "$ed_url" "$ed_amd64" \
      "$ed_arm64" "$ed_port" "$ed_settings" "$ed_extension" "$ed_self" \
      < /dev/null > "$ed_home/work.log" 2>&1 &
    note worker "$!"
    ;;
  work)
    # One that does not answer any more is in the way.
    end editor
    [ -x "$ed_program/bin/code-server" ] || install
    run
    ;;
  stop)
    [ -d "$ed_home" ] || exit 0
    end worker
    end editor
    say none
    ;;
  *) exit 2 ;;
esac
