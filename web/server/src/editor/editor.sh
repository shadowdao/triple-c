# The editor of a system, as its user. `$1` says what to do:
#
#   look    says how it is, in lines of `name value`
#   open    sees to it that it runs, and ends before that is done
#   work    the part of `open` that takes its time
#   begin   becomes the editor, in the folder that it is to show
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
# `end-first`: one that does not answer goes, with all that runs in it. Without that no editor
# is ended by opening it. `install-again`: also if it is there.
ed_how=$9
# This text.
ed_self=${10}
ed_umask=$(umask)
umask 077
ed_home=$HOME/.local/share/triple-c/editor
ed_program=$ed_home/$ed_version
ed_part=$ed_home/$ed_version.tar.gz.part
# The archive, what is in it, and room to work.
NEEDS_KB=1572864
# In whatever this script has installed, once all of it is there.
MARK=.triple-c-installed

# Whole or not at all, also for whoever reads it just then.
put() {
  printf '%s\n' "$2" > "$ed_home/$1.$$" && mv -f "$ed_home/$1.$$" "$ed_home/$1" && return
  rm -f "$ed_home/$1.$$"
  return 1
}
say() { put state "$1"; }
fail() { say "failed $1"; exit 1; }
wants() { case " $ed_how " in *" $1 "*) ;; *) return 1 ;; esac; }
answers() { curl -q -fsS -m 3 --noproxy '*' -o /dev/null "http://127.0.0.1:$ed_port/healthz" 2> /dev/null; }
is_taken() {
  grep -qsE "^ *[0-9]+: [0-9A-F]+:$(printf '%04X' "$ed_port") [0-9A-F]+:0000 0A " \
    /proc/net/tcp /proc/net/tcp6
}
size_of_part() { stat -c %s "$ed_part" 2> /dev/null || echo 0; }

# When a process began. No later one with its number has that too. One that has ended (`Z`) says
# nothing, also if nobody has asked for how it ended yet, and nobody may ever.
began() { sed -n 's/.*) \([^Z] \)/\1/p' "/proc/$1/stat" 2> /dev/null | cut -d ' ' -f 20; }
note() { put "$1" "$2 $(began "$2") $ed_version"; }
# Whether the process that `note` wrote down as `$1` is there: then `ed_pid` is its number.
is_there() {
  ed_pid='' ed_began='' ed_runs=''
  read -r ed_pid ed_began ed_runs 2> /dev/null < "$ed_home/$1" || return 1
  case $ed_pid in '' | *[!0-9]*) return 1 ;; esac
  [ -n "$ed_began" ] && [ "$(began "$ed_pid")" = "$ed_began" ]
}
# Whether anything of a group still runs.
runs() {
  cat /proc/[0-9]*/stat 2> /dev/null | sed 's/.*) //' |
    awk -v group="$1" '$1 != "Z" && $3 == group { some = 1 } END { exit !some }'
}
# Ends it with all of its session's group. The editor is two processes: the first can be gone
# while the other, which listens, hangs. So this looks at the group, not at the first one.
end() {
  is_there "$1" || return 0
  kill -s TERM -- "-$ed_pid" 2> /dev/null
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    runs "$ed_pid" || return 0
    sleep 0.5
  done
  kill -s KILL -- "-$ed_pid" 2> /dev/null
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    runs "$ed_pid" || return 0
    sleep 0.2
  done
}

# Whether this folder is one that this script has installed.
is_ours() { [ -d "$1" ] && [ ! -L "$1" ] && [ -f "$1/$MARK" ]; }
is_installed() { is_ours "$ed_program" && [ -x "$ed_program/bin/code-server" ]; }
is_version() { printf '%s\n' "$1" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+'; }
# A folder of ours, under a name that never counts: half of it may be gone by then.
remove() {
  rm -rf "$1.gone.new"
  mv -T "$1" "$1.gone.new" && rm -rf "$1.gone.new"
}

how() {
  ed_state=none
  if is_there editor && answers; then
    ed_state=running
    return
  fi
  is_there editor && ed_state=silent
  [ -r "$ed_home/state" ] || return 0
  read -r ed_said < "$ed_home/state"
  case $ed_said in
    failed*) [ "$ed_state" = silent ] || ed_state=$ed_said ;;
    installing | extension | starting) ! is_there worker || ed_state=$ed_said ;;
  esac
}
look() {
  how
  # The worker can have said how it ended just between two of these steps.
  [ "$ed_state" != none ] || how
  if [ "$ed_state" = running ]; then
    is_there editor
    printf 'version %s\n' "$ed_runs"
  fi
  printf 'state %s\n' "$ed_state"
  [ "$ed_state" != installing ] || printf 'bytes %s\n' "$(size_of_part)"
  ! is_installed || echo 'installed 1'
  for ed_other in "$ed_home"/[0-9]*; do
    if [ "$ed_other" != "$ed_program" ] && is_version "${ed_other##*/}" && is_ours "$ed_other"; then
      printf 'before %s\n' "${ed_other##*/}"
    fi
  done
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
      --globoff --max-filesize "$ed_size" -C - -o "$ed_part" "$1" && return 0
    case $? in
      5 | 6 | 7 | 28 | 35 | 60) ed_why=reach ;;
      # Nothing could be written: what is there would keep the disk full.
      23) rm -f "$ed_part"; ed_why=space; return 1 ;;
      # This server cannot go on with a file: all of it, then.
      33) rm -f "$ed_part"; ed_why=download ;;
      # It is larger than it can be.
      63) rm -f "$ed_part"; ed_why=sum; return 1 ;;
      *) ed_why=download ;;
    esac
  done
  return 1
}
is_right() { printf '%s  %s\n' "$ed_sum" "$ed_part" | sha256sum -c --status 2> /dev/null; }

