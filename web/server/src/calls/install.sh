# The sound programs that calls need in a system, and what leads Claude to them. Runs as root, by
# `sh -c`. `$1` says what to do:
#
#   look    says how it is, in lines of `name value`
#   open    sees to it that all is there, and ends before that is done
#   work    the part of `open` that takes its time
#
# `$2` is this text. What it says:
#
#   state ready         all is there
#   state elsewhere     all is there, but Claude's sound would go somewhere else: see below
#   state none          something is missing, and nobody sees to it
#   state installing    somebody does
#   state failed WORD   it did not work, and WORD says why: `space`, `reach` (the packages cannot
#                       be fetched), `lock` (another program installs something, and did not end),
#                       `remove` (some of the user's packages would have to go) or `failed`
#   package NAME        one that would have to go: with `failed remove`, ten at most
#   goes TYPE           with `elsewhere`: what ALSA uses by default. `pulse` is a server that the
#                       user runs, of PulseAudio or PipeWire, or else what a file of theirs says
#   own FILE            somebody has a sound setting of their own there. It is never changed
#
# `open` ends with one of the states too, whatever happens.
#
# If all is there already it changes nothing: also if it came with the image. No package is ever
# removed, and no server or setting of the user's is changed or stopped. What can change is the
# version of a library that is there already, if what is installed needs the newer one.
#
# `elsewhere` is what ALSA itself says to the user of the system at that moment, with the
# environment of this command and nothing started by it. It cannot know of a server that starts
# later, nor of what a shell sets for a terminal, such as PULSE_SERVER.
set -u
umask 022
# Nothing that runs is restarted for a new library.
LC_ALL=C DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1
export LC_ALL DEBIAN_FRONTEND NEEDRESTART_SUSPEND
ca_do=$1 ca_self=$2
ca_user=claude
# Only root writes here. The state goes with a restart, as a worker does.
ca_home=/run/triple-c-voice-install
# For a socket and little else, and for no other user. `triple-c-voice` is given no other one.
ca_folder=/run/triple-c-voice
# What is fetched, until it is installed: the user's own lists and archives stay as they are.
ca_cache=/var/cache/triple-c-voice
ca_packages='pulseaudio pulseaudio-utils libasound2-plugins'
# 60 MB that are fetched, 50 of lists, 200 installed, and room to work.
NEEDS_KB=512000
ca_alsa=/etc/alsa/conf.d/99-triple-c-voice.conf
ca_pulse=/etc/pulse/client.conf.d/99-triple-c-voice.conf
ca_mark='# Made by Triple-C for voice calls.'

