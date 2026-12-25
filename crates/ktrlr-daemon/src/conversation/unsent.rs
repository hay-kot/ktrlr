//! The messages an agent never took, kept on the session's machine until the person sends them again. The agent's own
//! transcript does not have them, so without this a restart of the agent or the daemon would lose the person's words.

use std::path::PathBuf;

use ktrlr_ops::agent::conversation::Item;

use super::{Agent, ConvKey, entry};
use crate::{Inner, State};

fn folder(inner: &Inner, session: &str) -> PathBuf {
    inner.options.paths.data_home.join("unsent-messages").join(session)
}

fn file(inner: &Inner, key: &ConvKey) -> PathBuf {
    let safe: String = key.agent.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    folder(inner, &key.session).join(format!("{safe}.json"))
}

/// Writes the conversation's unsent messages as they are now.
pub(super) fn keep(inner: &Inner, state: &State, key: &ConvKey) {
    let Some(conversation) = state.conversations.by_key.get(key) else { return };
    let path = file(inner, key);
    let kept = if conversation.not_sent.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        let messages = serde_json::to_vec(&conversation.not_sent).expect("items are JSON");
        crate::platform::create_private_dir(&folder(inner, &key.session)).and_then(|()| crate::paths::write_atomic_private(&path, &messages))
    };
    if let Err(e) = kept {
        tracing::warn!(conversation = %key.address(), "cannot keep the messages that were not sent: {e}");
    }
}

/// Puts the messages an earlier process or daemon kept back in the conversation.
pub(super) fn bring_back(inner: &Inner, key: &ConvKey, agent: Agent) {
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

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
