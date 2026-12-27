//! Notification records: alerts for the person about agents, tasks, mods and the system, as the daemon stores and answers them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// How many rows the history keeps. An append past it drops the oldest.
pub const KEEP: i64 = 1000;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

text_enum! {
    /// What raised the notification.
    NotificationKind { Agent => "agent", Task => "task", Mod => "mod", System => "system", Inbox => "inbox" }
}

text_enum! {
    /// `needs` asks the person to act; `info` only tells; `error` says something failed and `success` that something worked, and neither asks the person to act.
    NotificationLevel { Info => "info", Needs => "needs", Error => "error", Success => "success" }
}

text_enum! {
    /// Why the row exists.
    NotificationEvent { NeedsYou => "needs_you", Finished => "finished", Stopped => "stopped", Raised => "raised" }
}

/// What a notification is about, on the target's machine: bare ids, no machine prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotificationTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The agent of `session` it is about, by its name in the session. None for a row about the session as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The inbox a card arrived in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<String>,
    /// The card in `inbox`. None for a row about several cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

impl NotificationTarget {
    pub fn is_empty(&self) -> bool {
        self.session.is_none() && self.agent.is_none() && self.terminal.is_none() && self.task.is_none() && self.inbox.is_none() && self.item.is_none()
    }

    pub fn session(id: impl Into<String>) -> Self {
        NotificationTarget { session: Some(id.into()), ..Self::default() }
    }
}

/// One row of the history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Notification {
    pub id: i64,
    /// The machine of the target: `local` for the daemon's own.
    pub machine: String,
    pub at: Timestamp,
    pub kind: NotificationKind,
    pub level: NotificationLevel,
    pub event: NotificationEvent,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// What raised it, such as `ktrl` or a mod's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(flatten)]
    pub target: NotificationTarget,
    /// The one app that shows it. Absent when every app does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_to: Option<String>,
    /// The page a click opens. Absent when the row has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    /// When the person read it. Absent while unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<Timestamp>,
}