# ALSA reads this folder first, then /etc/asound.conf, and then what is in the home folder.
ca_alsa_text="$ca_mark What /etc/asound.conf or ~/.asoundrc say comes before it.
pcm.!default { type pulse server \"unix:$ca_folder/native\" }
ctl.!default { type pulse server \"unix:$ca_folder/native\" }"
# Or a program that finds no sound would start a server that nobody has asked for.
ca_pulse_text="$ca_mark
autospawn = no"

# The default as a program finds it that opens it: with the files of all, and with what PulseAudio's
# own setting does, which leads to the user's server if one answers. That one comes before ours.
ca_asks='
import ctypes as c, sys
alsa = c.CDLL("libasound.so.2")
place, value = c.c_void_p(), c.c_char_p()
def text(name):
    is_there = alsa.snd_config_search(default, name, c.byref(place)) >= 0
    return (value.value or b"").decode() if is_there and alsa.snd_config_get_string(place, c.byref(value)) >= 0 else ""
if alsa.snd_config_update() < 0:
    sys.exit(1)
top, default = c.c_void_p.in_dll(alsa, "snd_config"), c.c_void_p()
if alsa.snd_config_search_definition(top, b"pcm", b"default", c.byref(default)) < 0:
    print("nothing")
elif text(b"server") == sys.argv[1]:
    print("here")
else:
    print(text(b"type") or "something")
'

# Whole or not at all, also for whoever reads it just then.
say() { printf '%s\n' "$1" > "$ca_home/state.$$" && mv -f "$ca_home/state.$$" "$ca_home/state"; }
fail() {
  rm -rf "$ca_cache"
  say "failed $1"
  exit 1
}

are_programs_there() {
  for ca_one in pulseaudio pacat parec pactl; do command -v "$ca_one" > /dev/null || return 1; done
  for ca_one in /usr/lib/*/alsa-lib/libasound_module_pcm_pulse.so; do [ -e "$ca_one" ] && return; done
  return 1
}
# A file by this name that is not ours stays as it is.
is_put() { [ -e "$1" ] && { ! grep -qF "$ca_mark" "$1" || [ "$(cat "$1")" = "$2" ]; }; }
is_folder_there() {
  # Of a link this says that it is one.
  [ "$(stat -c '%F %a %U' "$ca_folder" 2> /dev/null)" = "directory 700 $ca_user" ]
}
is_all_there() {
  are_programs_there && is_put "$ca_alsa" "$ca_alsa_text" && is_put "$ca_pulse" "$ca_pulse_text" &&
    is_folder_there
}
put() {
  is_put "$1" "$2" && return
  # Both read only what ends with `.conf`.
  mkdir -p "${1%/*}" && printf '%s\n' "$2" > "$1.new" && mv -f "$1.new" "$1"
}
make_folder() {
  is_folder_there && return
  # /run is root's alone: whatever has this name was put there by somebody who may do all.
  [ ! -L "$ca_folder" ] || rm -f "$ca_folder"
  install -d -m 700 -o "$ca_user" "$ca_folder"
}
# Whether a worker is there: it has the lock for as long as it lives.
is_worked_on() { [ -e "$ca_home/lock" ] && ! flock -n -s "$ca_home/lock" true; }

# Where Claude's sound would go: `here`, or a type of ALSA. Nothing, if that cannot be found out.
goes_to() {
  ca_id=$(id -u "$ca_user") || return
  ca_run=${XDG_RUNTIME_DIR:-/run/user/$ca_id}
  [ -d "$ca_run" ] || ca_run=
  timeout -k 1 5 setpriv --reuid "$ca_user" --regid "$(id -g "$ca_user")" --init-groups \
    env HOME="$ca_theirs" ${ca_run:+"XDG_RUNTIME_DIR=$ca_run"} python3 -I -c "$ca_asks" "unix:$ca_folder/native" \
    2> /dev/null < /dev/null | head -n 1 | tr -cd 'a-z0-9_-' | cut -c 1-30
}
look() {
  ca_theirs=$(getent passwd "$ca_user" | cut -d : -f 6)
  if is_all_there; then
    ca_goes=$(goes_to)
    case $ca_goes in
      # What cannot be found out keeps nobody from trying.
      here | '') echo 'state ready' ;;
      *) printf 'state elsewhere\ngoes %s\n' "$ca_goes" ;;
    esac
  elif is_worked_on; then
    echo 'state installing'
  else
    read -r ca_said 2> /dev/null < "$ca_home/state" || ca_said=none
    case $ca_said in
      # Whoever said so has ended before it was done.
      installing) ca_said='failed failed' ;;
      failed*) ;;
      *) ca_said=none ;;
    esac
    # The packages follow the word.
    # shellcheck disable=SC2086
    set -- $ca_said
    echo "state $1${2:+ $2}"
    [ "$#" -le 2 ] || { shift 2 && printf 'package %s\n' "$@"; }
  fi
  for ca_one in /etc/asound.conf "$ca_theirs/.asoundrc" "$ca_theirs/.config/alsa/asoundrc"; do
    [ ! -e "$ca_one" ] || printf 'own %s\n' "$ca_one"
  done
}

# `apt-get` for at most `$1` seconds, with what it says in `$ca_said`.
get() {
  ca_time=$1
  shift
  # The lock of another one that installs is waited for.
  # None of the user's packages goes, whatever their own settings for `apt-get` say.
  ca_said=$(timeout -k 10 "$ca_time" apt-get -y -q --no-remove -o APT::Get::AutomaticRemove=false \
    -o DPkg::Lock::Timeout=180 -o Dpkg::Use-Pty=0 \
    -o Acquire::Retries=3 -o Acquire::http::Timeout=20 -o Acquire::https::Timeout=20 \
    -o Dpkg::Options::=--force-confold -o Dir::State::lists="$ca_cache/lists" \
    -o Dir::Cache::archives="$ca_cache/archives" -o Dir::Cache::pkgcache= \
    -o Dir::Cache::srcpkgcache= "$@" 2>&1 9>&-)
}
has_said() { printf '%s\n' "$ca_said" | grep -qE "$1"; }
is_there_room() {
  # The least of them, if they are not one.
  ca_free=$(df -Pk /usr /etc "$ca_cache" | awk 'NR > 1 && (least == "" || $4 < least) { least = $4 } END { print least }')
  [ "${ca_free:-0}" -ge "$1" ]
}
# Why `get` has failed.
give_up() {
  if has_said 'Packages need to be removed'; then
    # shellcheck disable=SC2086
    get 120 --simulate -o APT::Get::Remove=true install --no-install-recommends $ca_packages
    fail "remove $(printf '%s\n' "$ca_said" | sed -n 's/^Remv \([a-z0-9][a-z0-9.+-]*\).*/\1/p' | head -n 10 | tr '\n' ' ')"
  fi
  if has_said 'No space left|enough free space' || ! is_there_room 20480; then fail space; fi
  if has_said 'Could not get lock|Unable to (acquire|lock)'; then fail lock; fi
  if has_said 'Unable to (locate|fetch)|Failed to fetch|no installation candidate|Could not resolve|Temporary failure'; then
    fail reach
  fi
  fail "$1"
}
install_packages() {
  rm -rf "$ca_cache"
  # `apt` fetches as a user of its own, who has to get there.
  mkdir -p "$ca_cache/lists/partial" "$ca_cache/archives/partial" || fail space
  is_there_room "$NEEDS_KB" || fail space
  # A system that was stopped while something was installed: nothing can be before this is done.
  # What it still lacks is for `apt-get` to say.
  if [ -n "$(dpkg --audit 2> /dev/null)" ]; then dpkg --force-confold --configure -a > /dev/null 2>&1 9>&- < /dev/null; fi
  # Repositories that the user has added may fail: what counts is whether these packages come.
  get 300 update
  # shellcheck disable=SC2086
  get 900 install --no-install-recommends --download-only $ca_packages || give_up reach
  # Nothing is fetched any more, and nothing may end this halfway. If something else is installed
  # just now it waits, but no longer than `apt-get` itself does.
  # shellcheck disable=SC2086
  get 3600 install --no-install-recommends --no-download $ca_packages || give_up failed
  rm -rf "$ca_cache"
  are_programs_there || fail failed
}
put_the_rest() {
  put "$ca_alsa" "$ca_alsa_text" && put "$ca_pulse" "$ca_pulse_text" && make_folder
}

case $ca_do in
  look) look ;;
  open)
    # For root alone: whoever can open the lock can also hold it.
    if ! { mkdir -p "$ca_home" && chmod 700 "$ca_home" && : >> "$ca_home/lock"; } 2> /dev/null; then
      echo 'state failed failed'
      exit 3
    fi
    exec 9< "$ca_home/lock"
    ca_tries=0
    until flock -n 9; do
      # Somebody else sees to it. If not, somebody just looks, or is about to begin or to end.
      ca_said=
      read -r ca_said 2> /dev/null < "$ca_home/state"
      if [ "$ca_said" = installing ] && [ "$ca_tries" -ge 2 ]; then break; fi
      [ "$ca_tries" -lt 15 ] || { echo 'state failed lock' && exit 4; }
      ca_tries=$((ca_tries + 1))
      sleep 0.2
    done
    if [ "${ca_said:-}" = installing ] || is_all_there; then
      look
    elif are_programs_there; then
      put_the_rest || say 'failed failed'
      exec 9<&-
      look
    else
      say installing 2> /dev/null || { echo 'state failed failed' && exit 3; }
      # It has the lock from here on, and goes on once this command has ended.
      setsid sh -c "$ca_self" triple-c-calls work "$ca_self" < /dev/null > /dev/null 2>&1 &
      echo 'state installing'
    fi
    ;;
  work)
    install_packages
    put_the_rest || fail failed
    say ready
    ;;
  *) exit 2 ;;
esac
