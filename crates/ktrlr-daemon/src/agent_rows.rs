//! The agents of a session or chat. The `session_agents` rows are the one record of them (no-main-agent design,
//! `.hive/design-docs/2026-12-16-no-main-agent.md`): each agent has a name, a command, a conversation, a view and a
//! state, and the daemon opens, closes, stops, starts, revives and switches an agent by its row.

use std::sync::Arc;

use core_client::types::Terminal;
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;
use sessions::view::{AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, ENDING_VIEW_LABEL, ROLE_LABEL, Role, TERMINAL_LABEL};
use sessions::{AgentRecord, AgentState, Identity, Session, State as SessionState};

use crate::conversation::{ConvKey, cut_switch};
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

/// The agent a person acted on last: the one that is not closed with the newest `active_at`, else the newest of the closed ones. It stands in
/// for a call that names no agent where the daemon acts for a person (a program for an open, the signature of a review) and an error that lists
/// the agents would help no one.
pub(crate) fn last_active(rows: &[AgentRecord]) -> Option<&AgentRecord> {
    let newest = |row: &&AgentRecord| (row.active_at, row.created_at);
    rows.iter().filter(|row| row.state != AgentState::Closed).max_by_key(newest).or_else(|| rows.iter().max_by_key(newest))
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
    put_in(&mut inner.state(), session, row)
}

/// As `put`, for an agent that somebody opens: it is active from now on.
pub(crate) fn put_opened(inner: &Arc<Inner>, session: &str, row: &AgentRecord) -> Result<(), RpcError> {
    let mut state = inner.state();
    if self::row(&state, session, &row.name).is_ok_and(|before| before.state != AgentState::Running) {
        cut_switch::opened_again(&mut state, &ConvKey::new(session, &row.name));
    }
    let active_at = state.starts.takeovers.active_at(session, &row.name);
    put_in(&mut state, session, &AgentRecord { active_at, ..row.clone() })
}

fn put_in(state: &mut State, session: &str, row: &AgentRecord) -> Result<(), RpcError> {
    let record = state.sessions.get(session).map_err(store_error)?;
    let before = state.sessions.agent(session, &row.name).ok().and_then(|agent| agent.conversation);
    state.sessions.upsert_agent(row).map_err(store_error)?;
    crate::share::conversation_moved(state, session, &row.name, before.as_deref(), row.conversation.as_deref());
    crate::agent_sessions::publish(state, &record, "session.updated");
    // An agent that is opened again can have a late answer that waits for it.
    state.asks.wake.notify();
    Ok(())
}

/// Changes agent `name` of the session through `change`, stamps it as just active (but see `Takeovers`) and tells clients. Answers the row as it is now.
pub(crate) fn change(inner: &Arc<Inner>, session: &str, name: &str, change: impl FnOnce(&mut AgentRecord)) -> Result<AgentRecord, RpcError> {
    change_in(&mut inner.state(), session, name, change)
}

fn change_in(state: &mut State, session: &str, name: &str, change: impl FnOnce(&mut AgentRecord)) -> Result<AgentRecord, RpcError> {
    let mut record = state.sessions.get(session).map_err(store_error)?;
    let mut agent = state.sessions.agent(session, name).map_err(store_error)?;
    let before = agent.conversation.clone();
    change(&mut agent);
    let now = Timestamp::now();
    // `adopt_live` tells by it which daemon closed an agent.
    agent.active_at = if agent.state == AgentState::Closed { now } else { state.starts.takeovers.active_at(session, name) };
    record.updated_at = now;
    state.sessions.upsert_agent(&agent).map_err(store_error)?;
    state.sessions.save(&record).map_err(store_error)?;
    crate::share::conversation_moved(state, session, name, before.as_deref(), agent.conversation.as_deref());
    crate::agent_sessions::publish(state, &record, "session.updated");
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
    close_after(inner, session, name, |_| Ok(()))
}

/// As `close`, for the old agent of a `session.switch` to `new`. It fails when `new` closed meanwhile: the old agent is all there is then.
pub(crate) fn close_replaced(inner: &Arc<Inner>, session: &str, name: &str, new: &str) -> Result<(), RpcError> {
    close_after(inner, session, name, |state| {
        if row(state, session, new)?.state == AgentState::Closed {
            return Err(crate::agent_launches::ended_meanwhile());
        }
        state.starts.takeovers.old_closes(session, name);
        Ok(())
    })
}

fn close_after(inner: &Arc<Inner>, session: &str, name: &str, first: impl FnOnce(&mut State) -> Result<(), RpcError>) -> Result<(), RpcError> {
    let mut state = inner.state();
    first(&mut state)?;
    change_in(&mut state, session, name, |agent| {
        agent.state = AgentState::Closed;
        agent.view = AgentView::Terminal.as_str().to_owned();
    })?;
    drop(state);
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
    let runs = || row(&inner.state(), &ended.session, &ended.name).is_ok_and(|agent| agent.state == AgentState::Running && !in_conversation(&agent));
    if !runs() {
        return;
    }
    // The news can be late: the agent may have a new terminal by now, which the watcher has not seen, or be on its way to one. Whoever
    // starts it then also looks after a start that fails.
    let Some(starting) = crate::conversation::hold_unless_launch(inner, &ended.session, &ended.name) else { return };
    if !crate::agent_sessions::lacks_agent_terminal(inner, &ended.session, &ended.name) || !runs() {
        return;
    }
    let closed = close(inner, &ended.session, &ended.name).is_ok();
    drop(starting);
    if closed {
        tracing::info!(session = %ended.session, agent = %ended.name, "an agent's terminal ended: its agent is closed");
        crate::agent_sessions::after_close(inner, &ended.session);
    }
}

