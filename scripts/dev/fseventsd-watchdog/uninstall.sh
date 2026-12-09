#!/bin/sh
# Removes the fseventsd watchdog. Run with sudo:
#   sudo scripts/dev/fseventsd-watchdog/uninstall.sh
set -eu

label="dev.ktrlr.fseventsd-watchdog"
if [ "$(id -u)" -ne 0 ]; then
  echo "uninstall.sh: run it with sudo" >&2
  exit 1
fi
launchctl bootout "system/$label" 2>/dev/null || true
rm -f "/Library/LaunchDaemons/$label.plist" /usr/local/libexec/ktrlr/fseventsd-watchdog.sh
rmdir /usr/local/libexec/ktrlr 2>/dev/null || true
echo "removed; the log stays at /var/log/ktrlr-fseventsd-watchdog.log"
