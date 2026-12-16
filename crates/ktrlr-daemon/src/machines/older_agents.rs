//! A linked machine whose ktrl predates the no-main-agent design (`.hive/design-docs/2026-12-16-no-main-agent.md`), in today's words.
//! Its session rows list no `agents`, and its ops name an agent by `terminal`. The hub translates both, so the app, the mods, the
//! phone and `ktrl` name an agent the same way on every machine.

use ktrlr_proto::surface::Surface;
use serde_json::{Map, Value, json};

/// The ops besides `conversation.*` whose old `terminal` took an agent's name. On every other op it is a core address.
const NAMED_BY_TERMINAL: &[&str] = &["session.read", "session.send", "review.send", "terminal.hc"];
/// These take the session's files, so the agent's name changes nothing in what they do.
const NO_AGENT_NEEDED: &[&str] = &["conversation.attach", "conversation.files"];

/// What the older daemon's ops take for a session's main agent, whatever it runs. A chat started on its workspace's own command has no
/// program in its row to name it by.
const MAIN: &str = "agent";

/// Puts the agent `params` names where `surface` reads it. A call that cannot be said to the machine keeps its `agent`, and the surface
/// check refuses it: sent without the name, it would act on another agent.
pub(super) fn address(surface: &Surface, method: &str, params: &mut Value) {
    if surface.has_field(method, "agent") {
        return;
    }
    let Some(params) = params.as_object_mut().filter(|p| p.contains_key("agent")) else { return };
    let by_terminal = (method.starts_with("conversation.") && method != "conversation.adopt") || NAMED_BY_TERMINAL.contains(&method);
    if by_terminal && surface.has_field(method, "terminal") {
        let agent = params.remove("agent").expect("checked above");
        params.insert("terminal".to_owned(), agent);
    } else if NO_AGENT_NEEDED.contains(&method) {
        params.remove("agent");
    }
}

/// Adds `agents` to a session row that has none, oldest first as a newer ktrl lists them: the machine's main agent, then the others.
pub(super) fn list_agents(view: &mut Value) {
    if view.get("agents").is_some() || view.get("launch").is_none() {
        return;
    }
    let terminals = view["terminals"].as_array().into_iter().flatten().filter(|t| t["role"] == "agent");
    let (extras, mains): (Vec<&Value>, Vec<&Value>) = terminals.partition(|t| t["slot"] == "extra");
    let in_terminal = |t: &&Value| {
        let name = t["name"].as_str().unwrap_or_default();
        let conversation = t["about"]["id"].as_str();
        agent(name, "terminal", "running", conversation, t["address"].as_str(), t["status"].as_str())
    };
    let active = view["state"] == "active";
    let state = if active { "running" } else { "stopped" };
    let main_in_view = view["props"]["ktrlr.view"] == "conversation";
    let main_conversation = view["agent_session_id"].as_str();
    let name = view["launch"]["agent"].as_str().map(crate::agent_sessions::agent_name);
    let main = match name {
        _ if main_in_view => Some(agent(name.as_deref().unwrap_or(MAIN), "conversation", state, main_conversation, None, view["status"].as_str().filter(|_| active))),
        Some(name) if !active => Some(agent(&name, "terminal", state, main_conversation, None, None)),
        _ => None,
    };
    let in_view = view["props"]["conversations"].as_object().into_iter().flatten().filter(|(_, entry)| entry["view"] == "conversation");
    let agents: Vec<Value> = main
        .into_iter()
        .chain(mains.iter().map(in_terminal))
        .chain(extras.iter().map(in_terminal))
        .chain(in_view.map(|(name, entry)| agent(name, "conversation", state, entry["agent_session_id"].as_str(), None, None)))
        .collect();
    view["agents"] = Value::Array(agents);
}

fn agent(name: &str, view: &str, state: &str, conversation: Option<&str>, terminal: Option<&str>, status: Option<&str>) -> Value {
    let mut row: Map<String, Value> = [("name", name), ("driver", driver(name)), ("view", view), ("state", state)].into_iter().map(|(key, value)| (key.to_owned(), json!(value))).collect();
    for (key, value) in [("conversation", conversation), ("terminal", terminal), ("status", status)] {
        if let Some(value) = value {
            row.insert(key.to_owned(), json!(value));
        }
    }
    Value::Object(row)
}

