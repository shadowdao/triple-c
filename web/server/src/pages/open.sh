#!/bin/bash
# triple-c-open: stands in for a browser, which this system does not have.
#
# Put here by Triple-C's web service, in the place of the image's. It hands an
# address to the page on which somebody has this terminal open, and that page
# offers to open it. Nobody waits for them.
#
# The sequence ESC ] 7777 ; open ; BASE64 ; end BEL goes to each tmux client
# itself. In the terminal's own output tmux would drop it, and a command that
# Claude Code runs has no controlling terminal. "end" tells a whole one from one
# that was cut off.

set -u
export LC_ALL=C
MOST=8192
MOST_TARGETS=8

note() { printf '%s\n' "triple-c-open: $1" >&2; }

# A browser that somebody has installed wins where it can be seen.
real_browser() {
    [ -n "${DISPLAY-}${WAYLAND_DISPLAY-}" ] || return
    local name
    for name in firefox firefox-esr google-chrome google-chrome-stable chromium \
        chromium-browser brave-browser microsoft-edge; do
        command -v "$name" && return
    done
    return 1
}

# The page checks it all again.
is_page() {
    [ "${#1}" -le "$MOST" ] || return
    case $1 in *[[:space:][:cntrl:]]*) return 1 ;; esac
    case $1 in [Hh][Tt][Tt][Pp]://?* | [Hh][Tt][Tt][Pp][Ss]://?*) ;; *) return 1 ;; esac
}

# Hands $1 to the page at the terminal $2 of the tmux server at $3.
tell() {
    # In one piece: between two, tmux could draw. Bash writes several, and not every dd can
    # write to a terminal.
    printf '\033]7777;open;%s;end\a' "$1" | timeout 2 perl -e '
        use Fcntl;
        local $/;
        my $all = <STDIN>;
        sysopen(my $page, $ARGV[0], O_WRONLY | O_NOCTTY) or exit 1;
        exit((syswrite($page, $all) // 0) != length $all);
    ' "$2" || return
    # It may have come between two halves of what tmux was drawing.
    timeout 2 tmux -S "$3" refresh-client -t "$2" < /dev/null
    return 0
}

# Fails if no page was reached. Only a terminal of the service's has one.
hand_over() {
    local socket=${TMUX-} tty encoded reached=1
    socket=${socket%,*,*}
    case ${socket##*/} in triple-c-*) ;; *) return 1 ;; esac
    encoded=$(printf '%s' "$1" | base64 -w 0) || return
    # All at once, since a page that takes nothing any more costs each its time.
    local each=()
    while read -r tty; do
        [ -c "$tty" ] || continue
        tell "$encoded" "$tty" "$socket" &
        each+=("$!")
    done < <(timeout 2 tmux -S "$socket" list-clients -F '#{client_tty}')
    local one
    for one in "${each[@]}"; do
        wait "$one" && reached=0
    done
    return "$reached"
} 2> /dev/null

targets=()
for argument in "$@"; do
    case $argument in
        -h | --help) echo "Usage: triple-c-open ADDRESS..."; exit 0 ;;
        # xdg-open and others have some, which mean nothing here.
        -*) ;;
        *) targets+=("$argument") ;;
    esac
done
if [ "${#targets[@]}" = 0 ]; then
    note "no address was given"
    exit 1
fi
if browser=$(real_browser); then
    exec "$browser" "${targets[@]}"
fi
if [ "${#targets[@]}" -gt "$MOST_TARGETS" ]; then
    note "more than $MOST_TARGETS addresses at once"
    exit 4
fi
code=0
for target in "${targets[@]}"; do
    if ! is_page "$target"; then
        note "only addresses with http:// or https:// can be opened"
        code=4
    elif hand_over "$target"; then
        note "the Triple-C page of this terminal offers to open this:"
        printf '%s\n' "$target" >&2
    else
        note "nobody has this terminal open in Triple-C. Open this yourself:"
        printf '%s\n' "$target" >&2
    fi
done
exit "$code"
