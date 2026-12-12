# Helpers for scenes/*: sourced, not run. take gives APP, KTRL and DEMO_ROOT.
: "${APP:?run scenes through scripts/demo/take}" "${KTRL:?}" "${DEMO_ROOT:?}"
repos=$DEMO_ROOT/repos
transcripts=$(cd "$(dirname "${BASH_SOURCE[0]}")/../transcripts" && pwd)

session_id() { "$KTRL" session list | jq -r --arg n "$1" '.sessions[] | select(.name == $n) | .id'; }
task_id() { "$KTRL" task list | jq -r --arg t "$1" '[.. | objects | select(.title? == $t) | .id][0] // empty'; }

# A fake agent session (see seed): fake_session <name> <repo> <claude|codex|pi> <7501 app> <final state> <transcript>.
fake_session() {
  local cmd
  cmd=$(printf '%q %q %q %q' "$DEMO_ROOT/bin/$3" "$4" "$5" "$transcripts/$6.txt")
  "$KTRL" session create --input - --wait >/dev/null <<JSON
[{"name":"$1","path":"$repos/$2","agent":"$cmd"}]
JSON
}

# Starts the seeded agents and waits until their transcripts end.
finish_agents() {
  touch "$DEMO_ROOT/go"
  sleep "${1:-12}"
}

# Shows a session's agent tab, as run's show does.
show_agent() {
  local id space tab
  id=$(session_id "$1")
  for _ in $(seq 50); do "$APP" do space.select "{\"id\":\"$id\"}" >/dev/null 2>&1 && break; sleep 0.2; done
  space=${id##*/}
  for _ in $(seq 50); do
    tab=$("$APP" ls | jq -r --arg s "$space" '.spaces[] | select(.id == $s) | .tabs[] | select(.id | endswith(":shell") | not) | .id' | head -1)
    [[ -n $tab ]] && "$APP" do tab.select "{\"id\":\"$tab\"}" >/dev/null 2>&1 && return 0
    sleep 0.2
  done
  echo "the window never showed session $1" >&2
  return 1
}

# Status toasts close by themselves after a few seconds.
quiet() {
  for _ in $(seq 60); do [[ $("$APP" status) == *'"toast"'* ]] || return 0; sleep 0.5; done
}