# Nothing may be where it goes. What is not ours stays, under another name.
make_room() {
  if is_ours "$ed_program"; then
    remove "$ed_program"
  elif [ -e "$ed_program" ] || [ -L "$ed_program" ]; then
    mv -T "$ed_program" "$ed_program.aside-$(date +%s)"
  fi
}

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
  # The mark comes last, once the disk has all the rest: the system can stop at any time.
  mkdir "$ed_program.new" &&
    tar -xzf "$ed_part" -C "$ed_program.new" --strip-components 1 --no-same-owner &&
    sync -f "$ed_program.new" &&
    : > "$ed_program.new/$MARK" &&
    make_room &&
    mv -T "$ed_program.new" "$ed_program" || { rm -rf "$ed_program.new"; fail unpack; }
  rm -f "$ed_part"
}

# `timeout --foreground` ends only what it has started itself, but leaves that in the group of
# this process, which "stop" ends as a whole. This ends the rest of the group.
end_rest() {
  for ed_one in /proc/[0-9]*; do
    { read -r ed_stat < "$ed_one/stat"; } 2> /dev/null || continue
    # shellcheck disable=SC2086
    set -- ${ed_stat##*) }
    [ "${3:-}" != "$$" ] || [ "$ed_one" = "/proc/$$" ] || kill -s KILL "${ed_one#/proc/}" 2> /dev/null
  done
}

# The versions before, and what is left of them. Not a link, and nothing that is not ours.
clean() {
  for ed_other in "$ed_home"/[0-9]*; do
    ed_name=${ed_other##*/}
    if [ -L "$ed_other" ] || [ "$ed_other" = "$ed_program" ]; then
      continue
    fi
    case $ed_name in
      *.tar.gz.part) ! is_version "${ed_name%.tar.gz.part}" || rm -f "$ed_other" ;;
      *.gone.new) ! is_version "${ed_name%.gone.new}" || rm -rf "$ed_other" ;;
      *.new) ! is_version "${ed_name%.new}" || rm -rf "$ed_other" ;;
      *) if is_version "$ed_name" && is_ours "$ed_other"; then remove "$ed_other"; fi ;;
    esac
  done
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
  : > "$ed_home/log"
  if [ -n "$ed_extension" ]; then
    say extension
    rm -f "$ed_home/no-extension"
    umask "$ed_umask"
    timeout --foreground -k 10 300 "$ed_program/bin/code-server" --config "$ed_home/config.yaml" \
      --install-extension "$ed_extension" 9>&- || : > "$ed_home/no-extension"
    umask 077
    end_rest
  fi
  say starting
  umask "$ed_umask"
  # In a session of its own, which ends as a whole. It writes down its number itself, before it
  # is the editor, and has the lock until then: so there is none that nobody knows of.
  setsid sh -c "$ed_self" triple-c-editor begin "$ed_version" "$ed_url" "$ed_amd64" \
    "$ed_arm64" "$ed_port" "$ed_settings" "$ed_extension" "$ed_how" "$ed_self" \
    < /dev/null > "$ed_home/log" 2>&1 &
  ed_started=$!
  umask 077
  ed_tries=0
  while [ "$ed_tries" -lt 120 ]; do
    if is_there editor && answers; then
      say running
      clean
      return
    fi
    kill -s 0 "$ed_started" 2> /dev/null || fail start
    ed_tries=$((ed_tries + 1))
    sleep 0.5
  done
  # It may still come. Whoever does not want to wait can end it.
}

case $ed_do in
  look) look ;;
  open)
    mkdir -p "$ed_home" && exec 9> "$ed_home/lock" || exit 3
    ed_tries=0
    until flock -n 9; do
      # Somebody else sees to it. If not, it may be just before or after that.
      ! is_there worker || exit 0
      [ "$ed_tries" -lt 15 ] || exit 4
      ed_tries=$((ed_tries + 1))
      sleep 0.2
    done
    if is_there editor; then
      if ! wants end-first || answers; then exit 0; fi
    fi
    say starting || exit 3
    # It keeps the lock, and goes on once this command has ended.
    umask "$ed_umask"
    setsid sh -c "$ed_self" triple-c-editor work "$ed_version" "$ed_url" "$ed_amd64" \
      "$ed_arm64" "$ed_port" "$ed_settings" "$ed_extension" "$ed_how" "$ed_self" \
      < /dev/null > "$ed_home/work.log" 2>&1 &
    umask 077
    note worker "$!"
    echo begun
    ;;
  work)
    note worker "$$"
    ! wants end-first || end editor
    if wants install-again || ! is_installed; then install; fi
    run
    ;;
  begin)
    note editor "$$" || exit 1
    umask "$ed_umask"
    exec "$ed_program/bin/code-server" --auth none --bind-addr "127.0.0.1:$ed_port" \
      --config "$ed_home/config.yaml" --disable-telemetry --disable-update-check --disable-proxy \
      --idle-timeout-seconds 3600 --reconnection-grace-time 3600 "$PWD" 9>&-
    ;;
  stop)
    [ -d "$ed_home" ] || exit 0
    exec 9> "$ed_home/lock" || exit 3
    # Who is just about to start something has the lock until its number is written down.
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      end worker
      ! flock -w 1 9 || break
    done
    end editor
    # On a full disk it has ended all the same.
    say none || :
    ;;
  *) exit 2 ;;
esac
