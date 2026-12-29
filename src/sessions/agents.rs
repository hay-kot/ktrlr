//! A session's agents as its record lists them (`agents` in the session view). Every pane, row and call of the app names an agent by the
//! name here: the terminal's name when it runs in a terminal, and the key of its conversation when it runs in the conversation view.

use serde_json::{Value, json};

use crate::daemon;

/// The agents of a session record, oldest first.
pub fn of(item: &Value) -> &[Value] {
    item["agents"].as_array().map_or(&[], Vec::as_slice)
}

/// Whether the agent runs or can run again: a closed agent was ended by the person or by itself.
pub fn is_open(agent: &Value) -> bool {
    agent["state"].as_str() != Some("closed")
}

/// Whether the agent runs now.
pub fn is_running(agent: &Value) -> bool {
    agent["state"].as_str() == Some("running")
}

/// Whether the agent runs in the conversation view.
pub fn in_conversation(agent: &Value) -> bool {
    agent["view"].as_str() == Some("conversation")
}

/// The agent named `name`.
pub fn named<'a>(item: &'a Value, name: &str) -> Option<&'a Value> {
    of(item).iter().find(|a| a["name"].as_str() == Some(name))
}

/// The name of the agent whose terminal is at `address`. A machine whose ktrl predates `agents` lists only terminals, and an agent
/// terminal is named as its agent.
pub fn name_of_terminal(item: &Value, address: &str) -> Option<String> {
    let listed = of(item).iter().find(|a| a["terminal"].as_str() == Some(address)).and_then(|a| a["name"].as_str());
    let terminal = || item["terminals"].as_array()?.iter().find(|t| t["role"] == "agent" && t["address"] == address)?["name"].as_str();
    listed.or_else(terminal).map(str::to_owned)
}

/// The session (the app's id) and the name of the agent whose terminal is at `address`, over every session the daemon lists.
pub fn of_terminal(address: &str) -> Option<(String, String)> {
    daemon::with_sessions(|d| d.items.iter().find_map(|(id, item)| Some((id.clone(), name_of_terminal(item, address)?))))
}

/// The oldest agent that is not closed.
pub fn oldest_open(item: &Value) -> Option<String> {
    of(item).iter().find(|a| is_open(a)).and_then(|a| a["name"].as_str()).map(str::to_owned)
}

/// The agent a click on the session opens: the one that changed last among those running, else among those that are not closed.
/// A session with one agent opens that one.
pub fn last_active(item: &Value) -> Option<String> {
    newest(item, is_running).or_else(|| newest(item, is_open))
}

/// The name of the agent among those `keep` takes that changed last. The daemon writes `active_at` in one fixed RFC 3339 shape, so the text
/// sorts as the time; the sort is stable, so agents with equal or no stamps keep their order and the newest of them is last.
fn newest(item: &Value, keep: fn(&Value) -> bool) -> Option<String> {
    let mut agents: Vec<&Value> = of(item).iter().filter(|a| keep(a)).collect();
    agents.sort_by(|a, b| a["active_at"].as_str().cmp(&b["active_at"].as_str()));
    agents.last().and_then(|a| a["name"].as_str()).map(str::to_owned)
}

/// The running agent that changed last: the one an open of the session's own agent shows, since the daemon's `session.open` starts a
/// second agent beside one that runs (t-h7r4vpv3).
pub fn last_running(item: &Value) -> Option<&Value> {
    let name = newest(item, is_running)?;
    named(item, &name)
}

/// The agent in the conversation view that changed last and is not closed (it runs, or ran when the session stopped): the one a session
/// that has no terminal to adopt opens, and the one a stopped session shows read-only.
pub fn last_active_in_conversation(item: &Value) -> Option<String> {
    newest(item, |a| is_open(a) && in_conversation(a))
}

