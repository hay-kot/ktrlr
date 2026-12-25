//! A session's lifecycle from the phone: which of Start, Stop, Recycle and Rename a session offers, the call behind each, and what
//! a recycle would lose. A recycle never sends `force`: with work at risk the phone refuses as `ktrl session recycle` does and shows
//! the lists, so nothing on the phone can drop uncommitted or unpushed work.

use crate::hub::Hub;
use crate::model::{HubError, MAY_HAVE_APPLIED, Session, UNANSWERED};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SessionAction {
    Start,
    Stop,
    Recycle,
    Rename,
}

impl SessionAction {
    /// The op the daemon names in a session's `refuses` list.
    fn op(self) -> &'static str {
        match self {
            SessionAction::Start => "session.start",
            SessionAction::Stop => "session.stop",
            SessionAction::Recycle => "session.recycle",
            SessionAction::Rename => "session.update",
        }
    }
}

/// The actions a session offers, in menu order. Only an active or stopped session has any: a creating or failed one answers
/// conflict to all of them. A row from an offline machine's cached copy offers nothing, and neither does an op the session's
/// kind refuses (a chat's Recycle).
#[uniffi::export]
pub fn session_actions(session: &Session) -> Vec<SessionAction> {
    if session.stale {
        return Vec::new();
    }
    let actions: &[SessionAction] = match session.state.as_str() {
        "active" => &[SessionAction::Rename, SessionAction::Stop, SessionAction::Recycle],
        "stopped" => &[SessionAction::Start, SessionAction::Rename, SessionAction::Recycle],
        _ => &[],
    };
    actions.iter().copied().filter(|action| !session.refuses.iter().any(|op| op == action.op())).collect()
}

fn counted(count: usize, what: &str) -> Option<String> {
    (count > 0).then(|| format!("{count} {what}{}", if count == 1 { "" } else { "s" }))
}

/// What a Stop ends and what it keeps. An agent in a terminal counts as an agent.
#[uniffi::export]
pub fn stop_message(session: &Session) -> String {
    let parts = crate::tree::session_parts(session, Vec::new());
    let agents = parts.iter().filter(|part| part.agent.is_some()).count();
    let counts: Vec<String> = [counted(agents, "agent"), counted(parts.len() - agents, "terminal")].into_iter().flatten().collect();
    let ends = match (counts.is_empty(), parts.len()) {
        (true, _) => "What runs in it ends".to_owned(),
        (_, 1) => format!("Its {} ends", counts[0]),
        _ => format!("Its {} end", counts.join(" and ")),
    };
    let cut = if agents > 0 { ", and a turn in progress is cut off" } else { "" };
    let stays = if session.kind == "chat" { "The conversation stays, and Start runs the chat again." } else { "The checkout stays, and Start runs the session again." };
    format!("{ends}{cut}. {stays}")
}

/// What a person reads when an action failed. "Nothing changed" is a promise, so only a refusal makes it: without an answer the action
/// may still have happened, and any other failure says no more than its own words.
#[uniffi::export]
pub fn action_failure(kind: &str, message: &str) -> String {
    let said = message.split(MAY_HAVE_APPLIED).next().unwrap_or_default().trim();
    let mut letters = said.chars();
    let mut said: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
    if !said.ends_with(['.', '!', '?']) {
        said.push('.');
    }
    let refused = matches!(kind, "conflict" | "not_found" | "invalid" | "invalid_params" | "invalid_request" | "unknown_method" | "unsupported");
    match kind {
        UNANSWERED => format!("{said} It may still have happened."),
        _ if refused && !said.to_lowercase().contains("nothing changed") => format!("{said} Nothing changed."),
        _ => said,
    }
}

/// What a person reads when a stop came before the daemon recorded that the session runs: it is refused, and a start on its way goes on.
/// None for any other failure. The session's state is only in the words of the refusal (`wrong_state` in
/// `crates/ktrlr-daemon/src/agent_sessions.rs`).
#[uniffi::export]
pub fn stopped_too_early(kind: &str, message: &str) -> Option<String> {
    let not_running = [" is stopped", " is creating"].iter().any(|state| message.ends_with(state));
    (kind == "conflict" && not_running).then(|| "It is not running yet, or it has already stopped. If it is starting, it goes on: stop it again once it runs.".to_owned())
}

