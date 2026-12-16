//! The agents of a session or chat. The `session_agents` rows are the one record of them (no-main-agent design,
//! `.hive/design-docs/2026-12-16-no-main-agent.md`): each agent has a name, a command, a conversation, a view and a
//! state, and the daemon opens, closes, stops, starts, revives and switches an agent by its row.
//!
//! `oldest_open` stands in for "the main agent" for the clients that still think in a main agent and extras. That is
//! the compat this module keeps (`legacy_record`, `legacy_slot`), and slice 5 (t-4f09dcii) removes it with those clients.

use std::sync::Arc;

use core_client::types::{Labels, Terminal};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Map, Value};
use sessions::view::{AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_SLOT_LABEL, ENDING_VIEW_LABEL, EXTRA_AGENT_SLOT, MAIN_AGENT_SLOT, ROLE_LABEL, Role, TERMINAL_LABEL};
use sessions::{AgentRecord, AgentState, Identity, Kind, Session, State as SessionState};

use crate::errors::store_error;
use crate::{Inner, State};

/// The session's agents, oldest first, closed ones included.
pub(crate) fn rows(state: &State, session: &str) -> Vec<AgentRecord> {
    state.sessions.agents(session).unwrap_or_else(|e| {
        tracing::error!(session, error = %e, "cannot read a session's agents");
        Vec::new()
    })
}

/// The agent `name` of the session, in any state.
pub(crate) fn row(state: &State, session: &str, name: &str) -> Result<AgentRecord, RpcError> {
    state.sessions.agent(session, name).map_err(store_error)
}

pub(crate) fn in_conversation(row: &AgentRecord) -> bool {
    row.view == AgentView::Conversation.as_str()
}

pub(crate) fn view_of(row: &AgentRecord) -> AgentView {
    if in_conversation(row) { AgentView::Conversation } else { AgentView::Terminal }
}

/// The agent that stands for the session when a call names no program: the oldest that is not closed, else the one that was active last.
pub(crate) fn default_row(rows: &[AgentRecord]) -> Option<&AgentRecord> {
    sessions::oldest_open(rows).or_else(|| rows.iter().max_by_key(|row| (row.active_at, row.created_at)))
}

/// The name of the oldest agent that is not closed.
pub(crate) fn oldest_name(rows: &[AgentRecord]) -> Option<String> {
    sessions::oldest_open(rows).map(|row| row.name.clone())
}

/// What a program is called by: its identity's driver, else the program of its name (`claude-2` is claude's).
pub(crate) fn driver_of(row: &AgentRecord) -> String {
    row.identity.as_ref().map_or_else(|| crate::conversation::terminal_program(&row.name), |identity| identity.driver.clone())
}

/// What the agent runs: its command and what that command is. A row with no command (an agent adopted from a terminal
/// that named none, a chat's agent, which runs its workspace's command) runs its name's program.
pub(crate) fn runs(row: &AgentRecord) -> (String, Option<Identity>) {
    let command = if row.command.trim().is_empty() { crate::conversation::terminal_program(&row.name) } else { row.command.clone() };
    let identity = row.identity.clone().or_else(|| crate::conversation::identity_of(&command));
    (command, identity)
}

/// A running agent in `view` that starts on `command`, with no conversation yet. It is the newest agent of the session.
pub(crate) fn new_row(session: &str, name: &str, command: &str, identity: Option<&Identity>, view: AgentView) -> AgentRecord {
    let now = Timestamp::now();
    AgentRecord {
        session: session.to_owned(),
        name: name.to_owned(),
        command: command.to_owned(),
        identity: identity.cloned(),
        conversation: None,
        view: view.as_str().to_owned(),
        mode: None,
        model: None,
        effort: None,
        state: AgentState::Running,
        created_at: now,
        active_at: now,
    }
}

