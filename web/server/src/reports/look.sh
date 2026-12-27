# Says how the Claude terminals of this system are doing. It changes nothing but
# what the hooks of terminals that are gone have left. Each line begins with a
# letter and a tab:
#
# N  the time here, in ms
# Q  a terminal whose tmux did not say clearly how it is
# L  one that was not asked, because two others had used up the time for that
# P  a pane of a terminal of Claude: ID, process, how that is, when the terminal
#    was opened and when somebody attached last, name. A terminal can have more
#    than one, as agents that work together do.
# A  how asking Claude Code ended, and what it said of those processes
# W  since when those wait that do, from files that Claude Code keeps for itself:
#    one that is missing or different does no harm
# R  what the hooks said last, by terminal
#
# A terminal that is in none of these lines has ended. So whatever keeps this from
# finding that out makes it a "Q" or an "L", or the whole script fail.
#
# $1 is "off" if the hooks must not write what Claude says, "on" if they may write how
# it begins, "aloud" if they may also write the whole last answer, and anything else
# changes nothing. "off" also takes out what they have written, and deletes what that
# cannot be taken out of; "on" deletes the whole answers.
#
# $2 are the terminals whose tmux hung before, which are asked after all others,
# in this order: or two of them would keep the rest from ever being asked.
#
# What Claude Code says comes before what the hooks said: so the report is there
# that belongs to its answer.
# Also what the shell itself says of a program that was killed.
exec 2> /dev/null
export LC_ALL=C.UTF-8
# Under a name of its own: "set" below takes the arguments.
messages=$1
aloud=
case $messages in
aloud) messages=on aloud=yes ;;
on | off) aloud=no ;;
esac
hung=$2
user=$(id -u) && [ -n "$user" ] || exit 1
sockets=${TMUX_TMPDIR:-/tmp}/tmux-$user
reports=/dev/shm/triple-c-reports
printf 'N\t%s\n' "$(date +%s%3N)"
command -v tmux > /dev/null || exit 1
[ ! -e "$sockets" ] || [ -r "$sockets" ] || exit 1

# Takes away a file, a link or an empty folder, and nothing else.
drop() {
    if [ -L "$1" ] || [ -f "$1" ]; then
        rm -f "$1"
    elif [ -d "$1" ]; then
        rmdir "$1"
    fi
}

# Anybody on the system can write to /dev/shm, and put something else there in the
# place of the folder. So it is entered once, and counts only if it is really that
# one, this user's and nobody else's. After that all names are below ".": what
# happens to the path has no effect any more. As the hooks do.
came=$PWD
has_reports=
[ "$messages" != off ] || (umask 077 && mkdir "$reports")
if cd -P "$reports"; then
    case "$(pwd -P) $(stat -c '%u %a' .)" in
    "$reports $user "*00) has_reports=yes ;;
    *) cd "$came" || cd / ;;
    esac
fi
# The hooks of terminals that are open see it too.
case $has_reports$messages in
yesoff) [ -f ./off ] && [ ! -L ./off ] || { drop ./off; (umask 077 && : > ./off); } ;;
yeson) rm -f ./off ;;
esac
# This one is there if they may, and not if they must not: until a look has said so,
# nobody writes a whole answer.
case $has_reports$aloud in
yesyes) [ -f ./aloud ] && [ ! -L ./aloud ] || { drop ./aloud; (umask 077 && : > ./aloud); } ;;
yesno)
    drop ./aloud
    for file in ./*.said; do
        drop "$file"
    done
    ;;
esac

# How the process is: "gone", "elsewhere" if its Claude Code keeps its things in
# another folder, where nobody finds it, or else "there".
how() {
    stat=
    read -r stat < "/proc/$1/stat"
    case ${stat##*) } in
    '' | Z* | X*) echo gone && return ;;
    esac
    grep -qsz '^CLAUDE_CONFIG_DIR=.' "/proc/$1/environ" && echo elsewhere && return
    echo there
}

# The panes of a terminal, and last what is known of its tmux: "=there", "=gone"
# or "=stuck". It does not wait for the end of what tmux prints: one that hangs
# keeps that open, also without its client.
ask() {
    {
        timeout -s KILL 1 tmux -L "triple-c-$1" list-panes -a -F '#{session_name}	#{pane_pid}	#{session_created}	#{session_last_attached}	#{@triple_c_name}' 2>&1
        printf '\n=%s\n' $?
    } | {
        known=stuck
        count=0
        while IFS= read -r line; do
            case $line in
            'claude	'*)
                count=$((count + 1))
                [ "$count" -gt 20 ] || printf '%s\n' "$line"
                ;;
            'no server running on '* | 'error connecting to '*'(No such file or directory)') known=gone ;;
            =0) known=there && break ;;
            # Nothing but its own word for it counts.
            =1) break ;;
            =[0-9]*) known=stuck && break ;;
            esac
        done
        echo "=$known"
    }
}

all=
for socket in "$sockets"/triple-c-*; do
    id=${socket##*/triple-c-}
    # The service gives them no other names. Below they are words.
    case $id in
    '' | *[!0-9a-f-]*) continue ;;
    esac
    case " $hung " in
    *" $id "*) ;;
    *) all="$all $id" ;;
    esac
