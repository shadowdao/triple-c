{ umask 077; PATH=/usr/bin:/bin; d=/dev/shm/triple-c-reports; f=./.TERMINAL.$$; n=LENGTH; a=ANSWER; mkdir $d
cd -P $d && [ "$(pwd -P)" = $d ] && case $(stat -c '%u %a' .) in "$(id -u) "*00) ;; *) false ;; esac && { [ -e ./off ] && n=0
[ $n != 0 ] && [ -e ./aloud ] || { a=0; rm -f ./TERMINAL.said; }
s=$(timeout 1 jq -cr --argjson n $n --argjson a $a 'def text(n): if type == "string" then .[0:n] else null end;
def said(n): if .hook_event_name == "Stop" then .last_assistant_message | text(n) else null end;
{v: 1, event: .hook_event_name, at: (now * 1000 | floor), kind: (.error | text(40)), message: said($n)},
(said($a) | strings | select(. != ""))') && [ -n "$s" ] && { case $s in *'"event":"Stop"'*)
printf '%s\n' "$s" | sed 1d > $f && [ -s $f ] && mv -fT $f ./TERMINAL.said || rm -f $f ./TERMINAL.said ;; esac
printf '%s\n' "$s" | sed 1q > $f && mv -fT $f ./TERMINAL; } || rm -f $f ./TERMINAL ./TERMINAL.said; }; } > /dev/null 2>&1
exit 0