/// The agent `session.open` started, from its answer: `agent`. A machine whose ktrl predates it names an extra agent in `conversation.terminal`
/// and the session's oldest agent by no name.
pub fn opened(reply: &Value) -> Option<String> {
    let named = reply["agent"].as_str().or_else(|| reply["conversation"]["terminal"].as_str());
    named.map(str::to_owned).or_else(|| oldest_open(&reply["session"]))
}

/// The record of `session` (the app's id), None until the daemon has sent it.
pub fn item(session: &str) -> Option<Value> {
    daemon::with_sessions(|d| d.items.get(session).cloned())
}

/// The params of `session.send` for a text a person sends to a session, not to one of its agents: the one that changed last takes it, as a
/// click on the session's row opens it.
pub fn send_params(session: &str, text: &str) -> Value {
    send_params_for(session, text, item(&daemon::own_id(session)).as_ref())
}

fn send_params_for(session: &str, text: &str, item: Option<&Value>) -> Value {
    let mut params = json!({ "session": session, "text": text });
    if let Some(agent) = item.and_then(last_active) {
        params["agent"] = json!(agent);
    }
    params
}

/// The name of the agent of `session` whose terminal is at `address`.
pub fn at_terminal(session: &str, address: &str) -> Option<String> {
    daemon::with_sessions(|d| name_of_terminal(d.items.get(session)?, address))
}

/// The agent of a pane that shows a conversation: its name, as the pane's props carry it.
pub fn of_pane(props: &Value) -> Option<&str> {
    props["agent"].as_str().filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Value {
        json!({ "id": "s-1", "terminals": [{ "name": "claude", "role": "agent", "address": "t1" }, { "name": "shell", "role": "shell", "address": "t2" }],
            "agents": [
                { "name": "claude", "state": "running", "view": "terminal", "terminal": "t1", "active_at": "2026-12-16T10:00:00.000000000Z" },
                { "name": "pi", "state": "running", "view": "conversation", "active_at": "2026-12-16T11:00:00.000000000Z" },
                { "name": "codex", "state": "closed", "view": "terminal", "active_at": "2026-12-16T12:00:00.000000000Z" },
            ] })
    }

    #[test]
    fn a_text_sent_to_a_session_names_its_last_active_agent_and_one_without_agents_names_none() {
        assert_eq!(send_params_for("local/s-1", "hi", Some(&session())), json!({ "session": "local/s-1", "text": "hi", "agent": "pi" }));
        assert_eq!(send_params_for("local/s-1", "hi", None), json!({ "session": "local/s-1", "text": "hi" }));
    }

    #[test]
    fn a_click_opens_the_running_agent_that_changed_last_and_a_closed_one_never_wins() {
        assert_eq!(last_active(&session()).as_deref(), Some("pi"));
        assert_eq!(oldest_open(&session()).as_deref(), Some("claude"));
        let stopped = json!({ "agents": [{ "name": "claude", "state": "stopped", "active_at": "2026-12-16T10:00:00.000000000Z" }, { "name": "pi", "state": "stopped", "active_at": "2026-12-16T09:00:00.000000000Z" }, { "name": "codex", "state": "closed" }] });
        assert_eq!(last_active(&stopped).as_deref(), Some("claude"), "a stopped session opens the agent that changed last");
        assert_eq!(last_active(&json!({ "agents": [{ "name": "pi", "state": "running" }] })).as_deref(), Some("pi"), "one agent, no stamp");
        assert_eq!(last_active(&json!({})), None);
    }

    #[test]
    fn a_terminal_is_named_by_its_agent_and_an_older_machines_by_its_own_name() {
        assert_eq!(name_of_terminal(&session(), "t1").as_deref(), Some("claude"));
        assert_eq!(name_of_terminal(&session(), "t2"), None, "a shell is no agent");
        let older = json!({ "terminals": [{ "name": "pi-2", "role": "agent", "address": "box/t9" }] });
        assert_eq!(name_of_terminal(&older, "box/t9").as_deref(), Some("pi-2"));
    }
}
