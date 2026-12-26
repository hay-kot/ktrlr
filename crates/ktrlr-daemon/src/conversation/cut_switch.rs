//! A `session.switch` that a restart cut off. Until the switch is over, the new agent's terminal (`REPLACES_LABEL`) or its hosted process
//! (`host::Meta::replaces`) names the agent it takes over from, so that the next daemon knows that only one of the two may run on: the old
//! one while its row is not closed, the new one after that. Two agents with no such mark both go on.

use std::path::PathBuf;

use core_client::types::Terminal;
use ktrlr_kernel::Timestamp;
use sessions::AgentRecord;
use sessions::view::SESSION_LABEL;

use super::*;

/// The agent a new one takes over from, as it was when the switch began.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Replaces {
    pub(crate) agent: String,
    /// The old agent's `active_at`. An agent that was opened again since has another one, and is no longer the one that was to end.
    active_at: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stays {
    Old,
    New,
    /// The rows do not say, so neither may end.
    Both,
}

impl Replaces {
    pub(super) fn of(old: &AgentRecord) -> Self {
        Replaces { agent: old.name.clone(), active_at: old.active_at.0 }
    }

    pub(crate) fn label(&self) -> String {
        format!("{}/{}", self.active_at, self.agent)
    }

    pub(crate) fn from_label(label: &str) -> Option<Self> {
        let (active_at, agent) = label.split_once('/')?;
        Some(Replaces { agent: agent.to_owned(), active_at: active_at.parse().ok()? })
    }

    pub(crate) fn who_stays(&self, rows: &[AgentRecord]) -> Stays {
        match rows.iter().find(|row| row.name == self.agent) {
            Some(old) if old.state == AgentState::Closed => Stays::New,
            Some(old) if old.active_at.0 == self.active_at => Stays::Old,
            _ => Stays::Both,
        }
    }

    /// The `active_at` of the new agent's row until something of it runs (`is_unfinished`).
    pub(super) fn new_active_at(&self) -> Timestamp {
        Timestamp(self.active_at + 1)
    }
}

/// Whether `new` is the row of a switch that did not get to close the old agent. Its times say so: no other write gives two rows of a session
/// one `created_at` and an `active_at` this close.
fn is_unfinished(new: &AgentRecord, rows: &[AgentRecord]) -> bool {
    let began_at = |old: &AgentRecord| old.created_at == new.created_at && Replaces::of(old).new_active_at() == new.active_at;
    new.state == AgentState::Running && rows.iter().any(|old| old.name != new.name && old.state == AgentState::Running && began_at(old))
}

/// Notes which switches an earlier daemon left unfinished. For the daemon's start, before this one can begin a switch, whose rows look the same.
pub(crate) fn note_unfinished(inner: &Inner) {
    let mut state = inner.state();
    let sessions = state.sessions.list().unwrap_or_default();
    let active = sessions.iter().filter(|session| session.state == SessionState::Active);
    let unfinished = active
        .flat_map(|session| {
            let rows = agent_rows::rows(&state, &session.id);
            rows.iter().filter(|row| is_unfinished(row, &rows)).map(|row| ConvKey::new(&row.session, &row.name)).collect::<Vec<_>>()
        })
        .collect();
    state.starts.unfinished = unfinished;
}

/// Closes the new agents of cut-off switches that nothing runs for. `runs` says whether something does for an agent in `view` after all: a
/// daemon that knows no such marks keeps both agents.
fn close_never_started(inner: &Arc<Inner>, view: AgentView, runs: impl Fn(&State, &AgentRecord) -> bool) {
    let cut_off: Vec<ConvKey> = {
        let state = inner.state();
        let is_cut_off = |key: &&ConvKey| {
            let rows = agent_rows::rows(&state, &key.session);
            rows.iter().any(|row| row.name == key.agent && agent_rows::view_of(row) == view && is_unfinished(row, &rows) && !runs(&state, row))
        };
        state.starts.unfinished.iter().filter(is_cut_off).cloned().collect()
    };
    for key in cut_off {
        close_new(inner, &key.session, &key.agent);
    }
}

