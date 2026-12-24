#!/bin/sh
# Says until when each certificate in these files is good, and fails if that is
# less than 30 days away for any of them: see "TLS with two certificates" in
# README.md. A file can have more than one, of which openssl reads only the first.

[ $# -gt 0 ] || exit 2
failed=0
for file; do
    echo "$file:"
    awk '
        BEGIN { check = "openssl x509 -noout -subject -enddate -checkend 2592000" }
        /BEGIN CERTIFICATE/, /END CERTIFICATE/ { print | check }
        /END CERTIFICATE/ { found = 1; if (close(check)) bad = 1 }
        END { exit bad || !found }
    ' "$file" || failed=1
done
exit "$failed"