/// Writes the row, as a new agent or a changed one, and tells clients the session moved.
pub(crate) fn put(inner: &Arc<Inner>, session: &str, row: &AgentRecord) -> Result<(), RpcError> {
    let mut state = inner.state();
    let record = state.sessions.get(session).map_err(store_error)?;
    state.sessions.upsert_agent(row).map_err(store_error)?;
    crate::agent_sessions::publish(&mut state, &record, "session.updated");
    Ok(())
}

/// Changes agent `name` of the session through `change`, stamps it as just active and tells clients. Answers the row as it is now.
pub(crate) fn change(inner: &Arc<Inner>, session: &str, name: &str, change: impl FnOnce(&mut AgentRecord)) -> Result<AgentRecord, RpcError> {
    let mut state = inner.state();
    let mut record = state.sessions.get(session).map_err(store_error)?;
    let mut agent = state.sessions.agent(session, name).map_err(store_error)?;
    change(&mut agent);
    let now = Timestamp::now();
    agent.active_at = now;
    record.updated_at = now;
    state.sessions.upsert_agent(&agent).map_err(store_error)?;
    state.sessions.save(&record).map_err(store_error)?;
    crate::agent_sessions::publish(&mut state, &record, "session.updated");
    Ok(agent)
}

/// Sets the state of agent `name` of the session. A row that is not there is left alone.
pub(crate) fn set_state(inner: &Arc<Inner>, session: &str, name: &str, to: AgentState) {
    if let Err(e) = change(inner, session, name, |agent| agent.state = to)
        && e.kind() != ErrorKind::NotFound
    {
        tracing::warn!(session, agent = name, error = %e.message, "cannot change an agent's state");
    }
}

/// Marks agent `name` closed: the person or the agent ended it. Its row stays, so that opening its program again resumes its conversation.
/// A closed agent shows in no view, which clients read as the terminal.
pub(crate) fn close(inner: &Arc<Inner>, session: &str, name: &str) -> Result<(), RpcError> {
    change(inner, session, name, |agent| {
        agent.state = AgentState::Closed;
        agent.view = AgentView::Terminal.as_str().to_owned();
    })?;
    if let Err(e) = inner.state().sessions.clear_agent_token(session, name) {
        tracing::warn!(session, agent = name, error = %e, "cannot drop a closed agent's token");
    }
    crate::asks::agent_closed(inner, session, name);
    Ok(())
}

/// What an ended agent terminal means for its agent: the agent exited, so its row closes, unless it runs elsewhere (a new terminal of the
/// same agent runs), the session stopped it (its row is stopped already) or it moved to the conversation view.
pub(crate) fn exited(inner: &Arc<Inner>, ended: &crate::agent_launches::Ended) {
    if ended.replaced {
        return;
    }
    let ran = row(&inner.state(), &ended.session, &ended.name).is_ok_and(|agent| agent.state == AgentState::Running && !in_conversation(&agent));
    if ran && close(inner, &ended.session, &ended.name).is_ok() {
        tracing::info!(session = %ended.session, agent = %ended.name, "an agent's terminal ended: its agent is closed");
        crate::agent_sessions::after_close(inner, &ended.session);
    }
}

/// Closes the agents that run in a terminal according to their rows while `live`, the session's terminals in core, has none for them: their
/// agents exited and the watcher has not said so yet. A call that acts on the session's agents settles this first.
pub(crate) fn close_exited(inner: &Arc<Inner>, session: &str, live: &[Terminal]) {
    let gone: Vec<AgentRecord> = rows(&inner.state(), session)
        .into_iter()
        .filter(|row| row.state == AgentState::Running && !in_conversation(row))
        .filter(|row| crate::agent_sessions::agent_terminal(live, &row.name).is_none())
        .collect();
    for row in gone {
        if close(inner, session, &row.name).is_ok() {
            tracing::info!(session, agent = %row.name, "an agent's terminal is gone: its agent is closed");
        }
    }
}