/// Closes the row of a new agent that does not stay. It has no message yet, so nothing is lost with it.
pub(crate) fn close_new(inner: &Arc<Inner>, session: &str, agent: &str) {
    match agent_rows::close(inner, session, agent) {
        Ok(()) => tracing::info!(session, agent, "a restart cut off the switch to this agent: it is closed and the old one goes on"),
        Err(e) => tracing::warn!(session, agent, "cannot close the agent of a switch that a restart cut off: {}", e.message),
    }
}

/// Settles what is left of cut-off switches in the conversation view. For the daemon's start, after the hosted processes were taken over.
pub(super) fn settle_conversations(inner: &Arc<Inner>) {
    let has_process = |state: &State, row: &AgentRecord| state.conversations.by_key.get(&ConvKey::new(&row.session, &row.name)).is_some_and(|c| c.process.is_some());
    close_never_started(inner, AgentView::Conversation, has_process);
    for (path, handoff) in left_handoffs(inner, AgentView::Conversation) {
        let key = ConvKey::new(&handoff.session, &handoff.agent);
        let row = agent_rows::row(&inner.state(), &key.session, &key.agent);
        // A process that got it, or was about to, has it in its notes, and the replay shows it.
        if !host::was_sent_a_message(inner, &key)
            && let Some(agent) = row.ok().and_then(|row| Agent::stored(row.identity.as_ref()))
        {
            unsent::give_back(inner, &key, agent, &handoff.text, CUT_BY_RESTART);
        }
        remove_handoff(&path);
    }
}

/// As `settle_conversations`, for terminals: with the first list of all of core's, `live`.
pub(crate) fn settle_terminals(inner: &Arc<Inner>, live: &[Terminal]) {
    if !inner.state().starts.settles_switches() {
        return;
    }
    let terminal_of = |session: &str, agent: &str| {
        let own: Vec<Terminal> = live.iter().filter(|t| t.labels.get(SESSION_LABEL).is_some_and(|id| id == session)).cloned().collect();
        agent_sessions::agent_terminal(&own, agent).map(|t| t.address.clone())
    };
    close_never_started(inner, AgentView::Terminal, |_, row| terminal_of(&row.session, &row.name).is_some());
    for (path, handoff) in left_handoffs(inner, AgentView::Terminal) {
        match terminal_of(&handoff.session, &handoff.agent) {
            Some(address) => send_when_ready(inner, address, handoff.text, move || remove_handoff(&path)),
            None => remove_handoff(&path),
        }
    }
}

/// The first message of a switch's new agent, kept from before it starts until it has it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Handoff {
    session: String,
    agent: String,
    /// The agent it comes from.
    from: String,
    /// The daemon that sends it (`agent_launches::Starts`).
    daemon: String,
    kept_at: i64,
    text: String,
}

/// A daemon that knows no handoffs may have run since: an agent that worked on for this long does not get an old one.
const HANDOFF_KEPT: Duration = Duration::from_secs(60 * 60);

fn handoffs(inner: &Inner) -> PathBuf {
    inner.options.paths.data_home.join("handoffs")
}

fn handoff_file(inner: &Inner, key: &ConvKey) -> PathBuf {
    handoffs(inner).join(&key.session).join(format!("{}.json", sessions::new_uuid()))
}

/// Keeps handoff `text` for agent `key` and answers where. Best effort: without it only a restart at the wrong moment loses the message.
pub(super) fn keep_handoff(inner: &Inner, key: &ConvKey, from: &str, text: &str) -> PathBuf {
    let path = handoff_file(inner, key);
    let daemon = inner.state().starts.daemon().to_owned();
    let handoff = Handoff { session: key.session.clone(), agent: key.agent.clone(), from: from.to_owned(), daemon, kept_at: Timestamp::now().0, text: text.to_owned() };
    let bytes = serde_json::to_vec(&handoff).expect("a handoff is JSON");
    let kept = crate::platform::create_private_dir(&handoffs(inner).join(&key.session)).and_then(|()| crate::paths::write_atomic_private(&path, &bytes));
    if let Err(e) = kept {
        tracing::warn!(conversation = %key.address(), "cannot keep the handoff message: {e}");
    }
    path
}

