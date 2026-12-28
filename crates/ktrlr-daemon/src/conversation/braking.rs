//! Whether the agent asks the host before it changes anything right now. While it does, an Editor's message goes straight to it with no
//! warning: what the agent may do on a guest's word stays what the host's approval would allow. In every other state an Editor's message
//! goes straight only after a person at the host said yes for the share (`Hosted::editor_yes`, Hayden in #430); until then it waits as a
//! card for the host, exactly as a Participant's does.

use super::codex_host::{Approval, HostCheck};
use super::{Agent, ConvKey, agent_rows};
use crate::State;

/// What the brake reads. Collected under the state lock; the verdicts it reads were computed off it.
pub(super) struct Facts<'a> {
    pub(super) program: &'a str,
    pub(super) running: bool,
    /// The mode the host chose (the agent row's mode, which a mode switch writes at once).
    pub(super) chosen: Option<&'a str>,
    /// The mode the agent confirmed. It moves only when the agent says so, so it lags a switch.
    pub(super) reported: Option<&'a str>,
    pub(super) approval: Option<&'a Approval>,
    pub(super) host: Option<&'a HostCheck>,
    /// A mode's name as the host reads it.
    pub(super) label: &'a dyn Fn(&str) -> String,
}

/// Why the agent does not ask before it changes anything right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unasked {
    /// Plain words that name the agent and its mode where one is chosen: the host reads them after "approval on: " and in the question
    /// before the yes.
    pub(crate) why: String,
    /// The agent runs, and its mode or its settings do not ask. False while it starts, confirms a switch or is still being checked, which
    /// passes by itself: the app asks the host for the yes only when this is true.
    pub(crate) settled: bool,
}

/// `Ok` while the agent asks before it changes anything. `Err` holds why it does not.
#[cfg(test)]
pub(super) fn decide(facts: &Facts) -> Result<(), String> {
    verdict(facts).map_err(|unasked| unasked.why)
}

fn verdict(facts: &Facts) -> Result<(), Unasked> {
    let program = facts.program;
    let passing = |why: String| Unasked { why, settled: false };
    let settled = |why: String| Unasked { why, settled: true };
    if !facts.running {
        return Err(passing(format!("{program} is not running")));
    }
    let asks = |mode: Option<&str>| mode.is_some_and(|mode| crate::share::asks_before_changes(program, mode));
    let Some(chosen) = facts.chosen.filter(|mode| asks(Some(mode))) else {
        return Err(settled(match facts.chosen {
            Some(mode) => format!("{program} is in {}", (facts.label)(mode)),
            None => format!("{program} has no mode chosen"),
        }));
    };
    if !asks(facts.reported) {
        return Err(passing(format!("{program} has not confirmed {} yet", (facts.label)(chosen))));
    }
    if program != "codex" {
        return Ok(());
    }
    match facts.approval {
        None => return Err(passing("codex has not reported its settings yet".to_owned())),
        Some(approval) if !approval.is_locked_to_the_host() => return Err(settled("codex reports a network or a reviewer other than you".to_owned())),
        Some(_) => {}
    }
    match facts.host {
        None => Err(passing("codex has not been checked yet".to_owned())),
        Some(check) => check.clone().map_err(settled),
    }
}

/// `decide` for conversation `key` as it stands: whether an Editor's message may skip the host's approval right now. The host chose a mode in
/// which the agent asks, the agent confirmed it, and for codex the host's own settings keep it asking. Both modes are read because either alone
/// leaves a window: the confirmed one lags a switch, and the chosen one can be wrong when the agent moves itself. A conversation that is gone does not hold.
pub(crate) fn brake(state: &State, key: &ConvKey) -> Result<(), String> {
    brake_why(state, key).map_err(|unasked| unasked.why)
}

