PATH=/usr/bin:/bin
input=$(cat)
case $input in
REFUSED) ;;
ALLOWED) exit 0 ;;
esac
# Said like this, only the sentence is shown, and not this script. It counts only
# with 0. Without it, 2 refuses too.
echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"An admin of Triple-C does not allow this permission mode. SWITCH."}}' && exit 0
exit 2