/// What a recycle of the session would lose, as `session.risk` answers it.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct RecycleRisk {
    /// The daemon made the checkout, so a recycle resets or removes it. A folder of the person's own is never touched.
    pub owned: bool,
    pub branch: Option<String>,
    /// `git status --porcelain` lines: changed, staged and untracked files.
    pub dirty: Vec<String>,
    /// `git log --oneline` lines of commits no remote has.
    pub unpushed: Vec<String>,
    /// Why nothing can be at risk, such as a chat having no checkout.
    pub reason: Option<String>,
}

impl RecycleRisk {
    pub fn from_value(value: &Value) -> RecycleRisk {
        let lines = |key: &str| value[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        RecycleRisk {
            owned: value["owned"].as_bool().unwrap_or(true),
            branch: value["branch"].as_str().filter(|b| !b.is_empty()).map(str::to_owned),
            dirty: lines("dirty"),
            unpushed: lines("unpushed"),
            reason: value["reason"].as_str().map(str::to_owned),
        }
    }
}

/// The phone refuses the recycle: the daemon would reset or remove a checkout that holds work no remote has.
#[uniffi::export]
pub fn recycle_refused(risk: &RecycleRisk) -> bool {
    risk.owned && !(risk.dirty.is_empty() && risk.unpushed.is_empty())
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum RecycleOutcome {
    Recycled,
    /// The daemon found work at risk after the check: nothing was changed.
    Refused {
        risk: RecycleRisk,
    },
}

/// The call behind an action. `name` is the new name of a Rename and ignored otherwise.
pub fn action_call(action: SessionAction, session: &str, name: &str) -> (&'static str, Value) {
    match action {
        SessionAction::Rename => (action.op(), json!({"id": session, "name": name})),
        SessionAction::Recycle => (action.op(), json!({"session": session, "force": false})),
        SessionAction::Start | SessionAction::Stop => (action.op(), json!({"session": session})),
    }
}

/// The risk a refused recycle carries in its error detail; None for any other failure.
pub fn refusal(error: &RpcError) -> Option<RecycleRisk> {
    if error.kind() != ErrorKind::Conflict {
        return None;
    }
    error.data.detail.as_ref().map(RecycleRisk::from_value)
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Asks the session's machine what a recycle would lose.
    pub async fn recycle_risk(&self, session: String) -> Result<RecycleRisk, HubError> {
        let client = self.inner().client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        let reply = client.call("session.risk", json!({"session": session})).await?;
        Ok(RecycleRisk::from_value(&reply))
    }

    /// Starts a stopped session or stops an active one. Rename and Recycle have their own calls and fail here with `invalid`.
    pub async fn run_session_action(&self, session: String, action: SessionAction) -> Result<(), HubError> {
        if matches!(action, SessionAction::Rename | SessionAction::Recycle) {
            return Err(HubError::Failed { kind: "invalid".into(), message: format!("{action:?} has its own call") });
        }
        self.call_action(action, &session, "").await?;
        Ok(())
    }

    /// Recycles the session without force. Work at risk comes back as `Refused` with the lists, not as an error.
    pub async fn recycle_session(&self, session: String) -> Result<RecycleOutcome, HubError> {
        match self.call_action(SessionAction::Recycle, &session, "").await {
            Ok(_) => Ok(RecycleOutcome::Recycled),
            Err(error) => match refusal(&error) {
                Some(risk) => Ok(RecycleOutcome::Refused { risk }),
                None => Err(error.into()),
            },
        }
    }

    pub async fn rename_session(&self, session: String, name: String) -> Result<(), HubError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(HubError::Failed { kind: "invalid".into(), message: "a session needs a name".into() });
        }
        self.call_action(SessionAction::Rename, &session, name).await?;
        Ok(())
    }
}

