#!/bin/sh
# Seeds a scratch hub for QuestionUITests: four sessions whose terminal "claude" runs the made-up
# question-claude.py: ask-one, ask-tall, ask-several and ask-again.
# The tests write <scratch folder>/<session>/release to let its report follow the answer. Run it again before each run of the tests,
# with a new scratch folder: a release file from the last run would end the wait.
#
#   KTRLR_APP_HOME=<scratch>/app KTRLR_HC_SESSION=<scratch core session> sh question-hub.sh <scratch folder> [ktrl]
#
# It refuses to run without a scratch KTRLR_APP_HOME, so it never seeds your own hub.
set -eu
root=$1
ktrl=${2:-ktrl}
here=$(cd "$(dirname "$0")" && pwd)
[ -n "${KTRLR_APP_HOME:-}" ] && [ -n "${KTRLR_HC_SESSION:-}" ] || { echo "question-hub: set KTRLR_APP_HOME and KTRLR_HC_SESSION to scratch values" >&2; exit 2; }

for kind in one tall several again; do
  [ ! -e "$root/ask-$kind" ] || { echo "question-hub: $root/ask-$kind is there already, give a new scratch folder" >&2; exit 2; }
  "$ktrl" session recycle "ask-$kind" --force >/dev/null 2>&1 || true
  mkdir -p "$root/ask-$kind"
  "$ktrl" session create "ask-$kind" --path "$root/ask-$kind" --no-agent --wait >/dev/null
  "$ktrl" session open "ask-$kind" claude --argv python3 --argv "$here/question-claude.py" --argv "$kind" --argv "$root/ask-$kind" >/dev/null
done