/// Stops every agent of the session that runs: a stop brings each of them back. Answers their names.
pub(crate) fn stop_running(state: &mut State, session: &str) -> Vec<String> {
    set_all(state, session, AgentState::Running, AgentState::Stopped)
}

/// Runs again every agent of the session that was stopped, as a start does. Answers their names.
pub(crate) fn run_stopped(state: &mut State, session: &str) -> Vec<String> {
    set_all(state, session, AgentState::Stopped, AgentState::Running)
}

fn set_all(state: &mut State, session: &str, from: AgentState, to: AgentState) -> Vec<String> {
    let now = Timestamp::now();
    let mut moved = Vec::new();
    for agent in rows(state, session).into_iter().filter(|agent| agent.state == from) {
        match state.sessions.set_agent_state(session, &agent.name, to, now) {
            Ok(()) => moved.push(agent.name),
            Err(e) => tracing::warn!(session, agent = %agent.name, error = %e, "cannot change an agent's state"),
        }
    }
    moved
}

/// The name an agent of program `wanted` takes: `wanted`, or `wanted-2`, `wanted-3`... when a row of the session or a live
/// terminal of it (a shell included) has that name.
pub(crate) fn free_name(rows: &[AgentRecord], live: &[Terminal], wanted: &str) -> String {
    let mut taken: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    taken.extend(live.iter().filter(|t| t.is_live()).filter_map(|t| t.labels.get(TERMINAL_LABEL).map(String::as_str)));
    if !taken.contains(&wanted) {
        return wanted.to_owned();
    }
    (2..).map(|n| format!("{wanted}-{n}")).find(|candidate| !taken.contains(&candidate.as_str())).expect("an unbounded range has a free name")
}

/// The row an open of `driver` brings back. A call that names a conversation (`resume`) brings back the agent that holds it, and
/// opens a new agent when none does; a call that names none brings back the newest agent of that driver. An agent that runs (`runs`) is never reused.
pub(crate) fn reopened(rows: &[AgentRecord], driver: &str, resume: Option<&str>, runs: &dyn Fn(&AgentRecord) -> bool) -> Option<AgentRecord> {
    let idle = |row: &&AgentRecord| !runs(row) && driver_of(row) == driver;
    match resume {
        Some(id) => rows.iter().filter(idle).find(|row| row.conversation.as_deref() == Some(id)).cloned(),
        None => rows.iter().filter(idle).max_by_key(|row| (row.active_at, row.created_at)).cloned(),
    }
}

/// The agent that runs conversation `id` now, in any view.
pub(crate) fn running_conversation<'a>(rows: &'a [AgentRecord], id: &str, runs: &dyn Fn(&AgentRecord) -> bool) -> Option<&'a AgentRecord> {
    rows.iter().find(|row| runs(row) && row.conversation.as_deref() == Some(id))
}

/// The `ktrlr.agent_slot` an agent terminal carries, for the clients that still read it: `main` for the oldest agent that is not closed.
/// slice 5 (t-4f09dcii) removes the label.
pub(crate) fn legacy_slot(rows: &[AgentRecord], name: &str) -> &'static str {
    if sessions::oldest_open(rows).is_some_and(|oldest| oldest.name == name) { MAIN_AGENT_SLOT } else { EXTRA_AGENT_SLOT }
}

/// Gives each live agent terminal of the session the slot label its place among the agents says.
pub(crate) fn relabel_slots(inner: &Inner, rows: &[AgentRecord], live: &[Terminal]) {
    for terminal in live.iter().filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())) {
        let Some(name) = terminal.labels.get(TERMINAL_LABEL) else { continue };
        let slot = legacy_slot(rows, name);
        if terminal.labels.get(AGENT_SLOT_LABEL).map(String::as_str) != Some(slot)
            && let Err(e) = inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SLOT_LABEL.to_owned(), slot.to_owned())]))
        {
            tracing::warn!(terminal = %terminal.address, "cannot move an agent terminal to its slot: {}", e.message);
        }
    }
}

