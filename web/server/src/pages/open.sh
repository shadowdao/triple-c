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

# "https://docs.example@evil.example/" leads to the second. A browser reads a \ as a /, and
# any number of them as two.
has_user() {
    local rest=${1#*:}
    rest=${rest#"${rest%%[!/\\]*}"}
    case ${rest%%[/\\?#]*} in *@*) ;; *) return 1 ;; esac
}

# Whatever is started here ends in bounded time, also if it does not want to.
soon() { timeout -k 1 2 "$@"; }

# Hands the sequences $1 to the page at the terminal $2 of the tmux server at $3.
tell() {
    local is_told
    # In one piece: between two, tmux could draw. Bash writes several, and not every dd can
    # write to a terminal.
    printf '%s' "$1" | soon perl -e '
        use Fcntl;
        local $/;
        my $all = <STDIN>;
        sysopen(my $page, $ARGV[0], O_WRONLY | O_NOCTTY) or exit 1;
        exit((syswrite($page, $all) // 0) != length $all);
    ' "$2"
    is_told=$?
    # It may have come between two halves of what tmux was drawing. If it was cut off, the page
    # takes what comes next for the rest of it.
    soon tmux -S "$3" refresh-client -t "$2" < /dev/null
    return "$is_told"
}

# Hands over all of them at once. Fails if no page was reached. Only a terminal of the
# service's has one.
hand_over() {
    local socket=${TMUX-} tty target encoded all='' reached=1
    [ "$#" != 0 ] || return
    socket=${socket%,*,*}
    case ${socket##*/} in triple-c-*) ;; *) return 1 ;; esac
    for target in "$@"; do
        encoded=$(printf '%s' "$target" | base64 -w 0) || return
        all+=$'\033]7777;open;'$encoded$';end\a'
    done
    # All at once, since a page that takes nothing any more costs each its time.
    local each=()
    # A tmux server that hangs has the other end of this too, and keeps it when its client has
    # ended. So waiting for the end of it needs a bound of its own.
    while read -r -t 4 tty; do
        [ -c "$tty" ] || continue
        tell "$all" "$tty" "$socket" &
        each+=("$!")
    done < <(soon tmux -S "$socket" list-clients -F '#{client_tty}')
    local one
    for one in "${each[@]}"; do
        wait "$one" && reached=0
    done
    return "$reached"
# Nor may it keep what this writes to: whoever started this may read that to its end.
} > /dev/null 2>&1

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
pages=()
for target in "${targets[@]}"; do
    if ! is_page "$target"; then
        note "only addresses with http:// or https:// can be opened"
        code=4
    elif has_user "$target"; then
        note "an address with a user name or a password in it is not offered"
        code=4
    else
        pages+=("$target")
    fi
done
said="nobody has this terminal open in Triple-C. Open this yourself:"
hand_over "${pages[@]}" && said="the Triple-C page of this terminal offers to open this:"
for page in "${pages[@]}"; do
    note "$said"
    printf '%s\n' "$page" >&2
done
exit "$code"