/// `brake`, with whether the reason is settled (`Unasked::settled`).
pub(crate) fn brake_why(state: &State, key: &ConvKey) -> Result<(), Unasked> {
    let gone = || Unasked { why: "the agent is not running".to_owned(), settled: false };
    let Some(conversation) = state.conversations.by_key.get(key) else { return Err(gone()) };
    let Some(agent) = conversation.agent else { return Err(gone()) };
    let chosen = agent_rows::row(state, &key.session, &key.agent).ok().and_then(|row| row.mode);
    let label = |mode: &str| mode_label(agent, mode);
    verdict(&Facts {
        program: agent.as_str(),
        running: conversation.process.is_some(),
        chosen: chosen.as_deref(),
        reported: conversation.reported_mode.as_deref(),
        approval: conversation.approval.as_ref(),
        host: conversation.host_check.as_ref(),
        label: &label,
    })
}

fn mode_label(agent: Agent, mode: &str) -> String {
    agent.adapter().mode_info().into_iter().find(|info| info.value == mode).map_or_else(|| mode.to_owned(), |info| info.label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_or_settings_that_do_not_ask_are_settled_and_a_start_or_a_check_is_not() {
        let label = |mode: &str| mode.to_owned();
        let facts = |program, running, chosen, reported| Facts { program, running, chosen, reported, approval: None, host: None, label: &label };
        assert!(!verdict(&facts("claude", false, Some("plan"), Some("plan"))).unwrap_err().settled, "not running");
        assert!(verdict(&facts("claude", true, Some("default"), Some("default"))).unwrap_err().settled, "a mode that does not ask");
        assert!(verdict(&facts("claude", true, None, None)).unwrap_err().settled, "no mode chosen");
        assert!(!verdict(&facts("codex", true, Some("read-only"), Some("auto"))).unwrap_err().settled, "a switch not confirmed yet");
        assert!(!verdict(&facts("codex", true, Some("read-only"), Some("read-only"))).unwrap_err().settled, "codex settings not reported yet");
        let locked = Approval::of_reply(&serde_json::json!({"approvalPolicy": "on-request", "sandbox": {"type": "readOnly", "networkAccess": false}, "approvalsReviewer": "user"}));
        let unchecked = Facts { approval: Some(&locked), ..facts("codex", true, Some("read-only"), Some("read-only")) };
        assert!(!verdict(&unchecked).unwrap_err().settled, "codex not checked yet");
        let failed: HostCheck = Err("codex has an MCP server".to_owned());
        assert!(verdict(&Facts { host: Some(&failed), ..unchecked }).unwrap_err().settled, "a host check that failed");
    }

    fn label(mode: &str) -> String {
        match mode {
            "read-only" => "Read only".to_owned(),
            other => other.to_owned(),
        }
    }

    fn locked() -> Approval {
        Approval::of_reply(&serde_json::json!({"approvalPolicy": "on-request", "sandbox": {"type": "readOnly", "networkAccess": false}, "approvalsReviewer": "user"}))
    }

    fn codex<'a>(chosen: Option<&'a str>, reported: Option<&'a str>, approval: Option<&'a Approval>, host: Option<&'a HostCheck>) -> Facts<'a> {
        Facts { program: "codex", running: true, chosen, reported, approval, host, label: &label }
    }

    #[test]
    fn codex_in_read_only_with_a_clean_host_holds() {
        let (approval, host) = (locked(), Ok(()));
        assert_eq!(decide(&codex(Some("read-only"), Some("read-only"), Some(&approval), Some(&host))), Ok(()));
    }

    #[test]
    fn an_editors_message_waits_outside_codex_read_only() {
        let (approval, host) = (locked(), Ok(()));
        for mode in ["auto", "full-access"] {
            let why = decide(&codex(Some(mode), Some(mode), Some(&approval), Some(&host))).unwrap_err();
            assert_eq!(why, format!("codex is in {mode}"));
        }
        assert!(decide(&codex(None, None, Some(&approval), Some(&host))).is_err(), "no chosen mode is no brake");
    }

    #[test]
    fn claude_asks_in_no_mode_and_the_reason_names_it_and_its_mode() {
        for mode in ["default", "plan", "acceptEdits", "auto", "dontAsk", "bypassPermissions", "manual"] {
            let facts = Facts { program: "claude", running: true, chosen: Some(mode), reported: Some(mode), approval: None, host: None, label: &label };
            assert_eq!(decide(&facts), Err(format!("claude is in {mode}")), "{mode}");
        }
        let facts = Facts { program: "claude", running: true, chosen: None, reported: None, approval: None, host: None, label: &label };
        assert_eq!(decide(&facts), Err("claude has no mode chosen".to_owned()));
    }

    #[test]
    fn an_editors_message_waits_between_a_switch_and_the_agents_confirmation() {
        let (approval, host) = (locked(), Ok(()));
        // The host switched away from read-only and the agent has not said so: the chosen mode already fails.
        assert!(decide(&codex(Some("full-access"), Some("read-only"), Some(&approval), Some(&host))).is_err());
        // The host switched to read-only and the agent still reports the old mode: the reported mode fails.
        let why = decide(&codex(Some("read-only"), Some("auto"), Some(&approval), Some(&host))).unwrap_err();
        assert_eq!(why, "codex has not confirmed Read only yet");
        assert!(decide(&codex(Some("read-only"), None, Some(&approval), Some(&host))).is_err(), "an agent that never confirmed does not hold");
    }

    #[test]
    fn a_failed_host_check_an_unchecked_host_and_unreported_settings_keep_send_off() {
        let (approval, ok) = (locked(), Ok(()));
        let failed: HostCheck = Err("codex has rules that run commands unasked".to_owned());
        assert_eq!(decide(&codex(Some("read-only"), Some("read-only"), Some(&approval), Some(&failed))), Err("codex has rules that run commands unasked".to_owned()));
        assert!(decide(&codex(Some("read-only"), Some("read-only"), Some(&approval), None)).is_err(), "no verdict yet is not held");
        assert!(decide(&codex(Some("read-only"), Some("read-only"), None, Some(&ok))).is_err(), "codex has not reported its settings");
        let open = Approval::of_reply(&serde_json::json!({"approvalPolicy": "on-request", "sandbox": {"type": "readOnly", "networkAccess": true}, "approvalsReviewer": "user"}));
        assert!(decide(&codex(Some("read-only"), Some("read-only"), Some(&open), Some(&ok))).is_err(), "a sandbox with the network open is not read only");
        let auto_reviewed = Approval::of_reply(&serde_json::json!({"approvalPolicy": "on-request", "sandbox": {"type": "readOnly", "networkAccess": false}, "approvalsReviewer": "auto_review"}));
        assert!(decide(&codex(Some("read-only"), Some("read-only"), Some(&auto_reviewed), Some(&ok))).is_err(), "a reviewer other than the person");
    }

    #[test]
    fn every_mode_that_asks_steers_natively() {
        use crate::conversation::adapter::Fold;
        use ktrlr_ops::agent::conversation::Steer;
        let asking: Vec<(&str, String)> = [Agent::Claude, Agent::Codex, Agent::Pi]
            .into_iter()
            .flat_map(|agent| agent.adapter().mode_info().into_iter().map(move |info| (agent.as_str(), info.value)))
            .filter(|(program, mode)| crate::share::asks_before_changes(program, mode))
            .collect();
        assert!(!asking.is_empty(), "the table names modes the drivers list: a renamed mode would silently turn the brake off");
        for (program, mode) in asking {
            let fold: Box<dyn Fold> = match program {
                "codex" => Box::new(crate::conversation::codex::Fold::new(None, "/w", "codex")),
                other => panic!("{other} {mode} asks before changes: pin here that it steers natively, so an approved message is written at once and never queued"),
            };
            assert_eq!(fold.steer(), Steer::Native, "{program} {mode}");
        }
    }

    #[test]
    fn an_agent_that_is_not_running_does_not_hold() {
        let (approval, host) = (locked(), Ok(()));
        let mut facts = codex(Some("read-only"), Some("read-only"), Some(&approval), Some(&host));
        facts.running = false;
        assert_eq!(decide(&facts), Err("codex is not running".to_owned()));
    }
}
