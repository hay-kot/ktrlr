//! The window's machine scope (t-ot2x2ch6, `.hive/design-docs/2026-12-10-machine-selector.html`): All machines, or one
//! machine whose items alone every view lists. It is view state, kept in shared.json under `machine.scope` as
//! `{ "machine": <name or null>, "last": <name or null> }`, so it survives a restart and mods read it with `shared()`.
//! `last` is the one machine picked before, for the toggle between All machines and it.

use serde_json::{Value, json};

pub const KEY: &str = "machine.scope";

/// The machine scope: None lists every machine. `local` is this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope(pub Option<String>);

impl Scope {
    /// Whether an item on `machine` (None: this computer) is listed.
    pub fn shows(&self, machine: Option<&str>) -> bool {
        self.0.as_deref().is_none_or(|scoped| scoped.eq_ignore_ascii_case(machine.unwrap_or(crate::daemon::LOCAL_MACHINE)))
    }
}

fn row_machine(row: &Value) -> &str {
    row["machine"].as_str().filter(|m| !m.is_empty()).unwrap_or(crate::daemon::LOCAL_MACHINE)
}

/// Whether a notification row may toast, sound or reach the desktop: one from another machine does only when it
/// needs the person or reports an error (t-ot2x2ch6).
pub fn speaks(row: &Value) -> bool {
    get().shows(Some(row_machine(row))) || matches!(row["level"].as_str(), Some("needs" | "error"))
}

/// Whether the bell counts and lists a notification row: one from another machine only when it needs the person.
pub fn bell_lists(row: &Value) -> bool {
    get().shows(Some(row_machine(row))) || row["level"] == "needs"
}

/// Where a new session, chat, task, workflow, inbox or schedule starts when nothing else says: the scoped machine,
/// else this computer.
pub fn default_machine() -> String {
    get().0.unwrap_or_else(|| crate::daemon::LOCAL_MACHINE.to_owned())
}

/// Whether the window lists one machine: lists then drop their machine labels, since every row is on it.
pub fn one_machine() -> bool {
    get().0.is_some()
}

/// The connection strip's line for the scoped machine while the daemon's link to it is down. None for every machine,
/// for this computer, and while it answers.
pub fn unreachable_line() -> Option<String> {
    let machine = get().0.filter(|m| m != crate::daemon::LOCAL_MACHINE)?;
    crate::daemon::with_machines(|m| {
        m.items
            .get(&machine)
            .filter(|r| r["link"] != "connected")
            .map(|r| crate::ui::connection_strip::line(crate::new_session::machine_label(&machine), r["error"].as_str().or(r["link"].as_str()).unwrap_or("offline")))
    })
}

fn stored() -> Value {
    crate::mods::shared(KEY).unwrap_or(Value::Null)
}

fn named(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().filter(|m| !m.is_empty()).map(str::to_owned)
}

/// The scope as saved.
pub fn get() -> Scope {
    Scope(named(&stored(), "machine"))
}

/// The one machine picked last, even while every machine is listed.
pub fn last() -> Option<String> {
    named(&stored(), "last")
}

/// Sets the scope; `last` follows every one-machine pick.
pub fn set(machine: Option<&str>) {
    let machine = machine.filter(|m| !m.is_empty());
    let last = machine.map(str::to_owned).or_else(last);
    let value = json!({ "machine": machine, "last": last });
    if stored() != value {
        crate::mods::set_shared(KEY.into(), value);
    }
}

/// A scope or `last` naming a machine the daemon no longer links to goes back to All machines. `linked` is None
/// until the daemon's machine list has loaded, so a start never drops the scope before the list arrives.
pub fn forget_removed(linked: Option<&[String]>) {
    let Some(linked) = linked else { return };
    let gone = |m: &Option<String>| m.as_deref().is_some_and(|m| m != crate::daemon::LOCAL_MACHINE && !linked.iter().any(|l| l == m));
    let value = stored();
    let (machine, last) = (named(&value, "machine"), named(&value, "last"));
    if gone(&machine) || gone(&last) {
        let keep = |m: Option<String>| if gone(&m) { None } else { m };
        crate::mods::set_shared(KEY.into(), json!({ "machine": keep(machine), "last": keep(last) }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_machine_or_one_machine_case_blind_and_local_for_none() {
        assert!(Scope(None).shows(Some("box")) && Scope(None).shows(None));
        let boxed = Scope(Some("box".into()));
        assert!(boxed.shows(Some("Box")) && !boxed.shows(Some("lab")) && !boxed.shows(None));
        assert!(Scope(Some("local".into())).shows(None));
    }

    #[test]
    fn other_machines_speak_only_when_they_need_you_or_fail() {
        let row = |machine: &str, level: &str| json!({ "machine": machine, "level": level });
        set(Some("box"));
        assert!(speaks(&row("box", "info")) && bell_lists(&row("box", "info")));
        assert!(!speaks(&row("local", "info")) && !bell_lists(&row("local", "info")));
        assert!(speaks(&row("local", "needs")) && bell_lists(&row("local", "needs")));
        assert!(speaks(&row("local", "error")) && !bell_lists(&row("local", "error")), "an error toasts but the bell counts only needs-you");
        assert!(!speaks(&json!({ "level": "info" })), "a row with no machine is this computer's");
        set(None);
        assert!(speaks(&row("local", "info")) && bell_lists(&row("vps", "info")));
    }

    #[test]
    fn a_pick_is_remembered_as_last_and_a_removed_machine_falls_back_to_every_machine() {
        set(Some("box"));
        assert_eq!(get(), Scope(Some("box".into())));
        set(None);
        assert_eq!(get(), Scope(None));
        assert_eq!(last().as_deref(), Some("box"), "All machines keeps the last one for the toggle");
        set(Some("box"));
        forget_removed(None);
        assert_eq!(get().0.as_deref(), Some("box"), "no machine list yet: keep it");
        forget_removed(Some(&["box".into()]));
        assert_eq!(get().0.as_deref(), Some("box"));
        forget_removed(Some(&[]));
        assert_eq!((get(), last()), (Scope(None), None), "box was removed");
        set(Some("local"));
        forget_removed(Some(&[]));
        assert_eq!(get().0.as_deref(), Some("local"), "this computer is never removed");
    }
}
