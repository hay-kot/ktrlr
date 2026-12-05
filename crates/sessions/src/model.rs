use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use ktrlr_tasks::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// In use: its name is taken and its terminals run.
    Active,
    /// Done with. A clone the daemon owns waits here to be reused by the next session of its repo.
    Recycled,
    /// Its checkout failed a check; it is never reused.
    Corrupted,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Recycled => "recycled",
            State::Corrupted => "corrupted",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(State::Active),
            "recycled" => Some(State::Recycled),
            "corrupted" => Some(State::Corrupted),
            _ => None,
        }
    }
}

/// A session's stored record. Its terminals are not part of it: they live in core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    pub id: String,
    pub name: String,
    /// The name as a slug: unique among active sessions.
    pub slug: String,
    /// The git remote it was cloned from; empty for a folder that is not a clone.
    pub remote: String,
    /// owner/repo from the remote, empty when there is none.
    pub repo: String,
    /// The checkout on this machine.
    pub path: String,
    /// The daemon cloned the folder, so it may reset and reuse it. A folder it adopted is never reset.
    pub owned: bool,
    pub state: State,
    /// Client-defined data. The store keeps it as given and never reads it.
    pub props: Map<String, Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Git(String),
    #[error("database is newer than this ktrl; update ktrl")]
    TooNew,
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}
