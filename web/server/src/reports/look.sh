# Says how the Claude terminals of this system are doing. It changes nothing but
# what the hooks of terminals that are gone have left. Each line begins with a
# letter and a tab:
#
# N  the time here, in ms
# Q  a terminal whose tmux does not answer
# P  a pane of a terminal of Claude: ID, process, how that is, when the terminal
#    was opened and when somebody attached last, name. A terminal can have more
#    than one, as agents that work together do.
# A  how asking Claude Code ended, and what it said of those processes
# R  what the hooks said last, by terminal
#
# What Claude Code says comes before what the hooks said: so the report is there
# that belongs to its answer.
# Also what the shell itself says of a program that was killed.
exec 2> /dev/null
export LC_ALL=C.UTF-8
sockets=${TMUX_TMPDIR:-/tmp}/tmux-$(id -u)
reports=/dev/shm/triple-c-reports
printf 'N\t%s\n' "$(date +%s%3N)"
command -v tmux > /dev/null || exit 0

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

ids=
pids=
stuck=0
for socket in "$sockets"/triple-c-*; do
    [ -S "$socket" ] || continue
    id=${socket##*/triple-c-}
    # Each that hangs takes a second.
    if [ "$stuck" -ge 2 ]; then
        ids="$ids $id"
        printf 'Q\t%s\n' "$id"
        continue
    fi
    # A tmux that hangs keeps the pipe open, also without its client.
    panes=$(timeout -s KILL 1 tmux -L "triple-c-$id" list-panes -a -F '#{session_name}	#{pane_pid}	#{session_created}	#{session_last_attached}	#{@triple_c_name}' |
        timeout 1 grep '^claude	')
    if [ $? = 124 ]; then
        stuck=$((stuck + 1))
        ids="$ids $id"
        printf 'Q\t%s\n' "$id"
        continue
    fi
    panes=$(printf '%s\n' "$panes" | head -n 20)
    [ -n "$panes" ] || continue
    ids="$ids $id"
    while IFS='	' read -r _ pid rest; do
        pids="$pids,$pid"
        printf 'P\t%s\t%s\t%s\t%s\n' "$id" "$pid" "$(how "$pid")" "$rest"
    done << END
$panes
END
done

if [ -d "$reports" ] && [ ! -L "$reports" ]; then
    find "$reports" -type f -name '.*' -mmin +1 -delete
    for file in "$reports"/*; do
        case "$ids " in
        *" ${file##*/} "*) ;;
        *) rm -f "$file" ;;
        esac
    done
fi
[ -n "$pids" ] || exit 0

said=$(timeout -k 1 4 claude agents --json < /dev/null)
code=$?
said=$(printf '%s' "$said" | jq -c --argjson pids "[${pids#,}]" \
    'map(select(.pid | IN($pids[])) | {pid, status, waitingFor})') || code=1
printf 'A\t%s\t%s\n' "$code" "$said"

set --
for id in $ids; do
    [ -f "$reports/$id" ] && set -- "$@" "$reports/$id"
done
[ $# -gt 0 ] || exit 0
# In lines, so that a broken one does not cost the others.
jq -cRn '[inputs | . as $line | input_filename as $file | try ($line | fromjson) catch empty
    | objects | {id: ($file | sub(".*/"; "")), v, event, at, kind, message}]
    | if (tojson | utf8bytelength) > 40000
      then map(.message |= if type == "string" then .[0:200] else null end) else . end' "$@" | sed 's/^/R\t/'
exit 0
