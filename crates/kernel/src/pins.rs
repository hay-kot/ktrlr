//! Pins: the terminals and sessions a person keeps in the Pinned list, as the daemon stores and answers them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// What a pin points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PinKind {
    Terminal,
    Session,
}

impl PinKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PinKind::Terminal => "terminal",
            PinKind::Session => "session",
        }
    }

    pub fn parse(text: &str) -> Option<PinKind> {
        match text {
            "terminal" => Some(PinKind::Terminal),
            "session" => Some(PinKind::Session),
            _ => None,
        }
    }
}

/// A terminal or session kept in the Pinned list. The list order is the pin order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pin {
    /// The machine the target is on: `local` for the daemon's own.
    pub machine: String,
    pub kind: PinKind,
    /// The terminal's address or the session's id on that machine, without the machine prefix: `t7` or `s-1a2b`, not `box/t7`.
    pub target: String,
    pub pinned_at: Timestamp,
}

/// A pin's identity: machine, kind and target on that machine.
pub type PinKey<'a> = (&'a str, PinKind, &'a str);
