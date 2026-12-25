# Puts the service's settings for Claude Code in place, as root, or takes them
# away if there are none. They come as variables, and so does the time zone.
#
# Exit codes: 0 all is well; 3 a file could not be written, or not be read by
# the user; 4 the settings are in place, and the system does not know the time
# zone. With 3, older settings may still be there.

# The one it is given begins with folders of the user's.
PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 022
# What is there already is not written to: it may be a link.
set -C
settings=${TRIPLE_C_SETTINGS-}
claude_md=${TRIPLE_C_CLAUDE_MD-}
instructions=${TRIPLE_C_INSTRUCTIONS-}
zone=${TRIPLE_C_TIME_ZONE-}
unset TRIPLE_C_SETTINGS TRIPLE_C_CLAUDE_MD TRIPLE_C_INSTRUCTIONS TRIPLE_C_TIME_ZONE
top=/etc/claude-code
dir=$top/managed-settings.d
ours=$dir/zz-triple-c-instructions.json

# Makes $2 all that is in the file $1, or removes it. By renaming: a Claude Code
# that runs reads it again by itself, and one that finds half a file does not
# start.
put() {
    rm -f "$1.new"
    if [ -z "$2" ]; then
        rm -f "$1"
        return
    fi
    mkdir -p "${1%/*}" && printf '%s' "$2" > "$1.new" && mv -fT "$1.new" "$1" &&
        runuser -u claude -- test -r "$1" && return
    rm -f "$1.new"
    return 1
}

# Of several "claudeMd" Claude Code takes only the last. If somebody else has
# one, ours are a rule beside it, which adds up. That place is not in the
# documentation of Claude Code, so they are there only then.
for other in "$top/managed-settings.json" "$dir"/*.json; do
    [ "$other" != "$ours" ] && grep -qs '"claudeMd"' "$other" || continue
    claude_md=
    break
done
[ -z "$claude_md" ] || instructions=

{
    # The last by name, which counts where another file sets the same.
    put "$dir/zz-triple-c.json" "$settings" &&
        put "$ours" "$claude_md" &&
        put "$top/.claude/rules/zz-triple-c.md" "$instructions"
} 2>/dev/null || exit 3
[ -z "$zone" ] || [ -f "/usr/share/zoneinfo/$zone" ] || exit 4
