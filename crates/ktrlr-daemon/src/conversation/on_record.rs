//! The mode, model and effort that an agent has on record for its conversation, kept on the session's machine. An agent such as OpenCode
//! files its settings only with a message, so a pick that no message used is gone when its process ends, and its terminal can change the
//! others. Back from the terminal, a setting in the agent's row that equals the one on record was used, and the agent's own wins. Any other
//! is the person's pick, and ktrlr asks for it again. So what is not known for certain is not on record.
//!
//! The settings that gave way stay in the file until the conversation is open again. An agent that lost the conversation opens a new one,
//! which has nothing of the terminal's, and then ktrlr asks for them after all.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::ConvKey;
use super::unsent::safe_name;
use crate::Inner;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Values {
    pub(super) mode: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

impl Values {
    pub(super) fn each(&self) -> [&Option<String>; 3] {
        [&self.mode, &self.model, &self.effort]
    }

    pub(super) fn each_mut(&mut self) -> [&mut Option<String>; 3] {
        [&mut self.mode, &mut self.model, &mut self.effort]
    }

    /// Forgets each value that `other` does not have too.
    pub(super) fn keep_same(&mut self, other: &Values) {
        for (value, other) in self.each_mut().into_iter().zip(other.each()) {
            value.take_if(|value| other.as_ref() != Some(value));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OnRecord {
    pub(super) conversation: String,
    pub(super) values: Values,
    /// The settings that the agent's row gave up at the switch back from the terminal, until the conversation is open.
    #[serde(default)]
    pub(super) gave_way: Values,
}

fn folder(inner: &Inner, session: &str) -> PathBuf {
    inner.options.paths.data_home.join("settings-on-record").join(session)
}

fn file(inner: &Inner, key: &ConvKey) -> PathBuf {
    folder(inner, &key.session).join(format!("{}.json", safe_name(key)))
}

/// A record that cannot be written goes: an older one could name a pick that no message used. Answers whether no older one is left.
pub(super) fn keep(inner: &Inner, key: &ConvKey, record: &OnRecord) -> bool {
    let bytes = serde_json::to_vec(record).expect("settings are JSON");
    if let Err(e) = crate::platform::create_private_dir(&folder(inner, &key.session)).and_then(|()| crate::paths::write_atomic_private(&file(inner, key), &bytes)) {
        tracing::warn!(conversation = %key.address(), "cannot keep the settings the agent has on record: {e}");
        return std::fs::remove_file(file(inner, key)).is_ok() || !file(inner, key).exists();
    }
    true
}

fn read(inner: &Inner, key: &ConvKey) -> Option<OnRecord> {
    let bytes = std::fs::read(file(inner, key)).ok()?;
    serde_json::from_slice(&bytes).inspect_err(|e| tracing::warn!(conversation = %key.address(), "cannot read the settings the agent had on record: {e}")).ok()
}

/// The settings in `row` that the agent of `key` has on record for `conversation`, which its row then gives up. The record has none of them
/// from here on: a pick made while the agent opens its session again must not be taken for one it used. Nothing while the old record cannot go.
pub(super) fn take(inner: &Inner, key: &ConvKey, conversation: Option<&str>, row: &Values) -> Values {
    let Some(mut record) = read(inner, key).filter(|record| Some(record.conversation.as_str()) == conversation) else { return Values::default() };
    let mut values = std::mem::take(&mut record.values);
    values.keep_same(row);
    // A switch before the session was open again leaves what gave way at the one before it.
    for (gave_way, value) in record.gave_way.each_mut().into_iter().zip(values.each()) {
        if value.is_some() {
            gave_way.clone_from(value);
        }
    }
    if keep(inner, key, &record) { values } else { Values::default() }
}

/// The settings that gave way to the terminal's in `conversation`, while it is not open yet. A new conversation (none) gets them too.
pub(super) fn gave_way(inner: &Inner, key: &ConvKey, conversation: Option<&str>) -> Values {
    read(inner, key).filter(|record| conversation.is_none_or(|id| id == record.conversation)).map(|record| record.gave_way).unwrap_or_default()
}

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
