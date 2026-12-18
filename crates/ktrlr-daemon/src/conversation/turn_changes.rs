//! What each conversation turn changed in its session's checkout. A turn begins and ends with a snapshot of the work
//! tree (`gitdiff::Repo::snapshot`), and the files that differ between the two are the turn's.
//!
//! The agent's own edit calls would be cheaper, but they miss what it changes through its shell (a formatter, `sed`,
//! codegen, `git mv`) and give the Diff pane no base to compare with. The price: the person's own edits during a turn,
//! or another agent's in the same checkout, count as the turn's too.
//!
//! Kept on the session's machine, so the cards survive a restart of the daemon. The snapshots themselves are trees no
//! ref names, which `git gc` removes after its prune time: an old card keeps its files, and its diff says it is gone.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitdiff::{Base, GitError, Repo, Target};
use ktrlr_ops::agent::conversation::TurnChanges;
use ktrlr_proto::Topic;
use serde::{Deserialize, Serialize};
use sessions::Kind;

use super::{Agent, ConvKey, entry, in_turn, now_ms, view_of};
use crate::{Inner, State};

/// Turns kept for each conversation, the newest.
const KEPT_TURNS: usize = 100;
/// Files a turn lists; `TurnChanges::changed` counts them all.
const LISTED_FILES: usize = 200;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Turns {
    /// The snapshot the running turn began from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open: Option<Open>,
    #[serde(default)]
    pub(super) done: Vec<TurnChanges>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Open {
    from: String,
    started_at: u64,
}

/// The checkout of session `id`; None for a chat or a session without a folder.
fn checkout(state: &State, id: &str) -> Option<PathBuf> {
    let session = state.sessions.get(id).ok()?;
    let path = PathBuf::from(&session.path);
    (session.kind != Kind::Chat && !session.path.trim().is_empty() && path.is_dir()).then_some(path)
}

fn snapshot(dir: &Path) -> Option<String> {
    match Repo::new(dir).snapshot() {
        Ok(tree) => Some(tree),
        Err(GitError::NotARepository) => None,
        Err(e) => {
            tracing::warn!(dir = %dir.display(), "cannot snapshot the checkout for a turn's changes: {e}");
            None
        }
    }
}

/// The snapshot a turn that a send starts now begins from, taken with no lock held and before the agent has the
/// message, so none of its edits can come first. None while a turn runs: the message joins it. A turn that ended where
/// `settle` did not see it (a stopped session) ends here, at the same snapshot.
pub(super) fn before_send(inner: &Arc<Inner>, key: &ConvKey) -> Option<String> {
    let dir = {
        let state = inner.state();
        if state.conversations.by_key.get(key).is_some_and(|c| in_turn(c.status)) {
            return None;
        }
        checkout(&state, &key.session)?
    };
    let from = snapshot(&dir)?;
    let mut state = inner.state();
    let stale = state.conversations.by_key.get_mut(key).filter(|c| !in_turn(c.status)).and_then(|c| c.turns.open.take());
    if let Some(open) = stale {
        finish(inner, &mut state, key, &dir, open, from.clone(), now_ms());
    }
    Some(from)
}

/// Opens the turn a send began at `at`, from the snapshot `before_send` took.
pub(super) fn begin(conversation: &mut super::Conversation, from: Option<String>, at: u64) {
    if let Some(from) = from {
        conversation.turns.open = Some(Open { from, started_at: at });
    }
}

/// Opens a turn the agent began on its own at `at` (no send), from a snapshot taken now in the background. The agent
/// may edit before the snapshot is in, and those edits then miss the card: there was no moment before the turn to
/// take it at.
pub(super) fn begin_unsent(inner: &Arc<Inner>, state: &State, key: &ConvKey, at: u64) {
    let Some(dir) = checkout(state, &key.session) else { return };
    let address = key.address();
    let (inner, key) = (Arc::clone(inner), key.clone());
    let spawned = std::thread::Builder::new().name("turn-snapshot".into()).spawn(move || {
        let Some(from) = snapshot(&dir) else { return };
        let mut state = inner.state();
        let Some(conversation) = state.conversations.by_key.get_mut(&key) else { return };
        if in_turn(conversation.status) && conversation.turn_started_at == Some(at) && conversation.turns.open.is_none() {
            conversation.turns.open = Some(Open { from, started_at: at });
            keep(&inner, &state, &key);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(conversation = %address, "cannot snapshot the checkout for a turn's changes: {e}");
    }
}

/// Ends the open turn of a conversation that left its turn: its closing snapshot and diff run in the background, and
/// the card goes out when they are in.
pub(super) fn settle(inner: &Arc<Inner>, state: &mut State, key: &ConvKey) {
    let Some(open) = state.conversations.by_key.get_mut(key).filter(|c| !in_turn(c.status)).and_then(|c| c.turns.open.take()) else { return };
    keep(inner, state, key);
    let Some(dir) = checkout(state, &key.session) else { return };
    let ended_at = now_ms();
    let (inner, key) = (Arc::clone(inner), key.clone());
    let spawned = std::thread::Builder::new().name("turn-snapshot".into()).spawn(move || {
        let Some(to) = snapshot(&dir) else { return };
        let mut state = inner.state();
        finish(&inner, &mut state, &key, &dir, open, to, ended_at);
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot snapshot the checkout for a turn's changes: {e}");
    }
}

/// Adds the turn from `open` to snapshot `to`, when it changed anything. Git runs under the state lock here, so
/// callers reach it only after a turn: once per turn, and the diff of two trees reads no work tree.
fn finish(inner: &Arc<Inner>, state: &mut State, key: &ConvKey, dir: &Path, open: Open, to: String, ended_at: u64) {
    let target = Target { base: Base::Turn, before: Some(open.from.clone()), after: Some(to.clone()), ..Target::default() };
    let files = match Repo::new(dir).changes(&target) {
        Ok((changes, _)) => changes.files,
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read what a turn changed: {e}");
            return;
        }
    };
    if files.is_empty() {
        return;
    }
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    let turn = TurnChanges {
        started_at: open.started_at,
        ended_at,
        before: open.from,
        after: to,
        changed: files.len() as u32,
        additions: files.iter().map(|f| f.additions).sum(),
        deletions: files.iter().map(|f| f.deletions).sum(),
        files: files.into_iter().take(LISTED_FILES).collect(),
    };
    let done = &mut conversation.turns.done;
    done.push(turn);
    if done.len() > KEPT_TURNS {
        done.drain(..done.len() - KEPT_TURNS);
    }
    keep(inner, state, key);
    publish(state, key);
}

/// The conversation's view with its turns and without its items, which `publish_changed` leaves out.
fn publish(state: &mut State, key: &ConvKey) {
    let Ok(view) = view_of(state, key, super::agent_word(state, key), false) else { return };
    let mut data = serde_json::to_value(view).expect("a view is JSON");
    data.as_object_mut().expect("a view is an object").remove("items");
    state.hub.publish(Topic::Sessions, "conversation.changed", data);
}

fn folder(inner: &Inner, session: &str) -> PathBuf {
    inner.options.paths.data_home.join("turn-changes").join(session)
}

fn file(inner: &Inner, key: &ConvKey) -> PathBuf {
    let safe: String = key.agent.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    folder(inner, &key.session).join(format!("{safe}.json"))
}

pub(super) fn keep(inner: &Inner, state: &State, key: &ConvKey) {
    let Some(conversation) = state.conversations.by_key.get(key) else { return };
    let bytes = serde_json::to_vec(&conversation.turns).expect("turns are JSON");
    let kept = crate::platform::create_private_dir(&folder(inner, &key.session)).and_then(|()| crate::paths::write_atomic_private(&file(inner, key), &bytes));
    if let Err(e) = kept {
        tracing::warn!(conversation = %key.address(), "cannot keep what the turns changed: {e}");
    }
}

/// Puts back the turns an earlier daemon kept.
pub(super) fn bring_back(inner: &Inner, key: &ConvKey, agent: Agent) {
    let Ok(bytes) = std::fs::read(file(inner, key)) else { return };
    let turns: Turns = match serde_json::from_slice(&bytes) {
        Ok(turns) => turns,
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read what the turns changed: {e}");
            return;
        }
    };
    let mut state = inner.state();
    let conversation = entry(&mut state, key, agent);
    if conversation.turns.open.is_none() && conversation.turns.done.is_empty() {
        conversation.turns = turns;
    }
}

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
