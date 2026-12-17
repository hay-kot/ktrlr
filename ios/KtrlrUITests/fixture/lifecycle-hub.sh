#!/bin/sh
# Seeds a scratch hub for LifecycleUITests: a clean clone (recycles), a clone with a changed file and an unpushed commit (the
# recycle is refused), a plain folder (stops and starts) and one that takes a new agent and terminal, all without an agent.
#
#   KTRLR_APP_HOME=<scratch>/app KTRLR_HC_SESSION=<scratch core session> sh lifecycle-hub.sh <scratch folder> [ktrl]
#
# It refuses to run without a scratch KTRLR_APP_HOME, so it never seeds your own hub.
set -eu
root=$1
ktrl=${2:-ktrl}
[ -n "${KTRLR_APP_HOME:-}" ] && [ -n "${KTRLR_HC_SESSION:-}" ] || { echo "lifecycle-hub: set KTRLR_APP_HOME and KTRLR_HC_SESSION to scratch values" >&2; exit 2; }

git_demo() { git -c user.name=demo -c user.email=demo@example.com -c commit.gpgsign=false "$@"; }

mkdir -p "$root/work/lifecycle-folder" "$root/work/lifecycle-parts" "$root/seed"
git init -q --bare -b main "$root/pantry.git"
git_demo -C "$root/seed" init -q -b main
echo "# pantry" > "$root/seed/README.md"
git_demo -C "$root/seed" add README.md
git_demo -C "$root/seed" commit -q -m "docs: start the pantry"
git_demo -C "$root/seed" push -q "$root/pantry.git" main

# LifecycleUITests starts one agent in each view; claude keeps the default, its terminal.
"$ktrl" agent view pi conversation >/dev/null
"$ktrl" session create lifecycle-folder --path "$root/work/lifecycle-folder" --no-agent --wait >/dev/null
"$ktrl" session create lifecycle-parts --path "$root/work/lifecycle-parts" --no-agent --wait >/dev/null
"$ktrl" session create lifecycle-clean --remote "$root/pantry.git" --no-agent --wait >/dev/null
dirty=$("$ktrl" session create lifecycle-dirty --remote "$root/pantry.git" --no-agent --wait | jq -r '.path // .session.path')
echo "search notes" > "$dirty/notes.md"
echo "more" >> "$dirty/README.md"
git_demo -C "$dirty" commit -q -am "docs: describe the search"
echo "draft" >> "$dirty/README.md"
