#!/bin/sh
# Seeds a scratch hub for ChatScrollUITests: one session, scroll-chat, whose made-up claude (chat-scroll-claude.py) already gave a
# long answer in the conversation view. That claude must be the hub's: put a `claude` on the PATH of the hub's login shell that runs
# chat-scroll-claude.py for stream-json and stays open otherwise.
#
#   KTRLR_APP_HOME=<scratch>/app KTRLR_HC_SESSION=<scratch core session> sh chat-scroll-hub.sh <scratch folder> [ktrl]
#
# It refuses to run without a scratch KTRLR_APP_HOME, so it never seeds your own hub.
set -eu
root=$1
ktrl=${2:-ktrl}
[ -n "${KTRLR_APP_HOME:-}" ] && [ -n "${KTRLR_HC_SESSION:-}" ] || { echo "chat-scroll-hub: set KTRLR_APP_HOME and KTRLR_HC_SESSION to scratch values" >&2; exit 2; }

mkdir -p "$root/work/scroll-chat"
"$ktrl" session create scroll-chat --path "$root/work/scroll-chat" --agent claude --wait >/dev/null
"$ktrl" conversation switch scroll-chat conversation --force >/dev/null
"$ktrl" conversation send scroll-chat "Show me the history" >/dev/null
