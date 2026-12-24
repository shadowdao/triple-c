# Writes the tokens and the helper that gives them to git, or removes them if
# there are none. $1 is the helper. The tokens come as a variable, and only
# "printf" gets them, which is part of the shell: a program's arguments can be
# read by everybody.
#
# Exit codes: 0 all is well; 3 git's settings cannot be changed; 4 they are
# locked; 5 there is no git; 6 nothing could be written. With any other, tokens
# from before may still be there.
umask 077
text=${TRIPLE_C_GIT-}
unset TRIPLE_C_GIT
dir=/dev/shm/triple-c-git

# A link is removed, and not what it leads to.
clear() {
    rm -rf "$dir"
    [ ! -e "$dir" ] && [ ! -L "$dir" ]
}

# By renaming: another terminal's git may be reading.
write() {
    rm -f "$dir/$1.new" && printf '%s' "$2" > "$dir/$1.new" && mv -fT "$dir/$1.new" "$dir/$1"
}

if [ -L "$dir" ] || [ ! -d "$dir" ] || [ ! -O "$dir" ]; then
    clear || exit 1
fi
if [ -z "$text" ]; then
    clear
    exit
fi
{
    mkdir -p "$dir" && chmod 700 "$dir" && write helper "$1" && write credentials "$text"
} 2>/dev/null || {
    clear || exit 1
    exit 6
}

command -v git >/dev/null || exit 5
# Without a word when there are no tokens. git adds what it wants to the end.
helper='!test ! -r /dev/shm/triple-c-git/helper || sh /dev/shm/triple-c-git/helper'
if [ "$(git config --global --get-all credential.helper triple-c-git 2>/dev/null)" = "$helper" ]; then
    exit 0
fi
# Beside those of the user.
git config --global --replace-all credential.helper "$helper" triple-c-git 2>/dev/null && exit 0
if [ -e "$HOME/.gitconfig.lock" ]; then
    exit 4
fi
exit 3