/// The agent a live terminal of the session stands for, as a row that is running: from its labels, so an agent that runs
/// in a terminal with no row (one a daemon from before the rows started, or an outside tool) is an agent of the session.
fn adopted(session: &Session, terminal: &Terminal, name: &str) -> AgentRecord {
    let command = terminal.labels.get(AGENT_COMMAND_LABEL).cloned().unwrap_or_else(|| crate::conversation::terminal_program(name));
    let created = terminal.extra.get("created_ms").and_then(Value::as_i64).map_or_else(Timestamp::now, |ms| Timestamp(ms.saturating_mul(1_000_000)));
    AgentRecord {
        session: session.id.clone(),
        name: name.to_owned(),
        command,
        identity: crate::conversation::terminal_identity(terminal),
        conversation: terminal.labels.get(AGENT_SESSION_LABEL).filter(|id| !id.is_empty()).cloned(),
        view: AgentView::Terminal.as_str().to_owned(),
        mode: None,
        model: None,
        effort: None,
        state: AgentState::Running,
        created_at: created,
        active_at: Timestamp::now(),
    }
}

/// Makes every live agent terminal of an active session a running row: a terminal with no row gets one, and a row that holds no
/// conversation takes the one its terminal carries. A daemon that finds the agent terminals of a session it did not start (a
/// restart over a live core, a session from before the rows) adopts them here. A row that an earlier daemon closed while its terminal
/// runs (it closed the row when it did not know the agent) runs again. A row this daemon closed does not: its terminal that still shows is one
/// core has not ended yet. Answers whether a row changed.
pub(crate) fn adopt_live(state: &mut State, session: &Session, live: &[Terminal]) -> bool {
    let started = state.started;
    if session.state != SessionState::Active {
        return false;
    }
    let mut changed = false;
    let mut known = rows(state, &session.id);
    for terminal in live.iter().filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())) {
        let Some(name) = terminal.labels.get(TERMINAL_LABEL).filter(|n| !n.is_empty()) else { continue };
        // A terminal ktrlr is ending because its agent moved to the conversation view is no agent to adopt.
        if terminal.labels.contains_key(ENDING_VIEW_LABEL) {
            continue;
        }
        let held = terminal.labels.get(AGENT_SESSION_LABEL).filter(|id| !id.is_empty());
        let next = match known.iter().find(|row| &row.name == name) {
            None => adopted(session, terminal, name),
            // A stop sets its rows stopped before it ends their terminals: a terminal that still shows on the board is no agent to bring back.
            Some(row) if row.state == AgentState::Stopped || in_conversation(row) || (row.state == AgentState::Closed && row.active_at >= started) => continue,
            Some(row) if row.state == AgentState::Running && !in_conversation(row) && (row.conversation.is_some() || held.is_none()) => continue,
            Some(row) => AgentRecord {
                state: AgentState::Running,
                view: AgentView::Terminal.as_str().to_owned(),
                conversation: row.conversation.clone().or_else(|| held.cloned()),
                identity: row.identity.clone().or_else(|| terminal.labels.get(AGENT_DRIVER_LABEL).and_then(|_| crate::conversation::terminal_identity(terminal))),
                ..row.clone()
            },
        };
        if let Err(e) = state.sessions.upsert_agent(&next) {
            tracing::warn!(session = %session.id, agent = %name, error = %e, "cannot adopt a running agent terminal");
            continue;
        }
        tracing::info!(session = %session.id, agent = %name, "an agent terminal runs with no running row: it is an agent of the session now");
        known.retain(|row| row.name != next.name);
        known.push(next);
        changed = true;
    }
    changed
}

