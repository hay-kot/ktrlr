#!/bin/sh
# Installs the fseventsd watchdog as a LaunchDaemon. Run with sudo:
#   sudo scripts/dev/fseventsd-watchdog/install.sh [limit-mb]
# Run it again to change the limit or pick up a new watchdog.sh.
set -eu

label="dev.ktrlr.fseventsd-watchdog"
here="$(cd "$(dirname "$0")" && pwd)"
limit_mb="${1:-4096}"
bin_dir="/usr/local/libexec/ktrlr"
plist="/Library/LaunchDaemons/$label.plist"

case "$limit_mb" in
  '' | *[!0-9]*)
    echo "install.sh: the limit is a number of megabytes, not '$limit_mb'" >&2
    exit 2
    ;;
esac
if [ "$(id -u)" -ne 0 ]; then
  echo "install.sh: run it with sudo" >&2
  exit 1
fi

# The job runs as root, so it runs a root-owned copy: a script in a checkout
# can be edited by anything that runs as the user.
install -d -o root -g wheel -m 755 "$bin_dir"
install -o root -g wheel -m 755 "$here/watchdog.sh" "$bin_dir/fseventsd-watchdog.sh"
sed "s/__LIMIT_MB__/$limit_mb/" "$here/$label.plist" > "$plist.new"
chown root:wheel "$plist.new"
chmod 644 "$plist.new"
mv "$plist.new" "$plist"

launchctl bootout "system/$label" 2>/dev/null || true
launchctl bootstrap system "$plist"
echo "installed: restarts fseventsd past $limit_mb MB, checked every 5 minutes"
echo "log: /var/log/ktrlr-fseventsd-watchdog.log"
