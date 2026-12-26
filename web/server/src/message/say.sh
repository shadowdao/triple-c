# Puts a message into the prompt of a terminal of Claude and, if $2 is "send",
# presses Enter. It presses nothing else, ever. The answer is one word:
#
# sent     Claude Code has taken it
# put      it stands in the prompt, as asked
# left     it may stand in the prompt, and nothing was pressed or it was not taken
# draft    somebody has typed something there: nothing was done
# asks     Claude Code asks something, or shows a menu: nothing was done
# gone     there is no such terminal, or it ended just now
# elsewhere, unknown, no-picture: nothing was done
#
# $1 is the terminal. TRIPLE_C_PICTURES are paths, one in each line. The message
# is in no argument of any program: everybody on the system can read those.
#
# Two looks have to agree before Enter: what Claude Code says of itself, and what
# is on the screen. Each alone keeps a question from getting the message. Whoever
# starts this ends it after 25 s, and Enter is not pressed later than after 15.
export LC_ALL=C.UTF-8
text=$TRIPLE_C_TEXT
pictures=$TRIPLE_C_PICTURES
unset TRIPLE_C_TEXT TRIPLE_C_PICTURES
id=$1
how=$2
faint=$(printf '\033[')
newline='
'
now() { date +%s; }
until=$(($(now) + 15))
end() {
    echo "$1"
    exit 0
}
t() { timeout -s KILL 2 tmux -L "triple-c-$id" "$@" 2> /dev/null; }
# Claude Code draws a space that does not break after its sign.
rows() { t capture-pane -p -t "$pane" "$@" | sed 's/\xc2\xa0/ /g'; }

# How Claude Code is, by its own word.
state() {
    timeout -k 1 5 claude agents --json 2> /dev/null < /dev/null |
        jq -r --argjson pid "$pid" '[.[] | select(.pid == $pid)][0].status // "none"'
}
is_free() { case $(state) in idle | busy) ;; *) return 1 ;; esac; }

# The prompt: the rows from the one with the sign to the one with the cursor, without
# the sign and what stands under it. There is a line right above and right below it.
# An answer to a question has neither, and is further to the right. If the prompt is
# higher than the screen, its sign is not to be seen, and only its end is.
look() {
    at=$(t display-message -p -t "$pane" '#{cursor_x} #{cursor_y}') && [ -n "$at" ] || return 1
    column=${at% *}
    row=${at#* }
    typed=$(rows -S 0 -E "$((row + 1))" | awk -v last="$((row + 1))" '
        { line[NR] = $0 }
        END {
            if (NR != last + 1 || line[NR] !~ /^──/) exit 1
            for (first = last; first > 1 && line[first] !~ /^❯( |$)/; first--)
                if (line[first] !~ /^(  |$)/) exit 1
            if (first > 1 && line[first - 1] !~ /^──/) exit 1
            if (first == 1) {
                for (i = 1; i <= last; i++) if (line[i] !~ /^(❯ |  )[^ ]|^ *$/) exit 1
                print "end"
            } else print "all"
            for (i = first; i <= last; i++) {
                sub(/^(❯ ?|  )/, "", line[i])
                print line[i]
            }
        }') || return 1
    part=${typed%%"$newline"*}
    typed=${typed#"$part"}
    typed=${typed#"$newline"}
}
# Nothing is typed: the sign alone, or with a hint, which is faint.
is_empty() {
    look && [ "$part" = all ] && [ "$column" = 2 ] || return 1
    [ -n "$typed" ] || return 0
    case $(rows -e -S "$row" -E "$row") in *"${faint}2m"* | *"${faint}0;2m"*) ;; *) return 1 ;; esac
}
paste() { printf '%s' "$1" | t load-buffer -b triple-c - && t paste-buffer -p -r -d -b triple-c -t "$pane"; }
# Waits until $1 is so, for $2 seconds, and not after the time for Enter.
wait_for() {
    most=$(($(now) + $2))
    [ "$most" -lt "$until" ] || most=$until
    until $1; do
        [ "$(now)" -lt "$most" ] || return 1
        sleep 0.1
    done
}
# The prompt has all pictures and nothing else.
has_pictures() {
    look && [ "$part" = all ] && typed=$typed count=$count jq -en '
        env.typed | [scan("\\[Image\\s+#[0-9]+\\]")] as $all
        | ($all | length | tostring) == env.count
            and (gsub("\\[Image\\s+#[0-9]+\\]"; "") | test("^\\s*$"))' > /dev/null
}
# The prompt has the message and nothing else, or what stands for a long one. Where
# lines were broken is not to be seen, nor how a language is written from right to
# left, nor signs without a width, nor the colour of a hand. So the characters are
# counted, and not their order; at the end of a high prompt they have to be the last.
has_text() {
    look && typed=$typed count=${count:-0} part=$part text=$text jq -en '
        def signs: gsub("[\\s\\p{M}\\p{Cf}]"; "") | explode | map(select(. < 127995 or . > 127999));
        env.typed as $typed
        | (env.text | signs) as $text
        | if env.part == "end" then
            ($typed | signs) as $seen
            | ($seen | length) as $n
            | $n > 0 and $n <= ($text | length) and $text[-$n:] == $seen
          else
            [$typed | scan("\\[Image\\s+#[0-9]+\\]")][:env.count | tonumber] as $pictures
            | (reduce $pictures[] as $one ($typed; ltrimstr(" ") | ltrimstr("\n") | ltrimstr($one))) as $rest
            | ($rest | test("^\\s*\\[Pasted\\s+text\\s+#[0-9]+(\\s+\\+[0-9]+\\s+lines)?\\]\\s*$"))
                or ($rest | signs | sort) == ($text | sort)
          end' > /dev/null
}
is_there() { t has-session; }
is_taken() { ! is_there || is_empty || [ "$(state)" = waiting ]; }

# The first pane is the one that the terminal was opened with.
first=$(t list-panes -s -F '#{pane_id} #{pane_pid} #{session_name} #{pane_current_command}' | head -n 1)
[ -n "$first" ] || end gone
pane=${first%% *}
first=${first#* }
pid=${first%% *}
[ "${first#* }" = 'claude claude' ] || end elsewhere
case $(state) in
idle | busy) ;;
waiting) end asks ;;
*) end unknown ;;
esac
is_empty || end draft

if [ -n "$pictures" ]; then
    count=0
    while IFS= read -r path; do
        [ -f "$path" ] && [ -r "$path" ] || end no-picture
        count=$((count + 1))
    done << EOF
$pictures
EOF
    paste "$pictures" || end left
    wait_for has_pictures 10 || end left
fi
if [ -n "$text" ]; then
    [ -z "$pictures" ] || text=" $text"
    is_free || end left
    paste "$text" || end left
    wait_for has_text 3 || end left
fi
[ "$how" = send ] || end put
# A question can have come meanwhile.
is_free || end left
[ "$(now)" -lt "$until" ] || end left
t send-keys -t "$pane" Enter || end left
most=$(($(now) + 3))
until is_taken; do
    [ "$(now)" -lt "$most" ] || end left
    sleep 0.1
done
is_there || end gone
end sent
