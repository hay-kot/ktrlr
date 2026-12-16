//! The agent rows of a session, derived from the fields it still keeps its agents in.
//!
//! A session holds its main agent in `launch`, `agent_session_id` and `ktrlr.*` props, and every other agent in
//! `props.conversations`. Those fields are still what the daemon writes, so `SessionStore::save` derives the rows from
//! them (`derive`) and keeps `session_agents` true. The `session_agents` migration backfills with the same rules in SQL,
//! and `the_migration_and_the_derivation_agree` holds the two to each other.

use serde_json::{Map, Value};

use crate::model::{AgentRecord, AgentState, Identity, Kind, Session, State, Timestamp};

/// The session props the main agent keeps its fields in. The daemon names the same props (`conversation`) and a test there compares them.
pub const VIEW_PROP: &str = "ktrlr.view";
pub const MODE_PROP: &str = "ktrlr.mode";
pub const MODEL_PROP: &str = "ktrlr.model";
pub const EFFORT_PROP: &str = "ktrlr.effort";
/// Each extra agent's fields by its terminal name.
pub const CONVERSATIONS_PROP: &str = "conversations";
pub const COMMAND_PROP: &str = "ktrlr.agent_command";
pub const DRIVER_PROP: &str = "ktrlr.agent_driver";
pub const ADAPTER_PROP: &str = "ktrlr.agent_adapter";
pub const VARIANT_PROP: &str = "ktrlr.agent_variant";
pub const WRAPPER_PROP: &str = "ktrlr.agent_wrapper";
/// The terminal name of a chat's agent that took the main place when the first one ended.
pub const PROMOTED_PROP: &str = "ktrlr.main_promoted";

const CONVERSATION_VIEW: &str = "conversation";
const TERMINAL_VIEW: &str = "terminal";
/// The name of an agent nothing else names.
const DEFAULT_NAME: &str = "claude";

/// The agents a session's legacy fields say it has, the main agent first. Their state follows the session: running while it is
/// active, stopped otherwise.
///
/// - The main agent is a row when the session was started with an agent or is a chat (its agent runs the workspace's command).
///   A session started with no agent has none. Its name is the promoted terminal's, else its identity's driver, else the program
///   of its command, else `claude`.
/// - Each `props.conversations` entry is a row named by its key, unless the main agent has that name.
/// - The main agent is created with the session. An extra is created when the session last changed, and at least one tick after the main agent, so the main agent is always the oldest.
pub fn derive(session: &Session) -> Vec<AgentRecord> {
    let mut agents = Vec::new();
    agents.extend(main_agent(session));
    let entries = session.props.get(CONVERSATIONS_PROP).and_then(Value::as_object).into_iter().flatten();
    for (name, entry) in entries {
        if let Some(entry) = entry.as_object().filter(|_| agents.iter().all(|a| a.name != *name)) {
            agents.push(extra_agent(session, name, entry));
        }
    }
    agents
}

/// The name of the session's main agent: the first row `derive` gives, when the session has a main agent at all.
pub fn main_agent_name(session: &Session) -> Option<String> {
    main_agent(session).map(|agent| agent.name)
}

fn state_of(session: &Session) -> AgentState {
    if session.state == State::Active { AgentState::Running } else { AgentState::Stopped }
}

