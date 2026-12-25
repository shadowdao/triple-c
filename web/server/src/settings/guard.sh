input=$(cat)
case $input in
REFUSED) ;;
ALLOWED) exit 0 ;;
esac
echo "An admin of Triple-C does not allow this permission mode. Change it with Shift+Tab to one of: MODES." >&2
exit 2