pub(super) fn remove_handoff(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), "cannot remove a handoff message: {e}");
    }
}

pub(super) fn forget_handoffs(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(handoffs(inner).join(session));
}

/// The handoffs that an earlier daemon did not get to send to an agent in `view`. Removes those that nobody waits for: the new agent did not
/// stay, or the message is too old.
fn left_handoffs(inner: &Arc<Inner>, view: AgentView) -> Vec<(PathBuf, Handoff)> {
    let folders = std::fs::read_dir(handoffs(inner)).into_iter().flatten().flatten();
    let files = folders.filter_map(|folder| std::fs::read_dir(folder.path()).ok()).flatten().flatten().map(|file| file.path());
    let mut left = Vec::new();
    for path in files {
        let Some(handoff) = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<Handoff>(&bytes).ok()) else {
            remove_handoff(&path);
            continue;
        };
        let state = inner.state();
        if handoff.daemon == state.starts.daemon() {
            continue;
        }
        let rows = agent_rows::rows(&state, &handoff.session);
        drop(state);
        let old_closed = rows.iter().any(|row| row.name == handoff.from && row.state == AgentState::Closed);
        let new = rows.iter().find(|row| row.name == handoff.agent && row.state == AgentState::Running);
        let is_recent = Timestamp::now().0.saturating_sub(handoff.kept_at) < i64::try_from(HANDOFF_KEPT.as_nanos()).unwrap_or(i64::MAX);
        match new {
            // Terminals are settled later, and only then it is known which of the two agents stays.
            Some(new) if agent_rows::view_of(new) != view => {}
            Some(_) if old_closed && is_recent => left.push((path, handoff)),
            _ => remove_handoff(&path),
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, state: AgentState, active_at: i64) -> AgentRecord {
        AgentRecord { state, created_at: Timestamp(1), active_at: Timestamp(active_at), ..agent_rows::new_row("s-1", name, name, None, AgentView::Terminal) }
    }

    #[test]
    fn the_old_agent_stays_until_its_row_closes_and_one_opened_again_ends_nobody() {
        let replaces = Replaces::of(&agent("claude", AgentState::Running, 7));
        assert_eq!(Replaces::from_label(&replaces.label()).as_ref(), Some(&replaces));
        assert_eq!(Replaces::from_label("claude"), None);
        let stays = |old: AgentRecord| replaces.who_stays(&[old, agent("pi", AgentState::Running, 8)]);
        assert_eq!(stays(agent("claude", AgentState::Running, 7)), Stays::Old);
        assert_eq!(stays(agent("claude", AgentState::Closed, 9)), Stays::New);
        assert_eq!(stays(agent("claude", AgentState::Running, 20)), Stays::Both, "it was opened again after the switch");
        assert_eq!(replaces.who_stays(&[agent("pi", AgentState::Running, 8)]), Stays::Both, "its row is gone");
    }

    #[test]
    fn only_a_row_that_nothing_touched_since_its_switch_began_is_unfinished() {
        let unfinished = |old: AgentRecord, new: AgentRecord| is_unfinished(&new, &[old, new.clone()]);
        assert!(unfinished(agent("claude", AgentState::Running, 7), agent("pi", AgentState::Running, 8)));
        assert!(!unfinished(agent("claude", AgentState::Running, 7), agent("pi", AgentState::Running, 9)));
        assert!(!unfinished(agent("claude", AgentState::Closed, 7), agent("pi", AgentState::Running, 8)));
        assert!(!unfinished(agent("claude", AgentState::Running, 8), agent("pi", AgentState::Running, 7)));
    }
}
