#!/bin/sh
# Seeds a scratch hub for ChatUITests: a session with a transcript and a shell, one whose claude asks to run a command, one whose claude
# works until it is stopped, and one with only a terminal. Their claude is the made-up chat-claude.py, which must be the hub's: put a
# `claude` on the PATH of the hub's login shell that runs chat-claude.py for stream-json and stays open otherwise.
#
#   KTRLR_APP_HOME=<scratch>/app KTRLR_HC_SESSION=<scratch core session> sh chat-hub.sh <scratch folder> [ktrl]
#
# It refuses to run without a scratch KTRLR_APP_HOME, so it never seeds your own hub.
set -eu
root=$1
ktrl=${2:-ktrl}
[ -n "${KTRLR_APP_HOME:-}" ] && [ -n "${KTRLR_HC_SESSION:-}" ] || { echo "chat-hub: set KTRLR_APP_HOME and KTRLR_HC_SESSION to scratch values" >&2; exit 2; }

chat() {
  mkdir -p "$root/work/$1"
  "$ktrl" session create "$2" --path "$root/work/$1" --agent claude --wait >/dev/null
  "$ktrl" conversation switch "$2" conversation --force >/dev/null
  "$ktrl" conversation send "$2" "$3" >/dev/null
}

chat recipes "Pantry search by ingredient alias" 'Make pantry search find an ingredient by any alias, so "scallion" finds green onion.'
"$ktrl" session open "Pantry search by ingredient alias" shell --argv sh >/dev/null
chat exports "Move grocery list export" "Please clean up the old build."
chat planner "Weekly plan sync" "Please check everything."
mkdir -p "$root/work/photos"
"$ktrl" session create "Fix flaky photo upload test" --path "$root/work/photos" --no-agent --wait >/dev/null
