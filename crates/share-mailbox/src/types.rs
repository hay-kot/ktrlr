use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Nameplate(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Pake,
    Addr,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Pake => "pake",
            Phase::Addr => "addr",
        }
    }
}

/// How a side leaves a nameplate. The server forgets the nameplate in every case; `Scary` says a pairing failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    Happy,
    Scary,
    Lonely,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MailboxError {
    #[error("no such code")]
    Unknown,
    #[error("this code is already in use")]
    Crowded,
    #[error("the code expired")]
    Expired,
    #[error("the code server closed the code")]
    Closed,
    #[error("couldn't reach the code server: {0}")]
    Unreachable(String),
    #[error("the code server is busy, try again in a minute")]
    RateLimited,
}
