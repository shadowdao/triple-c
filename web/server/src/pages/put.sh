# Puts the stand-in for a browser in its place, as root. Its text comes as a
# variable. Exit codes: 0 it is there, or somebody else's is; 3 it could not be
# written.

# The one it is given begins with folders of the user's.
PATH=/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/bin
umask 022
set -C
text=${TRIPLE_C_OPEN-}
unset TRIPLE_C_OPEN
place=/usr/local/bin
file=$place/triple-c-open

# The image's, or an older one of these. All else is somebody's own.
if [ -e "$file" ] || [ -L "$file" ]; then
    [ -f "$file" ] && [ ! -L "$file" ] || exit 0
    [ "$(sed -n '2s/^\(# triple-c-open\)[: ].*/\1/p' "$file")" = "# triple-c-open" ] || exit 0
fi
if [ "$(cat "$file" 2>/dev/null)" != "$text" ]; then
    # By renaming: one that runs reads its file to the end.
    rm -f "$file.new"
    printf '%s\n' "$text" > "$file.new" && chmod 755 "$file.new" && mv -fT "$file.new" "$file" || {
        rm -f "$file.new"
        exit 3
    }
fi 2>/dev/null
# The image has them all. On another one only those that nobody has are made.
for name in xdg-open sensible-browser www-browser x-www-browser gnome-open gvfs-open kde-open open; do
    [ -L "$place/$name" ] || command -v "$name" > /dev/null || ln -s "$file" "$place/$name" 2>/dev/null
done
exit 0
