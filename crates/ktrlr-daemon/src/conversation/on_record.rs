//! The mode, model and effort that an agent has on record for its conversation, kept on the session's machine. An agent such as OpenCode
//! files its settings only with a message, so a pick that no message used is gone when its process ends, and its terminal can change the
//! others. Back from the terminal, a setting in the agent's row that equals the one on record was used, and the agent's own wins. Any other
//! is the person's pick, and ktrlr asks for it again. So what is not known for certain is not on record.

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
}

fn folder(inner: &Inner, session: &str) -> PathBuf {
    inner.options.paths.data_home.join("settings-on-record").join(session)
}

fn file(inner: &Inner, key: &ConvKey) -> PathBuf {
    folder(inner, &key.session).join(format!("{}.json", safe_name(key)))
}

/// A record that cannot be written goes: an older one could name a pick that no message used.
pub(super) fn keep(inner: &Inner, key: &ConvKey, record: &OnRecord) {
    let bytes = serde_json::to_vec(record).expect("settings are JSON");
    if let Err(e) = crate::platform::create_private_dir(&folder(inner, &key.session)).and_then(|()| crate::paths::write_atomic_private(&file(inner, key), &bytes)) {
        tracing::warn!(conversation = %key.address(), "cannot keep the settings the agent has on record: {e}");
        let _ = std::fs::remove_file(file(inner, key));
    }
}

/// What the agent of `key` has on record for `conversation`, whose file goes: a pick made while the agent opens its session again must not be
/// taken for one it used. Nothing while the file cannot go.
pub(super) fn take(inner: &Inner, key: &ConvKey, conversation: Option<&str>) -> Values {
    let path = file(inner, key);
    let Ok(bytes) = std::fs::read(&path) else { return Values::default() };
    if let Err(e) = std::fs::remove_file(&path) {
        tracing::warn!(conversation = %key.address(), "cannot drop the settings the agent had on record: {e}");
        return Values::default();
    }
    match serde_json::from_slice::<OnRecord>(&bytes) {
        Ok(record) if Some(record.conversation.as_str()) == conversation => record.values,
        Ok(_) => Values::default(),
        Err(e) => {
            tracing::warn!(conversation = %key.address(), "cannot read the settings the agent had on record: {e}");
            Values::default()
        }
    }
}

/// Removes what is kept for a session that goes.
pub(super) fn forget(inner: &Inner, session: &str) {
    let _ = std::fs::remove_dir_all(folder(inner, session));
}