impl Hub {
    async fn call_action(&self, action: SessionAction, session: &str, name: &str) -> Result<Value, RpcError> {
        let client = self.inner().client().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "the hub is not connected"))?;
        let (method, params) = action_call(action, session, name);
        client.call(method, params).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionAction::*;

    fn session(state: &str, kind: &str, refuses: &[&str], stale: bool) -> Session {
        Session { id: "local/s-1".into(), name: "api".into(), state: state.into(), kind: kind.into(), refuses: refuses.iter().map(|s| s.to_string()).collect(), stale, ..Session::default() }
    }

    #[test]
    fn each_state_offers_only_what_the_daemon_accepts() {
        let cases: &[(&str, &str, &[&str], bool, &[SessionAction])] = &[
            ("active", "code", &[], false, &[Rename, Stop, Recycle]),
            ("stopped", "code", &[], false, &[Start, Rename, Recycle]),
            ("creating", "code", &[], false, &[]),
            ("failed", "code", &[], false, &[]),
            ("recycled", "code", &[], false, &[]),
            ("", "code", &[], false, &[]),
            ("active", "chat", &["session.recycle", "session.open:agent", "session.switch"], false, &[Rename, Stop]),
            ("stopped", "chat", &["session.recycle"], false, &[Start, Rename]),
            ("active", "code", &[], true, &[]),
            ("stopped", "code", &[], true, &[]),
        ];
        for (state, kind, refuses, stale, want) in cases {
            assert_eq!(session_actions(&session(state, kind, refuses, *stale)), *want, "{state} {kind} refuses={refuses:?} stale={stale}");
        }
    }

    #[test]
    fn each_action_calls_its_op_and_a_recycle_never_forces() {
        assert_eq!(action_call(Start, "box/s-1", ""), ("session.start", json!({"session": "box/s-1"})));
        assert_eq!(action_call(Stop, "box/s-1", ""), ("session.stop", json!({"session": "box/s-1"})));
        assert_eq!(action_call(Recycle, "box/s-1", ""), ("session.recycle", json!({"session": "box/s-1", "force": false})));
        assert_eq!(action_call(Rename, "box/s-1", "api v2"), ("session.update", json!({"id": "box/s-1", "name": "api v2"})));
    }

    #[test]
    fn a_stop_says_how_much_ends_and_what_stays() {
        let with = |kind: &str, agents: usize, shells: usize| {
            let agents = (0..agents).map(|i| crate::model::SessionAgent { name: format!("a{i}"), state: "running".into(), terminal: Some(format!("a{i}")), ..Default::default() }).collect::<Vec<_>>();
            let addresses = agents.iter().map(|a| a.name.clone()).chain((0..shells).map(|i| format!("t{i}")));
            let terminals = addresses.map(|address| crate::model::SessionTerminal { address, ..Default::default() }).collect();
            Session { agents, terminals, ..session("active", kind, &[], false) }
        };
        let code = "The checkout stays, and Start runs the session again.";
        assert_eq!(stop_message(&with("code", 2, 2)), format!("Its 2 agents and 2 terminals end, and a turn in progress is cut off. {code}"));
        assert_eq!(stop_message(&with("code", 0, 1)), format!("Its 1 terminal ends. {code}"));
        assert_eq!(stop_message(&with("code", 0, 0)), format!("What runs in it ends. {code}"));
        assert_eq!(stop_message(&with("chat", 1, 0)), "Its 1 agent ends, and a turn in progress is cut off. The conversation stays, and Start runs the chat again.");
    }

    #[test]
    fn only_a_refusal_promises_that_nothing_changed() {
        let cases = [
            ("conflict", "session api is not active", "Session api is not active. Nothing changed."),
            ("not_found", "The session is gone.", "The session is gone. Nothing changed."),
            ("unavailable", "box is offline; nothing changed", "Box is offline; nothing changed."),
            ("unavailable", "the hub is not connected", "The hub is not connected."),
            ("internal", "cannot write the record", "Cannot write the record."),
            ("unanswered", "the hub closed the connection", "The hub closed the connection. It may still have happened."),
            ("unanswered", "box did not answer in 10 s; the change may have applied. Retrying with the same op_id is safe", "Box did not answer in 10 s. It may still have happened."),
        ];
        for (kind, message, want) in cases {
            assert_eq!(action_failure(kind, message), want);
        }
    }

    #[test]
    fn a_stop_before_the_session_runs_says_that_the_start_goes_on() {
        let cases = [
            ("conflict", "session s-1 is stopped", true),
            ("conflict", "session box/s-1 is creating", true),
            ("conflict", "session s-1 is recycled", false),
            ("unanswered", "session s-1 is stopped", false),
            ("unavailable", "box is offline; nothing changed", false),
        ];
        for (kind, message, early) in cases {
            assert_eq!(stopped_too_early(kind, message).is_some_and(|said| said.contains("stop it again once it runs")), early, "{message}");
        }
    }

    #[test]
    fn a_machine_that_did_not_answer_a_change_is_unanswered_and_an_offline_one_is_not() {
        let marked = RpcError::new(ErrorKind::Unavailable, "gone").detail(json!({"may_have_applied": true}));
        let said = RpcError::new(ErrorKind::Unavailable, "box did not answer in 10 s; the change may have applied");
        let offline = RpcError::new(ErrorKind::Unavailable, "box is offline; nothing changed");
        for (error, want) in [(marked, "unanswered"), (said, "unanswered"), (offline, "unavailable")] {
            let HubError::Failed { kind, message } = error.into();
            assert_eq!(kind, want, "{message}");
        }
    }

    #[test]
    fn work_at_risk_in_an_owned_checkout_refuses_the_recycle() {
        let risk = |owned: bool, dirty: &[&str], unpushed: &[&str]| RecycleRisk {
            owned,
            dirty: dirty.iter().map(|s| s.to_string()).collect(),
            unpushed: unpushed.iter().map(|s| s.to_string()).collect(),
            ..RecycleRisk::default()
        };
        let cases = [
            (risk(true, &[], &[]), false),
            (risk(true, &[" M src/lib.rs"], &[]), true),
            (risk(true, &[], &["a1b2c3d fix: x"]), true),
            (risk(true, &["?? notes.md"], &["a1b2c3d fix: x"]), true),
            // A folder of the person's own: the recycle leaves it as it is.
            (risk(false, &[" M src/lib.rs"], &["a1b2c3d fix: x"]), false),
        ];
        for (risk, refused) in cases {
            assert_eq!(recycle_refused(&risk), refused, "{risk:?}");
        }
    }

    #[test]
    fn a_risk_reply_reads_its_lists_and_a_chat_reads_its_reason() {
        let risk = RecycleRisk::from_value(&json!({"session": "s-1", "owned": true, "branch": "feat/x", "dirty": [" M a.rs", "?? b.md"], "unpushed": ["abc1234 wip"]}));
        assert_eq!(risk, RecycleRisk { owned: true, branch: Some("feat/x".into()), dirty: vec![" M a.rs".into(), "?? b.md".into()], unpushed: vec!["abc1234 wip".into()], reason: None });
        let chat = RecycleRisk::from_value(&json!({"session": "c-1", "owned": false, "branch": null, "dirty": [], "unpushed": [], "reason": "a chat has no checkout"}));
        assert_eq!((chat.owned, chat.branch.as_deref(), chat.reason.as_deref()), (false, None, Some("a chat has no checkout")));
        assert!(!recycle_refused(&chat));
    }

    #[test]
    fn a_session_row_keeps_what_its_kind_refuses() {
        let row = json!({"id": "local/c-1", "name": "dns", "kind": "chat", "state": "active", "refuses": ["session.recycle"]});
        let chat = crate::model::decode_session(&row, false).unwrap();
        assert_eq!(chat.refuses, ["session.recycle"]);
        assert_eq!(session_actions(&chat), [Rename, Stop]);
    }

    #[test]
    fn only_a_conflict_with_detail_is_a_refusal() {
        let mut conflict = RpcError::new(ErrorKind::Conflict, "work at risk");
        assert_eq!(refusal(&conflict), None, "a conflict without detail, such as a creating session, is an error");
        conflict.data.detail = Some(json!({"owned": true, "dirty": [" M a.rs"], "unpushed": []}));
        assert_eq!(refusal(&conflict).map(|r| r.dirty), Some(vec![" M a.rs".to_owned()]));
        let mut other = RpcError::new(ErrorKind::NotFound, "no such session");
        other.data.detail = Some(json!({"dirty": ["x"]}));
        assert_eq!(refusal(&other), None);
    }
}
