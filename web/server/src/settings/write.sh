# Puts the service's settings for Claude Code in place, as root, or takes them
# away if there are none. They come as a variable, and so does the time zone.
#
# Exit codes: 0 all is well; 3 the file could not be written, or not be read by
# the user; 4 the settings are in place, and the system does not know the time
# zone. With 3, older settings may still be there.
umask 022
text=${TRIPLE_C_SETTINGS-}
zone=${TRIPLE_C_TIME_ZONE-}
unset TRIPLE_C_SETTINGS TRIPLE_C_TIME_ZONE
dir=/etc/claude-code/managed-settings.d
# The last by name, which counts where another file sets the same.
file=$dir/zz-triple-c.json

# By renaming: a Claude Code that runs reads it again by itself. One that finds
# half a file does not start.
write() {
    mkdir -p "$dir" && rm -f "$file.new" && printf '%s' "$text" > "$file.new" &&
        mv -fT "$file.new" "$file" && runuser -u claude -- test -r "$file"
}

if [ -n "$text" ]; then
    write 2>/dev/null || exit 3
elif [ -e "$file" ] || [ -L "$file" ]; then
    rm -f "$file" 2>/dev/null || exit 3
fi
[ -z "$zone" ] || [ -f "/usr/share/zoneinfo/$zone" ] || exit 4
