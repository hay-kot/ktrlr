//! The herdr-core sessions that tests start: each test has its own, and it ends with the test, however the test ends.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Shell functions that end a core session: `core_is_gone <hc> <session> <state folder>` stops what it finds and is true once
/// it finds nothing.
///
/// A stop alone is not enough: an `hc` whose daemon is gone still finishes the start it is in, and one that waits for its
/// turn to start does so next. Core holds `start.lock` for the length of a start, so nothing is removed while that is taken
/// or right after, when the next in line may take it.
#[cfg(unix)]
pub(crate) const CORE_IS_GONE: &str = r#"
starting() {
  [ -e "$1" ] || return 1
  if command -v lockf >/dev/null; then ! lockf -kst 0 "$1" true; else ! flock -n "$1" true; fi
}
nothing_runs() {
  starting "$3/start.lock" && return 1
  case $(HC_SESSION=$2 "$1" server stop </dev/null 2>&1) in
    *'"stopped":false'*|*'no core running'*) return 0 ;;
  esac
  return 1
}
core_is_gone() {
  nothing_runs "$@" && sleep 0.3 && nothing_runs "$@" || return 1
  [ -e "$3" ] || return 0
  rm -rf "$3"
  return 1
}
"#;

/// The folder where herdr-core keeps the state of core session `name`: `$XDG_STATE_HOME/herdr-core/<name>`, else
/// `~/.local/state/herdr-core/<name>`. None on Windows, where core keeps it elsewhere, and without a home.
pub fn core_state_dir(name: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let state = std::env::var_os("XDG_STATE_HOME").filter(|dir| !dir.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("herdr-core").join(name))
}

/// Refuses the names the app and other clients use, so a slip cannot delete a real session's state.
fn assert_own(name: &str) {
    assert!(
        !name.is_empty() && !name.contains(['/', '\\']) && !name.contains(char::is_whitespace) && !name.starts_with('.') && !["ktrlr", "ktrlr-dev", "default"].contains(&name),
        "{name:?} is not a test's own core session"
    );
}

/// Stops core session `name` of `hc`, also one that is still starting, and removes its state folder. Core keeps a folder per
/// session and never removes one, so a test that starts a session of its own calls this when it ends; otherwise every run
/// leaves folders behind (6,141 of them by 2026-12-12). Stop the daemon that uses the session first: it would start it again.
pub fn end_core_session(hc: &Path, name: &str) {
    assert_own(name);
    #[cfg(unix)]
    if let Some(dir) = core_state_dir(name) {
        let script = format!("{CORE_IS_GONE}\nlooks=0\nuntil core_is_gone \"$@\" || [ \"$looks\" -ge 200 ]; do looks=$((looks + 1)); sleep 0.1; done");
        let _ = spawn::output(Command::new("/bin/sh").args(["-c", &script, "end-core"]).arg(hc).arg(name).arg(dir).stdin(Stdio::null()));
        return;
    }
    let _ = spawn::output(Command::new(hc).args(["server", "stop"]).env("HC_SESSION", name).stdin(Stdio::null()));
}

/// A test's own core session. It ends when this drops, also when the test panics, and on Unix also when the test process is killed.
pub struct CoreSession {
    pub hc: PathBuf,
    pub name: String,
}

impl CoreSession {
    pub fn new(hc: PathBuf, name: String) -> Self {
        assert_own(&name);
        #[cfg(unix)]
        crate::scratch::end_core_with_process(&hc, &name);
        CoreSession { hc, name }
    }
}

impl Drop for CoreSession {
    fn drop(&mut self) {
        end_core_session(&self.hc, &self.name);
    }
}