fn text(props: &Map<String, Value>, key: &str) -> Option<String> {
    props.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn view_of(text: Option<String>) -> String {
    if text.as_deref() == Some(CONVERSATION_VIEW) { CONVERSATION_VIEW } else { TERMINAL_VIEW }.to_owned()
}

fn main_agent(session: &Session) -> Option<AgentRecord> {
    let line = session.launch.agent.as_deref();
    if line.is_none() && session.kind != Kind::Chat {
        return None;
    }
    let props = &session.props;
    let identity = text(props, DRIVER_PROP)
        .map(|driver| Identity { driver, adapter: text(props, ADAPTER_PROP), variant: text(props, VARIANT_PROP), wrapper: text(props, WRAPPER_PROP) })
        .or_else(|| session.launch.identity.clone());
    let named = |name: Option<String>| name.filter(|name| !name.is_empty());
    let name = named(text(props, PROMOTED_PROP))
        .or_else(|| named(session.launch.identity.as_ref().map(|identity| identity.driver.clone())))
        .or_else(|| named(line.and_then(program_word)))
        .unwrap_or_else(|| DEFAULT_NAME.to_owned());
    Some(AgentRecord {
        session: session.id.clone(),
        name,
        command: text(props, COMMAND_PROP).or_else(|| line.map(str::to_owned)).unwrap_or_default(),
        identity,
        conversation: session.agent_session_id.clone(),
        view: view_of(text(props, VIEW_PROP)),
        mode: text(props, MODE_PROP),
        model: text(props, MODEL_PROP),
        effort: text(props, EFFORT_PROP),
        state: state_of(session),
        created_at: session.created_at,
        active_at: session.updated_at,
    })
}

fn extra_agent(session: &Session, name: &str, entry: &Map<String, Value>) -> AgentRecord {
    let identity = text(entry, "driver").map(|driver| Identity { driver, adapter: text(entry, "adapter"), variant: text(entry, "variant"), wrapper: text(entry, "wrapper") });
    AgentRecord {
        session: session.id.clone(),
        name: name.to_owned(),
        command: text(entry, "command").unwrap_or_default(),
        identity,
        conversation: text(entry, "agent_session_id"),
        view: view_of(text(entry, "view")),
        mode: text(entry, "mode"),
        model: text(entry, "model"),
        effort: text(entry, "effort"),
        state: state_of(session),
        created_at: Timestamp(session.created_at.0.saturating_add(1).max(session.updated_at.0)),
        active_at: session.updated_at,
    }
}

/// The program of a command line: its first word, without the folders before it. None when that is empty.
fn program_word(line: &str) -> Option<String> {
    let first = line.trim_matches(' ').split(' ').next()?;
    let base = first.rsplit('/').next()?;
    (!base.is_empty()).then(|| base.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session(props: Value, line: Option<&str>, kind: Kind) -> Session {
        let mut s = crate::new_session("s-1".into(), "one".into(), "/w".into(), String::new(), false, props.as_object().cloned().unwrap_or_default(), Timestamp(10));
        s.launch.agent = line.map(str::to_owned);
        s.kind = kind;
        s.updated_at = Timestamp(20);
        s
    }

    #[test]
    fn a_session_started_without_an_agent_has_no_main_agent_but_a_chat_always_has_one() {
        assert!(derive(&session(json!({}), None, Kind::Code)).is_empty());
        let chat = derive(&session(json!({}), None, Kind::Chat));
        assert_eq!((chat.len(), chat[0].name.as_str(), chat[0].command.as_str()), (1, "claude", ""));
    }

    #[test]
    fn the_main_agent_is_named_as_its_terminal_is() {
        let name = |s: &Session| derive(s).remove(0).name;
        let mut s = session(json!({}), Some("/opt/bin/codex --fast"), Kind::Code);
        assert_eq!(name(&s), "codex");
        s.launch.identity = Some(Identity::of("pi"));
        assert_eq!(name(&s), "pi");
        s.props.insert(PROMOTED_PROP.into(), json!("claude-2"));
        assert_eq!(name(&s), "claude-2");
        assert_eq!(name(&session(json!({}), Some("  "), Kind::Code)), "claude");
    }

    #[test]
    fn an_extra_that_the_main_agent_names_is_left_out_and_each_row_follows_the_session_state() {
        let mut s = session(json!({"conversations": {"claude": {"agent_session_id": "x"}, "pi": {"view": "conversation"}, "bad": 3}}), Some("claude"), Kind::Code);
        s.state = State::Stopped;
        let agents = derive(&s);
        let rows: Vec<_> = agents.iter().map(|a| (a.name.as_str(), a.state, a.conversation.as_deref(), a.created_at)).collect();
        assert_eq!(rows, [("claude", AgentState::Stopped, None, Timestamp(10)), ("pi", AgentState::Stopped, None, Timestamp(20))]);
    }
}
