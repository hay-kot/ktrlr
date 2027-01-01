//! The messages an agent never took, kept on the session's machine until the person sends them again. The agent's own
//! transcript does not have them, so without this a restart of the agent or the daemon would lose the person's words.
//! Beside them, in a file of their own, the `!command` runs that wait for the message that carries them to the agent: an
//! older daemon reads the messages file as a list of messages only, so a run in it would come back as one.

use std::path::PathBuf;

use ktrlr_ops::agent::conversation::{Item, ItemKind, NotSent};
use serde::{Deserialize, Serialize};

use super::adapter::item;
use super::{Agent, ConvKey, entry, now_ms, shell};
use crate::{Inner, State};

fn folder(inner: &Inner, session: &str) -> PathBuf {
    inner.options.paths.data_home.join("unsent-messages").join(session)
}

fn file(inner: &Inner, key: &ConvKey) -> PathBuf {
    folder(inner, &key.session).join(format!("{}.json", safe_name(key)))
}

/// A `.` never comes out of `safe_name`, so this name is no agent's messages file.
fn runs_file(inner: &Inner, key: &ConvKey) -> PathBuf {
    folder(inner, &key.session).join(format!("{}.runs.json", safe_name(key)))
}

pub(super) fn safe_name(key: &ConvKey) -> String {
    key.agent.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect()
}

/// A run and its row: with no agent process, no log holds the row.
#[derive(Serialize, Deserialize)]
struct WaitingRun {
    run: shell::Run,
    row: Item,
}

/// Writes `bytes` to `path` in the session's private folder, or removes `path` when there is nothing to keep.
fn write_or_remove(inner: &Inner, session: &str, path: &PathBuf, bytes: Option<Vec<u8>>) -> std::io::Result<()> {
    match bytes {
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Some(bytes) => crate::platform::create_private_dir(&folder(inner, session)).and_then(|()| crate::paths::write_atomic_private(path, &bytes)),
    }
}

/// Writes the conversation's unsent messages and waiting runs as they are now.
pub(super) fn keep(inner: &Inner, state: &State, key: &ConvKey) {
    let Some(conversation) = state.conversations.by_key.get(key) else { return };
    let messages = (!conversation.not_sent.is_empty()).then(|| serde_json::to_vec(&conversation.not_sent).expect("items are JSON"));
    if let Err(e) = write_or_remove(inner, &key.session, &file(inner, key), messages) {
        tracing::warn!(conversation = %key.address(), "cannot keep the messages that were not sent: {e}");
    }
    let runs: Vec<WaitingRun> = conversation.pending_shell.iter().filter_map(|run| conversation.transcript.get(&run.row).map(|row| WaitingRun { run: run.clone(), row: row.clone() })).collect();
    let runs = (!runs.is_empty()).then(|| serde_json::to_vec(&runs).expect("runs are JSON"));
    if let Err(e) = write_or_remove(inner, &key.session, &runs_file(inner, key), runs) {
        tracing::warn!(conversation = %key.address(), "cannot keep the commands that wait for a message: {e}");
    }
}

/// Puts the messages and waiting runs an earlier process or daemon kept back in the conversation.
pub(super) fn bring_back(inner: &Inner, key: &ConvKey, agent: Agent) {
    bring_back_runs(inner, key, agent);
    let Ok(bytes) = std::fs::read(file(inner, key)) else { return };
    let items: Vec<Item> = match serde_json::from_slice(&bytes) {
        Ok(items) => items,
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read the messages that were not sent: {e}");
            return;
        }
    };
    let mut state = inner.state();
    let conversation = entry(&mut state, key, agent);
    if conversation.not_sent.is_empty() {
        conversation.not_sent = items;
        conversation.transcript.keep_images(&conversation.not_sent);
    }
}

/// The row goes in now; while the agent's history loads, the rows of waiting runs move after it.
fn bring_back_runs(inner: &Inner, key: &ConvKey, agent: Agent) {
    let Ok(bytes) = std::fs::read(runs_file(inner, key)) else { return };
    let runs: Vec<WaitingRun> = match serde_json::from_slice(&bytes) {
        Ok(runs) => runs,
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read the commands that wait for a message: {e}");
            return;
        }
    };
    let mut state = inner.state();
    let conversation = entry(&mut state, key, agent);
    if conversation.pending_shell.is_empty() {
        for WaitingRun { run, row } in runs {
            conversation.transcript.entry(&row.id, || row.clone());
            conversation.pending_shell.push(run);
        }
    }
}

/// Drops the runs that waited for a message of a conversation that is over: a new one must not carry the old one's output.
pub(super) fn forget_runs(inner: &Inner, key: &ConvKey) {
    if let Err(e) = write_or_remove(inner, &key.session, &runs_file(inner, key), None) {
        tracing::warn!(conversation = %key.address(), "cannot drop the commands that waited for a message: {e}");
    }
}

/// Puts `text`, which ktrlr was to send the agent, in the conversation as a message that was not sent, for the person to send. Answers
/// false when the conversation has it there already: a daemon that stopped after it gave it back left its copy to the next one.
pub(super) fn give_back(inner: &Inner, key: &ConvKey, agent: Agent, text: &str, reason: &str) -> bool {
    bring_back(inner, key, agent);
    let now = Some(now_ms());
    let not_sent = NotSent { reason: reason.to_owned(), hint: None, text: text.to_owned(), attachments: Vec::new() };
    let item = Item { text: text.to_owned(), started_at: now, ended_at: now, not_sent: Some(not_sent), ..item(format!("local-{}", sessions::new_uuid()), ItemKind::User) };
    let mut state = inner.state();
    let not_sent = &mut entry(&mut state, key, agent).not_sent;
    if not_sent.iter().any(|kept| kept.not_sent.is_some() && kept.text == text) {
        return false;
    }
    not_sent.push(item);
    keep(inner, &state, key);
    true
}

/// Whether the person has `text` as a message that was not sent in conversation `key`, on disk: for a daemon's start, before any view
/// loads it.
pub(super) fn holds(inner: &Inner, key: &ConvKey, text: &str) -> bool {
    let items: Vec<Item> = std::fs::read(file(inner, key)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    items.iter().any(|item| item.not_sent.is_some() && item.text == text)
}

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
