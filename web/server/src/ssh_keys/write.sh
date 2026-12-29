# Makes the SSH keys that it is given all that there are, or removes them if
# there are none. They come as the variables TRIPLE_C_SSH_KEY_1, _2 and so on: the
# name of the file, a line break, and what is in it. Only "printf" gets them,
# which is part of the shell: a program's arguments can be read by everybody, and
# no program is started before they are out of the environment.
#
# Prints "there" if root has something to remove when there are no keys.
#
# Exit codes: 0 all is well; 6 nothing could be written, or the folder is
# somebody else's. With any other, keys from before may still be there.
umask 077
dir=/dev/shm/triple-c-keys
break='
'
set --
number=1
while :; do
    eval "one=\${TRIPLE_C_SSH_KEY_$number-}"
    unset "TRIPLE_C_SSH_KEY_$number"
    [ -n "$one" ] || break
    set -- "$@" "$one"
    number=$((number + 1))
done

# Whether there is something of that name, and it is of this user. Everybody
# can make it, but only its owner can remove or replace it. Of a link this
# means the link.
is_ours() {
    [ "$(stat -c %u "$dir" 2>/dev/null)" = "$(id -u)" ]
}

# Leaves nothing of ours. A link is removed, and not what it leads to. What is
# somebody else's stays, and holds no keys of ours.
clear() {
    is_ours || return 0
    [ -L "$dir" ] || chmod 700 "$dir"
    rm -rf "$dir"
    ! is_ours
}

if [ $# = 0 ]; then
    clear 2>/dev/null || exit 1
    for of_root in /etc/ssh/ssh_config.d/50-triple-c.conf /etc/ssh/triple-c_known_hosts \
        /etc/ssh/triple-c_known_hosts.d; do
        [ ! -e "$of_root" ] || echo there
    done
    exit 0
fi
if is_ours && [ -d "$dir" ] && [ ! -L "$dir" ]; then
    chmod 700 "$dir"
else
    clear 2>/dev/null || exit 1
    # Fails if somebody else was faster.
    mkdir -m 700 "$dir" 2>/dev/null || exit 6
fi

is_wanted() {
    name=$1
    shift
    for one; do
        [ "${one%%"$break"*}" != "$name" ] || return 0
    done
    return 1
}

# Those that were withdrawn first. All else that is in there goes too.
for file in "$dir"/* "$dir"/.*; do
    name=${file##*/}
    case $name in . | ..) continue ;; esac
    [ -e "$file" ] || [ -L "$file" ] || continue
    # It is replaced below, also if it is a link.
    if [ -f "$file" ] && is_wanted "$name" "$@"; then
        continue
    fi
    rm -rf "$file" 2>/dev/null
    if [ -e "$file" ] || [ -L "$file" ]; then
        clear 2>/dev/null || exit 1
        exit 6
    fi
done

# By renaming: an "ssh" may be reading.
for one; do
    name=${one%%"$break"*}
    {
        printf '%s' "${one#*"$break"}" > "$dir/$name.new" && mv -fT "$dir/$name.new" "$dir/$name"
    } 2>/dev/null || {
        clear 2>/dev/null || exit 1
        exit 6
    }
done
exit 0