done

ids=
gone=
pids=
stuck=0
for id in $all $hung; do
    [ -S "$sockets/triple-c-$id" ] || continue
    # Each that hangs takes a second.
    if [ "$stuck" -ge 2 ]; then
        ids="$ids $id"
        printf 'L\t%s\n' "$id"
        continue
    fi
    panes=$(ask "$id")
    case ${panes##*=} in
    there) ;;
    gone) gone="$gone $id" && continue ;;
    *)
        stuck=$((stuck + 1))
        ids="$ids $id"
        printf 'Q\t%s\n' "$id"
        continue
        ;;
    esac
    ids="$ids $id"
    while IFS='	' read -r _ pid rest; do
        [ -n "$pid" ] || continue
        pids="$pids $pid"
        printf 'P\t%s\t%s\t%s\t%s\n' "$id" "$pid" "$(how "$pid")" "$rest"
    done << END
${panes%=*}
END
done

if [ -n "$has_reports" ]; then
    find . -mindepth 1 -maxdepth 1 -type f -name '.*' -mmin +1 -delete
    for file in ./*; do
        id=${file#./}
        case $id in
        off | aloud) continue ;;
        esac
        # With the whole of its last answer, which no line here tells.
        id=${id%.said}
        # One with a socket may have been opened since.
        case "$gone " in
        *" $id "*) ;;
        *) [ ! -S "$sockets/triple-c-$id" ] || continue ;;
        esac
        drop "$file"
    done
fi
if [ "$has_reports$messages" = yesoff ]; then
    # Their names end with the process of the hook that writes them. Never "." or
    # "..", which no pattern here matches.
    for file in ./.[!.]* ./..?*; do
        [ -d "/proc/${file##*.}" ] || drop "$file"
    done
    # A hook puts a new file in the place of the old one. This writes into the one
    # that it has read, so it never undoes that. What is not understood can have a
    # message where nobody finds it.
    for file in ./*; do
        [ "$file" != ./off ] || continue
        [ -f "$file" ] && [ ! -L "$file" ] || { drop "$file"; continue; }
        # As the hook writes them.
        grep -qsvx '{"v":1,"event":"[A-Za-z]*","at":[0-9]*,"kind":\(null\|"[a-z_]*"\),"message":\(null\|""\)}' "$file" || continue
        exec 3< "$file"
        without=$(jq -c '.message = ""' <&3) && [ -n "$without" ] &&
            printf '%s\n' "$without" > /proc/self/fd/3 || drop "$file"
        exec 3<&-
    done
fi
[ -n "$pids" ] || exit 0

said=$(cd "$came"; timeout -k 1 3 claude agents --json < /dev/null)
code=$?
if [ "$code" = 0 ]; then
    list=$(echo "${pids# }" | tr ' ' ,)
    said=$(printf '%s' "$said" | jq -c --argjson pids "[$list]" \
        'map(select(.pid | IN($pids[])) | {pid, status, waitingFor})') || code=1
fi
[ "$code" = 0 ] || said=
printf 'A\t%s\t%s\n' "$code" "$said"

set --
for pid in $pids; do
    file=${CLAUDE_CONFIG_DIR:-$HOME/.claude}/sessions/$pid.json
    [ -f "$file" ] && set -- "$@" "$file"
done
[ $# = 0 ] || jq -cn '[inputs | objects | select(.status == "waiting") | {pid, at: .statusUpdatedAt}]' "$@" | sed 's/^/W\t/'

set --
[ -z "$has_reports" ] || for id in $ids; do
    [ -f "./$id" ] && [ ! -L "./$id" ] && set -- "$@" "./$id"
done
[ $# -gt 0 ] || exit 0
# In lines, so that a broken one does not cost the others.
jq -cRn --arg messages "$messages" '[inputs | . as $line | input_filename as $file | try ($line | fromjson) catch empty
    | objects | {id: ($file | sub(".*/"; "")), v, event, at, kind, message}]
    | if $messages == "off" then map(.message = null) else . end
    | if (tojson | utf8bytelength) > 40000
      then map(.message |= if type == "string" then .[0:200] else null end) else . end' "$@" | sed 's/^/R\t/'
exit 0
