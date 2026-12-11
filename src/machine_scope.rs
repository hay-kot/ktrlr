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