fn text(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        map.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

/// The record as clients that still think in a main agent read it: the oldest agent that is not closed is the session's agent, in
/// `launch`, `agent_session_id` and the `ktrlr.view`, `ktrlr.mode`, `ktrlr.model`, `ktrlr.effort` and `ktrlr.agent_command` props, and
/// every other open agent is an entry of `props.conversations`. The store keeps none of it. slice 5 (t-4f09dcii) removes this.
pub(crate) fn legacy_record(record: &mut Session, rows: &[AgentRecord]) {
    for prop in ["ktrlr.view", "ktrlr.mode", "ktrlr.model", "ktrlr.effort", "ktrlr.agent_command", "conversations"] {
        record.props.remove(prop);
    }
    let oldest = sessions::oldest_open(rows);
    // A chat's agent is named only when the person chose one; its workspace's command runs the machine's default otherwise.
    record.launch.agent = oldest.map(|agent| if record.kind == Kind::Chat { agent.command.clone() } else { runs(agent).0 }).filter(|command| !command.is_empty());
    record.launch.identity = oldest.and_then(|agent| agent.identity.clone());
    record.agent_session_id = oldest.and_then(|agent| agent.conversation.clone());
    if let Some(agent) = oldest {
        if in_conversation(agent) {
            record.props.insert("ktrlr.view".to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()));
        }
        for (prop, value) in [("ktrlr.mode", &agent.mode), ("ktrlr.model", &agent.model), ("ktrlr.effort", &agent.effort)] {
            text(&mut record.props, prop, value.as_deref());
        }
        text(&mut record.props, "ktrlr.agent_command", Some(&runs(agent).0).filter(|_| in_conversation(agent) || record.kind == Kind::Chat).map(String::as_str));
    }
    let mut others = Map::new();
    for agent in rows.iter().filter(|a| a.state != AgentState::Closed && Some(&a.name) != oldest.map(|o| &o.name)) {
        let mut entry = Map::new();
        text(&mut entry, "view", Some(agent.view.as_str()));
        text(&mut entry, "agent_session_id", agent.conversation.as_deref());
        text(&mut entry, "mode", agent.mode.as_deref());
        text(&mut entry, "model", agent.model.as_deref());
        text(&mut entry, "effort", agent.effort.as_deref());
        text(&mut entry, "command", Some(agent.command.as_str()));
        if let Some(identity) = &agent.identity {
            text(&mut entry, "driver", Some(&identity.driver));
            text(&mut entry, "adapter", identity.adapter.as_deref());
            text(&mut entry, "variant", identity.variant.as_deref());
            text(&mut entry, "wrapper", identity.wrapper.as_deref());
        }
        others.insert(agent.name.clone(), Value::Object(entry));
    }
    if !others.is_empty() {
        record.props.insert("conversations".to_owned(), Value::Object(others));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, driver: &str, state: AgentState, at: i64) -> AgentRecord {
        AgentRecord {
            session: "s-1".into(),
            name: name.into(),
            command: driver.into(),
            identity: Some(Identity::of(driver)),
            conversation: Some(format!("{name}-id")),
            view: "terminal".into(),
            mode: None,
            model: None,
            effort: None,
            state,
            created_at: Timestamp(at),
            active_at: Timestamp(at),
        }
    }

    #[test]
    fn a_new_agent_of_a_program_is_named_after_it_then_numbered_around_every_row_and_live_terminal() {
        let shell: Terminal = serde_json::from_value(serde_json::json!({"address": "t1", "state": "live", "labels": {"ktrlr.terminal": "claude-2"}})).unwrap();
        let rows = [agent("claude", "claude", AgentState::Closed, 1), agent("pi", "pi", AgentState::Running, 2)];
        assert_eq!(free_name(&rows, &[], "codex"), "codex");
        assert_eq!(free_name(&rows, &[], "claude"), "claude-2", "a closed agent keeps its name");
        assert_eq!(free_name(&rows, &[shell], "claude"), "claude-3", "a live terminal of that name counts too");
    }

    #[test]
    fn an_open_brings_back_the_newest_agent_of_the_driver_that_does_not_run_and_never_one_that_runs() {
        let rows = [
            agent("claude", "claude", AgentState::Closed, 1),
            agent("claude-2", "claude", AgentState::Closed, 3),
            agent("pi", "pi", AgentState::Closed, 4),
            agent("claude-3", "claude", AgentState::Running, 5),
        ];
        let runs = |row: &AgentRecord| row.state == AgentState::Running;
        assert_eq!(reopened(&rows, "claude", None, &runs).map(|r| r.name), Some("claude-2".into()));
        assert_eq!(reopened(&rows, "pi", None, &runs).map(|r| r.name), Some("pi".into()));
        assert_eq!(reopened(&rows, "codex", None, &runs), None);
        assert_eq!(reopened(&rows, "claude", Some("claude-id"), &runs).map(|r| r.name), Some("claude".into()), "the one that holds the conversation a call names");
        assert_eq!(reopened(&rows, "claude", Some("claude-3-id"), &runs), None, "one that runs is not reopened, and a conversation no idle agent holds opens a new agent");
        assert_eq!(reopened(&rows[3..], "claude", None, &runs), None);
        let nothing_runs = |_: &AgentRecord| false;
        assert_eq!(reopened(&rows[3..], "claude", None, &nothing_runs).map(|r| r.name), Some("claude-3".into()), "a Conversation View agent whose process is gone is one that does not run");
    }

    #[test]
    fn the_oldest_open_agent_is_main_and_the_rest_are_extras_for_the_clients_that_read_slots() {
        let rows = [agent("claude", "claude", AgentState::Closed, 1), agent("pi", "pi", AgentState::Running, 2), agent("codex", "codex", AgentState::Stopped, 3)];
        assert_eq!((legacy_slot(&rows, "pi"), legacy_slot(&rows, "codex"), legacy_slot(&rows, "claude")), ("main", "extra", "extra"));
    }

    #[test]
    fn a_record_shows_the_oldest_open_agent_as_the_sessions_and_the_others_as_conversations() {
        let mut oldest = agent("claude", "claude", AgentState::Running, 1);
        oldest.view = "conversation".into();
        oldest.model = Some("opus".into());
        let mut other = agent("pi", "pi", AgentState::Running, 2);
        other.mode = Some("plan".into());
        let closed = agent("codex", "codex", AgentState::Closed, 3);
        let mut record = sessions::new_session("s-1".into(), "n".into(), "/w".into(), String::new(), false, Map::new(), Timestamp(1));
        record.props.insert("ktrlr.view".into(), Value::String("stale".into()));
        record.props.insert("mine".into(), Value::Bool(true));
        legacy_record(&mut record, &[oldest.clone(), other, closed]);
        assert_eq!((record.launch.agent.as_deref(), record.agent_session_id.as_deref()), (Some("claude"), Some("claude-id")));
        assert_eq!(record.props["ktrlr.view"], "conversation");
        assert_eq!((record.props["ktrlr.model"].as_str(), record.props.get("ktrlr.mode"), record.props["mine"].as_bool()), (Some("opus"), None, Some(true)));
        assert_eq!(record.props["conversations"]["pi"]["agent_session_id"], "pi-id");
        assert_eq!((record.props["conversations"]["pi"]["mode"].as_str(), record.props["conversations"]["pi"]["driver"].as_str()), (Some("plan"), Some("pi")));
        assert!(record.props["conversations"].get("codex").is_none() && record.props["conversations"].get("claude").is_none());

        let mut terminal = oldest;
        terminal.view = "terminal".into();
        legacy_record(&mut record, &[terminal]);
        assert!(record.props.get("ktrlr.view").is_none() && record.props.get("conversations").is_none(), "an agent in its terminal sets no view, and no one else is an extra");
        legacy_record(&mut record, &[]);
        assert_eq!((record.launch.agent, record.agent_session_id), (None, None));
    }
}
