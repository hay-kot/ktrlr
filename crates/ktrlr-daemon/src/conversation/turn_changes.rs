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

use super::{Agent, ConvKey, entry, now_ms, view_of};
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
    /// Turns that ended and wait for their closing snapshot. Whoever snapshots first takes one: the thread `settle`
    /// starts, or the next send, whose snapshot comes before the agent has its message, so the next turn's edits never
    /// land in this one's card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closing: Vec<Closing>,
    #[serde(default)]
    pub(super) done: Vec<TurnChanges>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Open {
    from: String,
    started_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Closing {
    open: Open,
    ended_at: u64,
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

/// A snapshot of the checkout as it is, taken with no lock held.
pub(super) fn now(inner: &Inner, key: &ConvKey) -> Option<String> {
    let dir = checkout(&inner.state(), &key.session)?;
    snapshot(&dir)
}

/// The snapshot a turn that a send starts now begins from, taken with no lock held and before the agent has the
/// message, so none of its edits can come first. None while a turn runs: the message joins it. Turns still waiting
/// for their closing snapshot end here, at the same snapshot, and so does a turn that ended where `settle` did not see
/// it (a session stopped mid-turn).
pub(super) fn before_send(inner: &Arc<Inner>, key: &ConvKey) -> Option<String> {
    let dir = {
        let state = inner.state();
        if state.conversations.by_key.get(key).is_some_and(super::Conversation::turn_runs) {
            return None;
        }
        checkout(&state, &key.session)?
    };
    let from = snapshot(&dir)?;
    let ended = {
        let mut state = inner.state();
        let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| !c.turn_runs()) else { return Some(from) };
        let stale = conversation.turns.open.take().map(|open| Closing { open, ended_at: now_ms() });
        let mut ended = std::mem::take(&mut conversation.turns.closing);
        ended.extend(stale);
        if !ended.is_empty() {
            keep(inner, &state, key);
        }
        ended
    };
    for closing in ended {
        finish(inner, key, &dir, closing, from.clone());
    }
    Some(from)
}

/// Drops the open turn of a conversation whose turn never began: the message that opened it went back as not sent.
pub(super) fn drop_open(conversation: &mut super::Conversation) {
    conversation.turns.open = None;
}

/// Opens the turn a send began at `at`, from the snapshot `before_send` took.
pub(super) fn begin(conversation: &mut super::Conversation, from: Option<String>, at: u64) {
    if let Some(from) = from {
        conversation.turns.open = Some(Open { from, started_at: at });
    }
}

/// Opens the turn that a message held through a replay begins at `at`. The snapshot from its send stays, when the replay ended no earlier turn
/// with it. Else `from` is the one taken again before the agent has the message. With neither, git failed, and a late snapshot that can miss
/// early edits is all that is left.
pub(super) fn begin_held(inner: &Arc<Inner>, state: &mut State, key: &ConvKey, from: Option<String>, at: u64) {
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    if conversation.turns.open.is_none() {
        begin(conversation, from, at);
    }
    if conversation.turns.open.is_some() {
        keep(inner, state, key);
    } else {
        begin_unsent(inner, state, key, at);
    }
}

/// Opens a turn that has no snapshot from before it, as one the agent began on its own at `at` (no send), from a snapshot taken now in the background. The agent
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
        if conversation.turn_runs() && conversation.turn_started_at == Some(at) && conversation.turns.open.is_none() {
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
    let Some(dir) = checkout(state, &key.session) else { return };
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| !c.turn_runs()) else { return };
    let Some(open) = conversation.turns.open.take() else { return };
    let started_at = open.started_at;
    conversation.turns.closing.push(Closing { open, ended_at: now_ms() });
    keep(inner, state, key);
    let (inner, key) = (Arc::clone(inner), key.clone());
    let spawned = std::thread::Builder::new().name("turn-snapshot".into()).spawn(move || {
        let Some(to) = snapshot(&dir) else { return };
        let closing = {
            let mut state = inner.state();
            let Some(closing) = state.conversations.by_key.get_mut(&key).and_then(|c| {
                let at = c.turns.closing.iter().position(|closing| closing.open.started_at == started_at)?;
                Some(c.turns.closing.remove(at))
            }) else {
                return;
            };
            keep(&inner, &state, &key);
            closing
        };
        finish(&inner, &key, &dir, closing, to);
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot snapshot the checkout for a turn's changes: {e}");
    }
}

/// Adds the turn that `closing` ended at snapshot `to`, when it changed anything. Takes the state lock only to add it:
/// the diff runs several git processes, and every daemon op would wait on them.
fn finish(inner: &Arc<Inner>, key: &ConvKey, dir: &Path, closing: Closing, to: String) {
    let Closing { open, ended_at } = closing;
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
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    let done = &mut conversation.turns.done;
    // Turns can finish out of order: a slow diff of one turn lands after the next turn's.
    let at = done.partition_point(|t| t.started_at <= turn.started_at);
    done.insert(at, turn);
    if done.len() > KEPT_TURNS {
        done.drain(..done.len() - KEPT_TURNS);
    }
    keep(inner, &state, key);
    publish(&mut state, key);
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
    if conversation.turns.open.is_none() && conversation.turns.closing.is_empty() && conversation.turns.done.is_empty() {
        conversation.turns = turns;
    }
}

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
