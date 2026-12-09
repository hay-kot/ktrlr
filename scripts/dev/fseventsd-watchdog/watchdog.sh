#!/bin/sh
# Restarts fseventsd once its memory passes FSEVENTSD_LIMIT_MB (default 4096).
# fseventsd keeps memory for every file created on the volume and never frees
# it (Apple forum thread 849819, FB25090184); builds and tests grow it by
# gigabytes a day. launchd starts it again at once. See README.md.
set -u

limit_mb="${FSEVENTSD_LIMIT_MB:-4096}"

log() {
  printf '%s fseventsd-watchdog: %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$1"
}

# top's MEM is resident plus compressed memory, the number Activity Monitor
# shows. ps's RSS alone drops whenever macOS compresses the pages.
to_mb() {
  case "$1" in
    *G) echo $(( ${1%G} * 1024 )) ;;
    *M) echo "${1%M}" ;;
    *K) echo $(( ${1%K} / 1024 )) ;;
    *B) echo 0 ;;
    *[!0-9]* | '') echo "" ;;
    *) echo $(( $1 / 1048576 )) ;;
  esac
}

case "$limit_mb" in
  '' | *[!0-9]*)
    log "FSEVENTSD_LIMIT_MB is not a number of megabytes: '$limit_mb'"
    exit 2
    ;;
esac

pid="$(pgrep -x fseventsd | head -n 1)"
if [ -z "$pid" ]; then
  log "fseventsd is not running"
  exit 0
fi

footprint_mb="$(to_mb "$(top -l 1 -pid "$pid" -stats mem | tail -n 1 | tr -d ' +-')")"
rss_kb="$(ps -o rss= -p "$pid" | tr -d ' ')"
rss_mb=$(( ${rss_kb:-0} / 1024 ))
used_mb="${footprint_mb:-0}"
[ "$rss_mb" -gt "$used_mb" ] && used_mb="$rss_mb"

if [ "$used_mb" -le "$limit_mb" ]; then
  exit 0
fi
log "fseventsd (pid $pid) uses ${used_mb} MB (limit ${limit_mb} MB); restarting it"
killall fseventsd
