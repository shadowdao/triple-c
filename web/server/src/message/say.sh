# Puts a message into the prompt of a terminal of Claude and, if $2 is "send",
# presses Enter. It presses nothing else, ever. If $2 is "call", the message is
# "/voice call", whatever is given: the only command that gets an Enter, and only
# if Claude waits at an empty prompt. The answer is one word:
#
# sent     Claude Code has taken it
# put      it stands in the prompt, as asked
# left     it may stand in the prompt, and nothing was pressed or it was not taken
# draft    somebody has typed something there: nothing was done
# asks     Claude Code asks something, or shows a menu: nothing was done
# gone     there is no such terminal, or it ended just now
# elsewhere, unknown, no-picture: nothing was done
# busy     for a call: it stands in the prompt, and Claude works. Enter would only
#          put it behind that
# own      for a call: somebody has made a command /voice, which would get it: nothing
#          was done
# cannot   for a call: Claude Code has taken it and says that it cannot call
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

# For a call. Nobody has written that command, so nobody may find it sent together
# with what they were typing. So nothing that is typed or pasted reaches the prompt
# from before the command is put in until Enter. What came earlier, Claude Code has
# read earlier: once it shows the command alone, there is nothing else on its way.
# Of a paste that is cut by this, the rest can arrive as if it were typed.
#
# This script can end at any moment, and then nobody but tmux can let anything in again.
# So only `shut` may shut it, in one go with the order to open it 5 s later, and nothing
# may shut it once that can have happened. One that is shut already is not ours.
shut() {
    [ "$(t if-shell -F -t "$pane" '#{pane_input_off}' 'display-message -p not' \
        "run-shell -b -d 5 -C 'select-pane -e -t $pane' ; select-pane -d -t $pane ; display-message -p shut")" = shut ]
}
open() { t select-pane -e -t "$pane"; }
# tmux does each of these in one go: nothing gets in between.
paste_shut() {
    printf '%s' "$1" | t load-buffer -b triple-c - || return 1
    [ "$(t if-shell -F -t "$pane" '#{pane_input_off}' \
        "select-pane -e -t $pane ; paste-buffer -p -r -d -b triple-c -t $pane ; select-pane -d -t $pane ; display-message -p pasted" \
        'display-message -p not')" = pasted ]
}
# Not if the 5 s are over, or the cursor is not where it was at the last look.
press_shut() {
    t if-shell -F -t "$pane" "#{&&:#{pane_input_off},#{==:#{cursor_x}.#{cursor_y},$column.$row}}" \
        "select-pane -e -t $pane ; send-keys -t $pane Enter ; display-message -p pressed" \
        "select-pane -e -t $pane ; display-message -p not"
}
# What stands around the prompt, in pieces, since hints there go when something is typed.
pieces() {
    rows | awk -v prompt="$((row + 1))" 'NR != prompt && !/^─+$/ { gsub(/ · |   */, "\n"); print }' | grep -v '^ *$'
}
# The pieces that were not there before.
news() {
    { echo "$before"; echo; pieces; } |
        awk '/^$/ { is_now = 1; next } !is_now { had[$0]++; next } had[$0]-- < 1'
}
# With a list of commands on the screen, Enter could take another one from it. How a
# list looks can change, so there has to be nothing new at all.
has_command() { look && [ "$part" = all ] && [ "$typed" = "$text" ] && [ -z "$(news)" ]; }
# As 2.1.358 says it without a login that has calls, and one that does not know them.
# Only beginnings: on a phone the rest is in other rows.
cannot() { news | grep -Eq "^([^ ]+ )?(/voice needs a |/voice isn.t available |Args from /voice: call|Unknown mode: \"call\")"; }
# Somebody may type on at once.
is_off() { ! is_there || { look && [ "${typed#"$text"}" = "$typed" ]; } || [ "$(state)" = waiting ]; }
# `name: voice` as YAML can have it: in quotes, with spaces or a remark, in the next line, or in
# braces. A line of the text below that looks the same counts too.
NAMED_VOICE='(?:^|\n)[ \t{]*(["'\'']?)name\1[ \t]*:\s*(?:!!str\s+)?(?:[|>][-+0-9]*\s+)?(["'\'']?)voice\2[ \t\r]*(?:\n|\z|[,}]|(?<=\s)#)'
# A command or a skill of that name gets the text instead of Claude Code's own /voice: of
# the folder or one above it, or of the person. 2.1.358 takes none from a plugin.
has_own() {
    folder=$(t display-message -p -t "$pane" '#{pane_current_path}')
    case $folder in /*) ;; *) end unknown ;; esac
    is_own "${CLAUDE_CONFIG_DIR:-$HOME/.claude}" && return
    while :; do
        is_own "$folder/.claude" && return
        [ -n "$folder" ] || return 1
        folder=${folder%/*}
    done
}
is_own() {
    [ ! -e "$1/commands/voice.md" ] && [ ! -e "$1/skills/voice/SKILL.md" ] || return 0
    # A link that leads nowhere is no skill, and would be a fault below.
    for skill in "$1"/skills/*/SKILL.md; do [ ! -e "$skill" ] || set -- "$@" "$skill"; done
    shift
    [ $# -gt 0 ] || return 1
    timeout 2 grep -qszP "$NAMED_VOICE" "$@"
    # Only that none has it is sure. If the look takes too long or fails, one can be there.
    [ $? -ne 1 ]
}
call() {
    ! has_own || end own
    shut || end unknown
    # Somebody can have typed since the first look.
    is_empty || { open; end draft; }
    before=$(pieces)
    paste_shut "$text" && wait_for has_command 3 || { open; end left; }
    case $(state) in
    idle) ;;
    busy) open; end busy ;;
    *) open; end left ;;
    esac
    has_command && [ "$(now)" -lt "$until" ] || { open; end left; }
    case $(press_shut) in
    pressed) ;;
    not) end put ;;
    *) end left ;;
    esac
}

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

if [ "$how" = call ]; then
    text='/voice call'
    call
    wait_for is_off 3 || end left
    # It says at once that it cannot, if it knows that by itself.
    ! wait_for cannot 2 || end cannot
    is_there || end gone
    end sent
fi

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