/// `claude` of `claude-2`.
fn driver(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((driver, number)) if !driver.is_empty() && number.parse::<u32>().is_ok() => driver,
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(op: &str, fields: &[&str]) -> Surface {
        Surface { ops: [(op.to_owned(), fields.iter().map(|f| (*f).to_owned()).collect())].into(), capabilities: Vec::new() }
    }

    fn addressed(op: &str, fields: &[&str], mut params: Value) -> Value {
        address(&surface(op, fields), op, &mut params);
        params
    }

    #[test]
    fn an_older_machine_reads_the_agents_name_from_terminal() {
        for op in ["session.send", "session.read", "review.send", "conversation.show", "conversation.close"] {
            assert_eq!(addressed(op, &["session", "terminal"], json!({"session": "s-1", "agent": "pi"})), json!({"session": "s-1", "terminal": "pi"}), "{op}");
        }
        let current = json!({"session": "s-1", "agent": "pi"});
        assert_eq!(addressed("session.send", &["session", "terminal", "agent"], current.clone()), current, "a machine that knows agent gets it");
    }

    #[test]
    fn a_name_the_older_op_cannot_take_stays_for_the_surface_check_to_refuse() {
        let named = json!({"session": "s-1", "agent": "pi"});
        for op in ["session.switch", "drive.send_comments", "conversation.task_output"] {
            assert_eq!(addressed(op, &["session"], named.clone()), named, "{op}");
        }
        for op in ["ask.create", "notification.raise", "session.revive", "conversation.adopt"] {
            assert_eq!(addressed(op, &["session", "terminal"], named.clone()), named, "{op}: its terminal is a core address");
        }
        assert_eq!(addressed("conversation.files", &["session"], named), json!({"session": "s-1"}), "the files are the session's");
    }

    fn agents(mut view: Value) -> Vec<(String, String, String, Option<String>)> {
        list_agents(&mut view);
        let text = |a: &Value, key: &str| a[key].as_str().unwrap_or_default().to_owned();
        view["agents"].as_array().unwrap().iter().map(|a| (text(a, "name"), text(a, "view"), text(a, "state"), a["terminal"].as_str().map(str::to_owned))).collect()
    }

    fn row(name: &str, view: &str, state: &str, terminal: Option<&str>) -> (String, String, String, Option<String>) {
        (name.into(), view.into(), state.into(), terminal.map(str::to_owned))
    }

    #[test]
    fn an_older_rows_terminals_and_views_are_its_agents_with_its_main_agent_first() {
        let terminals = json!([{"name": "codex", "role": "agent", "slot": "extra", "address": "t2"}, {"name": "pi", "role": "agent", "slot": "main", "address": "t1"}, {"name": "shell", "role": "shell", "address": "t3"}]);
        let found =
            agents(json!({"state": "active", "launch": {"agent": "pi"}, "props": {"conversations": {"claude-2": {"view": "conversation"}, "gone": {"view": "terminal"}}}, "terminals": terminals}));
        assert_eq!(found, [row("pi", "terminal", "running", Some("t1")), row("codex", "terminal", "running", Some("t2")), row("claude-2", "conversation", "running", None)]);
    }

    #[test]
    fn an_older_chat_in_the_conversation_view_is_named_by_its_program_and_holds_its_status() {
        let mut view =
            json!({"state": "active", "status": "blocked", "agent_session_id": "c-1", "launch": {"agent": "/opt/claude --model x"}, "props": {"ktrlr.view": "conversation"}, "terminals": []});
        list_agents(&mut view);
        assert_eq!(view["agents"], json!([{"name": "claude", "driver": "claude", "view": "conversation", "state": "running", "conversation": "c-1", "status": "blocked"}]));
    }

    #[test]
    fn an_older_chat_that_names_no_program_goes_by_the_word_its_ops_take() {
        let chat = json!({"state": "active", "launch": {"agent": null}, "props": {"ktrlr.view": "conversation"}, "terminals": []});
        assert_eq!(agents(chat), [row("agent", "conversation", "running", None)]);
    }

    #[test]
    fn a_stopped_older_session_lists_its_agent_stopped_and_one_with_only_shells_lists_none() {
        let stopped = json!({"state": "stopped", "launch": {"agent": "claude"}, "props": {}, "terminals": []});
        assert_eq!(agents(stopped), [row("claude", "terminal", "stopped", None)]);
        let shells = json!({"state": "active", "launch": {"agent": null}, "props": {}, "terminals": [{"name": "shell", "role": "shell", "address": "t1"}]});
        assert!(agents(shells).is_empty());
    }

    #[test]
    fn a_row_that_lists_its_agents_is_left_as_it_is() {
        let view = json!({"state": "active", "launch": {"agent": "claude"}, "agents": [], "terminals": []});
        let mut seen = view.clone();
        list_agents(&mut seen);
        assert_eq!(seen, view);
    }
}
