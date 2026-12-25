{ umask 077; PATH=/usr/bin:/bin; d=/dev/shm/triple-c-reports; f=$d/.TERMINAL.$$; mkdir -p $d; n=LENGTH; [ -e $d/off ] && n=0
timeout 1 jq -c --argjson n $n 'def text(n): if type == "string" then .[0:n] else null end;
{v: 1, event: .hook_event_name, at: (now * 1000 | floor), kind: (.error | text(40)),
message: (if .hook_event_name == "Stop" then .last_assistant_message | text($n) else null end)}' > $f &&
mv -fT $f $d/TERMINAL || rm -f $f $d/TERMINAL; } > /dev/null 2>&1
exit 0
