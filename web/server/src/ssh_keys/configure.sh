# As root: tells "ssh" which key is for which host, and by which keys hosts are
# known, or takes both away. They come as variables, and nothing of them is
# secret: the configuration, the host keys that everybody knows, and as
# TRIPLE_C_KNOWN_HOSTS_1, _2 and so on those of each key: the name of the file, a
# line break, and what is in it. $1 is one of the hosts.
#
# Exit codes: 0 all is well; 3 a file could not be written or removed; 5 there is
# no ssh; 7 it does not read what is in /etc/ssh/ssh_config.d.

# The one it is given begins with folders of the user's.
PATH=/usr/sbin:/usr/bin:/sbin:/bin
umask 022
# What is there already is not written to: it may be a link.
set -C
host=$1
file=/etc/ssh/ssh_config.d/50-triple-c.conf
known=/etc/ssh/triple-c_known_hosts
break='
'
if [ -z "${TRIPLE_C_SSH_CONFIG-}" ]; then
    # The one that names the others first.
    rm -rf "$file" 2>/dev/null && rm -rf "$known" "$known.d" 2>/dev/null || exit 3
    exit 0
fi

# Makes $2 all that is in the file $1. By renaming: an "ssh" that finds half a
# file does not start.
put() {
    rm -f "$1.new"
    mkdir -p "${1%/*}" && printf '%s' "$2" > "$1.new" && mv -fT "$1.new" "$1" && return
    rm -f "$1.new"
    return 1
}

names=/
put_all() {
    put "$known" "$TRIPLE_C_KNOWN_HOSTS" || return
    number=1
    while eval "one=\${TRIPLE_C_KNOWN_HOSTS_$number-}" && [ -n "$one" ]; do
        name=${one%%"$break"*}
        put "$known.d/$name" "${one#*"$break"}" || return
        names=$names$name/
        number=$((number + 1))
    done
    put "$file" "$TRIPLE_C_SSH_CONFIG" || return
    # Nothing names the others any more.
    for one in "$known.d"/*; do
        case $names in *"/${one##*/}/"*) ;; *) rm -rf "$one" || return ;; esac
    done
}
put_all 2>/dev/null || exit 3
command -v ssh >/dev/null || exit 5
# Only the file for everybody: root's own can run programs and wait for them.
timeout 10 ssh -G -F /etc/ssh/ssh_config "$host" 2>/dev/null </dev/null |
    grep -q triple-c_known_hosts || exit 7
