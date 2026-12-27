# Prints what Claude answered last in the terminal $1, as its hook has left it, or
# ends with 4 if there is nothing. The folder is only used if it is this user's and
# nobody else's: see look.sh.
exec 2> /dev/null
reports=/dev/shm/triple-c-reports
cd -P "$reports" || exit 4
case "$(pwd -P) $(stat -c '%u %a' .)" in
"$reports $(id -u) "*00) ;;
*) exit 4 ;;
esac
# Messages were turned off, or reading aloud, and no hook has run since.
[ ! -e ./off ] && [ -e ./aloud ] || exit 4
file=./$1.said
[ -f "$file" ] && [ ! -L "$file" ] || exit 4
exec head -c 60000 "$file"
