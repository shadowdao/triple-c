# Says whether anybody works in the terminals of this system. It changes nothing. No command
# and no argument of what runs there is in it, since those can hold secrets. Each line begins
# with a letter and a tab:
#
# N  the time here, in s
# T  a pane of a terminal: ID, what the terminal was opened for, when it last showed
#    something, what is in front in it, name
# Q  a terminal whose tmux did not say clearly how it is
#
# In front is one of these:
# shell   a shell that waits for a command, whoever started it
# claude  Claude Code, which says itself whether it works
# other   anything else, and whatever cannot be found out
exec 2> /dev/null
export LC_ALL=C.UTF-8
user=$(id -u) && [ -n "$user" ] || exit 1
sockets=${TMUX_TMPDIR:-/tmp}/tmux-$user
printf 'N\t%s\n' "$(date +%s)"
command -v tmux > /dev/null || exit 1
[ ! -e "$sockets" ] || [ -r "$sockets" ] || exit 1

# $1 is the process that the pane was opened with. What has the keyboard is its terminal's
# group in front, whose number is that of its first process.
front() {
    stat=
    read -r stat < "/proc/$1/stat"
    # shellcheck disable=SC2086
    set -- ${stat##*) }
    # Without the shell that every script has, a program is all that is there.
    [ "${6:-0}" -gt 0 ] || { echo other && return; }
    # Its arguments, each on a line.
    tr '\n\0' ' \n' < "/proc/$6/cmdline" | {
        # One that names itself anew ends without a line's end.
        IFS= read -r name || [ -n "$name" ] || { echo other && return; }
        name=${name##*/}
        case ${name#-} in
        claude) is=claude ;;
        bash | sh | dash | zsh | fish | ash | ksh) is=shell ;;
        *) echo other && return ;;
        esac
        while IFS= read -r argument; do
            case $is:$argument in
            # One question, and then it ends.
            claude:-p | claude:--print) is=other && break ;;
            # A script, or a command.
            shell:-c | shell:-[a-z]*c | shell:[!-]*) is=other && break ;;
            esac
        done
        echo "$is"
    }
}

for socket in "$sockets"/triple-c-*; do
    [ -S "$socket" ] || continue
    id=${socket##*/triple-c-}
    # The service gives them no other names.
    case $id in
    '' | *[!0-9a-f-]*) continue ;;
    esac
    # It does not wait for the end of what tmux prints: one that hangs keeps that open.
    panes=$(
        {
            timeout -s KILL 1 tmux -L "triple-c-$id" list-panes -a -F '#{session_name}	#{pane_pid}	#{window_activity}	#{@triple_c_name}' 2>&1
            printf '\n=%s\n' $?
        } | {
            known=stuck
            while IFS= read -r line; do
                case $line in
                '='*) [ "$line" != =0 ] || known=there; break ;;
                'no server running on '* | 'error connecting to '*'(No such file or directory)')
                    known=gone && break ;;
                ?*) printf '%s\n' "$line" ;;
                esac
            done
            echo "=$known"
        }
    )
    case ${panes##*=} in
    there) ;;
    gone) continue ;;
    *) printf 'Q\t%s\n' "$id" && continue ;;
    esac
    while IFS='	' read -r kind pid activity name; do
        [ -n "$pid" ] || continue
        printf 'T\t%s\t%s\t%s\t%s\t%s\n' "$id" "$kind" "$activity" "$(front "$pid")" "$name"
    done << END
${panes%=*}
END
done
exit 0
