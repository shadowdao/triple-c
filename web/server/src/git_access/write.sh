# Writes the tokens and the helper that gives them to git, or removes them if
# there are none. $1 is the helper. The tokens come as a variable, and only
# "printf" gets them, which is part of the shell: a program's arguments can be
# read by everybody.
#
# Exit codes: 0 all is well; 3 git's settings cannot be changed; 4 they are
# locked; 5 there is no git; 6 nothing could be written, or the folder is
# somebody else's. With any other, tokens from before may still be there.
umask 077
text=${TRIPLE_C_GIT-}
unset TRIPLE_C_GIT
dir=/dev/shm/triple-c-git

# Whether there is something of that name, and it is of this user. Everybody
# can make it, but only its owner can remove or replace it. Of a link this
# means the link.
is_ours() {
    [ "$(stat -c %u "$dir" 2>/dev/null)" = "$(id -u)" ]
}

# Leaves nothing of ours. A link is removed, and not what it leads to. What is
# somebody else's stays, and holds no tokens of ours.
clear() {
    is_ours || return 0
    [ -L "$dir" ] || chmod 700 "$dir"
    rm -rf "$dir"
    ! is_ours
}

# By renaming: another terminal's git may be reading.
write() {
    rm -f "$dir/$1.new" && printf '%s' "$2" > "$dir/$1.new" && mv -fT "$dir/$1.new" "$dir/$1"
}

# With a limit: ~/.gitconfig may be something that never ends.
settings() {
    timeout 10 git config --global "$@" 2>/dev/null
}

# Only to be tidy: the setting itself uses nothing that is not ours.
forget() {
    settings --unset-all credential.helper triple-c-git
}

if [ -z "$text" ]; then
    clear || exit 1
    forget
    exit 0
fi
if is_ours && [ -d "$dir" ] && [ ! -L "$dir" ]; then
    chmod 700 "$dir"
else
    clear || exit 1
    # Fails if somebody else was faster.
    mkdir -m 700 "$dir" 2>/dev/null || {
        forget
        exit 6
    }
fi
{
    write helper "$1" && write credentials "$text"
} 2>/dev/null || {
    clear || exit 1
    forget
    exit 6
}

command -v git >/dev/null || exit 5
# After a restart the folder is gone, and anybody can make one of that name
# with a helper of theirs. So this first goes into it and then looks at where
# it is: by then nobody can put another in its place, and into one that is
# ours nobody else can put a file. It says nothing if there are no tokens. git
# adds what it wants to the end.
helper='!f() { cd -P /dev/shm/triple-c-git 2>/dev/null && [ "$(pwd -P)" = /dev/shm/triple-c-git ] && [ -O . ] && sh ./helper "$1"; :; }; f'
there=$(settings --get-all credential.helper triple-c-git)
code=$?
if [ "$there" = "$helper" ]; then
    exit 0
fi
# The time was up.
if [ "$code" = 124 ]; then
    exit 3
fi
# Beside those of the user.
settings --replace-all credential.helper "$helper" triple-c-git && exit 0
if [ -e "$HOME/.gitconfig.lock" ]; then
    exit 4
fi
exit 3
