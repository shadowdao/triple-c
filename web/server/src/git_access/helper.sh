# git asks this for a login: "get" on the command line and what it wants on
# stdin. The tokens lie beside this file, in memory, in the folder that this
# runs in.
#
# "store" and "erase" are left alone: the file is written by Triple-C only.
[ "$1" = get ] || exit 0

# git says the host as the URL has it. In the file it is in lower case and
# without the usual port.
asked=$(sed '/^host=/ { s/:443$//; y/ABCDEFGHIJKLMNOPQRSTUVWXYZ/abcdefghijklmnopqrstuvwxyz/; }')
found=$(printf '%s\n\n' "$asked" | git credential-store --file ./credentials get)
[ -n "$found" ] || exit 0

case $asked in
*'capability[]=authtype'*)
    # What git knows as user name and password it offers to every helper to
    # keep, and "store" would write it to the disk. So git gets the header
    # itself, which it keeps to itself if it is "ephemeral". When a server
    # refuses it git still tells every helper. With the user name, one that
    # does not know this form cannot take it for all logins of the host.
    user=$(printf '%s\n' "$found" | sed -n 's/^username=//p')
    password=$(printf '%s\n' "$found" | sed -n 's/^password=//p')
    header=$(printf '%s:%s' "$user" "$password" | base64 -w0)
    printf '%s\n' 'capability[]=authtype' authtype=Basic ephemeral=1 \
        "username=$user" "credential=$header"
    ;;
*)
    # git before 2.46, and programs that speak for it.
    printf '%s\n' "$found"
    ;;
esac
