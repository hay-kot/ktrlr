//! An agent's question before its first status. codex reports "Trust this folder?" under a record id of its own
//! (`startup/trust`) and leaves its status unset until the person answers, so a reader of the status alone sees an
//! agent that waits as one that says nothing (t-7l03dfog). Every record that enters from core passes through here, so
//! the app and the daemon read the same status.

use crate::types::Status;
use serde_json::Value;
use std::collections::BTreeMap;

const PREFIX: &str = "startup/";
/// Set by the daemon after a driver confirms the terminal's agent needs a login.
pub const LOGIN_LABEL: &str = "ktrlr.startup-login";

/// Whether `status` is one of the startup questions in `records`, not a word the agent gave for itself.
pub fn is_startup_prompt(status: Option<&Status>, records: &BTreeMap<String, Status>) -> bool {
    status.is_some_and(|status| status.state == "blocked" && records.iter().any(|(id, record)| id.starts_with(PREFIX) && record == status))
}

/// Gives a terminal record, or a `status` event's data, its open startup question as its status when it has none.
fn show_prompt(record: &mut Value) {
    if record.get("status").is_some_and(|status| !status.is_null()) {
        return;
    }
    let prompt = record.get("records").and_then(Value::as_object).and_then(|records| records.iter().find(|(id, r)| id.starts_with(PREFIX) && r["state"] == "blocked"));
    if let Some(prompt) = prompt.map(|(_, prompt)| prompt.clone()) {
        record["status"] = prompt;
        return;
    }
    if record["reported"] == true || record.get("state").and_then(Value::as_str).is_some_and(|state| state != "live") {
        return;
    }
    if let Some(message) = record["labels"][LOGIN_LABEL].as_str().filter(|message| !message.is_empty()) {
        let prompt = serde_json::json!({"state": "blocked", "kind": "permission", "msg": message});
        if !record["records"].is_object() {
            record["records"] = serde_json::json!({});
        }
        record["records"]["startup/login"] = prompt.clone();
        record["status"] = prompt;
    }
}

fn show_prompts(holder: &mut Value) {
    holder.get_mut("terminals").and_then(Value::as_array_mut).into_iter().flatten().for_each(show_prompt);
}

/// A call's answer: one terminal record, or an object that lists them.
pub(crate) fn in_reply(reply: &mut Value) {
    show_prompt(reply);
    show_prompts(reply);
}

/// A line of the event stream.
pub(crate) fn in_line(line: &mut Value) {
    let Some(params) = line.get_mut("params") else { return };
    show_prompts(params);
    if let Some(data) = params.get_mut("data") {
        show_prompt(data);
        if let Some(record) = data.get_mut("record") {
            show_prompt(record);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::LineBuffer;
    use serde_json::json;

    /// As codex-cli 0.174.0 reports its folder trust question.
    fn asking() -> Value {
        json!({"address": "t1", "status": null, "records": {"startup/trust": {"app": "codex", "kind": "permission", "state": "blocked"}}})
    }

    #[test]
    fn a_startup_question_is_the_status_in_replies_and_events() {
        let blocked = json!({"app": "codex", "kind": "permission", "state": "blocked"});
        let mut one = asking();
        in_reply(&mut one);
        assert_eq!(one["status"], blocked);
        let mut list = json!({"terminals": [asking()]});
        in_reply(&mut list);
        assert_eq!(list["terminals"][0]["status"], blocked);

        let read = |params: Value| LineBuffer::default().push(format!("{}\n", json!({"method": "event", "params": params})).as_bytes()).remove(0);
        assert_eq!(read(json!({"type": "status", "data": asking()}))["params"]["data"]["status"], blocked);
        assert_eq!(read(json!({"type": "labels", "data": {"record": asking()}}))["params"]["data"]["record"]["status"], blocked);
        assert_eq!(read(json!({"terminals": [asking()]}))["params"]["terminals"][0]["status"], blocked);
    }

    #[test]
    fn an_agents_own_status_and_other_records_stay() {
        let shown = |mut record: Value| {
            in_reply(&mut record);
            record["status"].clone()
        };
        let mut idle = asking();
        idle["status"] = json!({"state": "idle"});
        assert_eq!(shown(idle), json!({"state": "idle"}));
        assert_eq!(shown(json!({"status": null, "records": {"sub/1": {"state": "blocked"}}})), Value::Null);
        assert_eq!(shown(json!({"status": null, "records": {"startup/load": {"state": "working"}}})), Value::Null);
        assert_eq!(shown(json!({"status": null})), Value::Null);
        let mut plain = json!({"turn": 1});
        in_reply(&mut plain);
        assert_eq!(plain, json!({"turn": 1}), "another reply keeps its shape");
    }

    #[test]
    fn a_confirmed_login_prompt_is_only_the_fallback_for_a_silent_live_agent() {
        let mut terminal = json!({"address": "t1", "state": "live", "reported": false, "labels": { (LOGIN_LABEL): "Sign in to Codex" }});
        let mut reply = terminal.clone();
        in_reply(&mut reply);
        assert_eq!(reply["status"], json!({"state": "blocked", "kind": "permission", "msg": "Sign in to Codex"}));
        assert_eq!(reply["records"]["startup/login"], reply["status"]);
        let mut event = json!({"params": {"data": {"record": terminal.clone()}}});
        in_line(&mut event);
        assert_eq!(event["params"]["data"]["record"]["status"], reply["status"]);
        terminal["reported"] = true.into();
        in_reply(&mut terminal);
        assert!(terminal["status"].is_null());
        terminal["reported"] = false.into();
        terminal["state"] = "finished".into();
        in_reply(&mut terminal);
        assert!(terminal["status"].is_null());
    }
}
