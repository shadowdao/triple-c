# Run by the live test of updates, as root in the workspace and in the VM: from here on there
# is an update of a package that nobody else has. It takes a while to install, and wants a
# restart. The template may have others too, or none.
# shellcheck shell=bash
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C DEBIAN_FRONTEND=noninteractive
name=triple-c-live to=/var/lib/triple-c-live
mkdir -p $to
chmod 755 $to
cd $to
: > installed
for version in 1 2; do
  from=$(mktemp -d)
  chmod 755 "$from"
  mkdir "$from/DEBIAN"
  printf '%s\n' "Package: $name" "Version: $version" 'Architecture: all' \
    'Maintainer: nobody' 'Description: is updated by a test' > "$from/DEBIAN/control"
  # shellcheck disable=SC2016
  printf '%s\n' '#!/bin/sh' '[ "$2" = 1 ] || exit 0' 'sleep 20' "echo once >> $to/installed" \
    'touch /run/reboot-required' > "$from/DEBIAN/postinst"
  chmod 755 "$from/DEBIAN/postinst"
  dpkg-deb -b "$from" $version.deb
done
dpkg -i 1.deb
{
  dpkg-deb -f 2.deb
  echo "Filename: ./2.deb"
  echo "Size: $(stat -c %s 2.deb)"
  echo "SHA256: $(sha256sum < 2.deb | cut -d ' ' -f 1)"
} > Packages
printf 'Date: %s\nSHA256:\n %s %s Packages\n' "$(date -u '+%a, %d %b %Y %T UTC')" \
  "$(sha256sum < Packages | cut -d ' ' -f 1)" \
  "$(stat -c %s Packages)" > Release
echo "deb [trusted=yes] copy:$to ./" > /etc/apt/sources.list.d/$name.list
printf '%s\n' '#!/bin/sh' "echo \$(dpkg-query -W -f '\${Version}' $name)-\$(wc -l < $to/installed)" > say
chmod 755 say