/// The agents that run in a terminal according to their rows while `live`, the session's terminals in core, has none for them: they exited
/// and the watcher has not said so yet. A call that acts on the session's agents settles this first.
pub(crate) fn without_terminal(state: &State, session: &str, live: &[Terminal]) -> Vec<String> {
    let running = rows(state, session).into_iter().filter(|row| row.state == AgentState::Running && !in_conversation(row));
    running.filter(|row| crate::agent_sessions::agent_terminal(live, &row.name).is_none()).map(|row| row.name).collect()
}

/// Closes an agent that `without_terminal` names.
pub(crate) fn close_exited(inner: &Arc<Inner>, session: &str, agent: &str) {
    if close(inner, session, agent).is_ok() {
        tracing::info!(session, agent, "an agent's terminal is gone: its agent is closed");
    }
}

/// Stops every agent of the session that runs: a start brings each of them back. Answers their names.
pub(crate) fn stop_running(state: &mut State, session: &str) -> Vec<String> {
    set_all(state, session, AgentState::Running, AgentState::Stopped)
}

/// Closes the new agent of a switch that a stop cut off. For the start or open of a stopped session, before it looks at the rows: the old
/// agent goes on.
pub(crate) fn close_cut_off(inner: &Arc<Inner>, session: &str) -> Result<(), RpcError> {
    let cut_off = |state: &State| {
        let rows = rows(state, session);
        rows.iter().filter(|row| cut_switch::is_unfinished(row, &rows)).map(|row| row.name.clone()).collect::<Vec<_>>()
    };
    let found = cut_off(&inner.state());
    for new in found {
        // The switch can still close the old agent until this lock. Then the new one is all there is, and stays.
        close_when(inner, session, &new, |state| cut_off(state).contains(&new))?;
    }
    Ok(())
}

/// Closes the new agent of a switch that came back after a stop. Not one that a start or an open brought back, and not the only agent there
/// is: a start of the session then has none to run.
pub(crate) fn close_stopped_new(inner: &Arc<Inner>, session: &str, new: &str) -> Result<(), RpcError> {
    close_when(inner, session, new, |state| {
        let rows = rows(state, session);
        state.starts.takeovers.has_new(session, new)
            && rows.iter().any(|row| row.name == new && row.state == AgentState::Stopped)
            && rows.iter().any(|row| row.name != new && row.state != AgentState::Closed)
    })
}

/// As `close`, when `wanted` still says so under the lock that closes the row.
fn close_when(inner: &Arc<Inner>, session: &str, name: &str, wanted: impl Fn(&State) -> bool) -> Result<(), RpcError> {
    let closed = close_after(inner, session, name, |state| if wanted(state) { Ok(()) } else { Err(crate::agent_launches::ended_meanwhile()) });
    if closed.is_err() && wanted(&inner.state()) { closed } else { Ok(()) }
}

/// Runs again every agent of the session that was stopped, as a start does. Answers their names.
pub(crate) fn run_stopped(state: &mut State, session: &str) -> Vec<String> {
    let running = set_all(state, session, AgentState::Stopped, AgentState::Running);
    // Answers that came while the session was stopped wait for these agents.
    state.asks.wake.notify();
    running
}

fn set_all(state: &mut State, session: &str, from: AgentState, to: AgentState) -> Vec<String> {
    let mut moved = Vec::new();
    for agent in rows(state, session).into_iter().filter(|agent| agent.state == from) {
        let now = state.starts.takeovers.active_at(session, &agent.name);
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
        if terminal.labels.contains_key(ENDING_VIEW_LABEL) || state.starts.is_replaced(terminal) {
            continue;
        }
        // The agent's own terminal in core can call before the watcher decided about it, and only a running row speaks for it.
        if state.starts.left_behind(terminal) && !known.iter().any(|row| &row.name == name && row.state == AgentState::Running) {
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
        let before = known.iter().find(|row| row.name == next.name).and_then(|row| row.conversation.clone());
        crate::share::conversation_moved(state, &session.id, &next.name, before.as_deref(), next.conversation.as_deref());
        known.retain(|row| row.name != next.name);
        known.push(next);
        changed = true;
    }
    changed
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
    fn the_agent_active_last_that_is_not_closed_stands_in_for_a_call_that_names_none() {
        let mut older = agent("claude", "claude", AgentState::Running, 1);
        older.active_at = Timestamp(9);
        let rows = [older, agent("pi", "pi", AgentState::Running, 2), agent("codex", "codex", AgentState::Closed, 3)];
        assert_eq!(last_active(&rows).map(|row| row.name.as_str()), Some("claude"));
        assert_eq!(last_active(&rows[1..]).map(|row| row.name.as_str()), Some("pi"), "a closed agent is passed over");
        assert_eq!(last_active(&rows[2..]).map(|row| row.name.as_str()), Some("codex"), "unless it is all there is");
        assert_eq!(last_active(&[]), None);
    }
}
