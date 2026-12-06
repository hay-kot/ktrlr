//! Who asked for desktop notifications, and for which events. Pure, so the
//! window only gathers the stored flags.

use crate::model::Alert;
use serde_json::Value;

/// Where a daemon session keeps its flag: a client prop, so it follows the
/// session to every machine.
pub const SESSION_PROP: &str = "ktrlr.notify";

/// Shared state for a plain space (no daemon session): space id -> true.
pub const SESSION_FLAGS: &str = "session.notify";

/// Shared state for one agent: terminal address -> true.
pub const AGENT_FLAGS: &str = "agent.notify";

/// A daemon session answers from its props alone; a plain space from the shared flags.
pub fn session_opted_in(daemon_props: Option<&Value>, shared_flags: Option<&Value>, id: &str) -> bool {
    match daemon_props {
        Some(props) => props[SESSION_PROP] == true,
        None => shared_flags.is_some_and(|f| f[id] == true),
    }
}

pub fn agent_opted_in(agent_flags: Option<&Value>, address: &str, session_opted_in: bool) -> bool {
    session_opted_in || agent_flags.is_some_and(|f| f[address] == true)
}

/// `notify_on` names the events ("blocked", "done"); unknown names match nothing.
pub fn event_wanted(alert: Alert, notify_on: &[String]) -> bool {
    let name = match alert {
        Alert::Blocked => "blocked",
        Alert::Done | Alert::Exited => "done",
    };
    notify_on.iter().any(|n| n == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_agent_is_opted_in_by_its_own_flag() {
        let flags = json!({ "t1": true, "t2": false });
        assert!(agent_opted_in(Some(&flags), "t1", false));
        assert!(!agent_opted_in(Some(&flags), "t2", false));
        assert!(!agent_opted_in(Some(&flags), "t3", false));
        assert!(!agent_opted_in(None, "t1", false));
    }

    #[test]
    fn a_session_flag_covers_its_agents() {
        assert!(agent_opted_in(None, "t1", true));
    }

    #[test]
    fn a_daemon_session_answers_from_its_props() {
        let props = json!({ "props": {} });
        let on = json!({ SESSION_PROP: true });
        let shared = json!({ "s1": true });
        assert!(session_opted_in(Some(&on), None, "s1"));
        assert!(!session_opted_in(Some(&props), Some(&shared), "s1"), "a daemon session ignores the shared flag");
    }

    #[test]
    fn a_plain_space_answers_from_shared_flags() {
        let shared = json!({ "s1": true });
        assert!(session_opted_in(None, Some(&shared), "s1"));
        assert!(!session_opted_in(None, Some(&shared), "s2"));
        assert!(!session_opted_in(None, None, "s1"));
    }

    #[test]
    fn notify_on_filters_events() {
        let both = vec!["blocked".to_owned(), "done".to_owned()];
        let blocked = vec!["blocked".to_owned()];
        assert!(event_wanted(Alert::Blocked, &both) && event_wanted(Alert::Done, &both));
        assert!(event_wanted(Alert::Blocked, &blocked) && !event_wanted(Alert::Done, &blocked));
        assert!(!event_wanted(Alert::Blocked, &[]));
        assert!(!event_wanted(Alert::Done, &["bogus".to_owned()]));
    }
}
