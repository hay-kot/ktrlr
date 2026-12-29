//! Coding sessions, the agent layer's unit of work: a folder on one machine
//! (a clone the daemon made, or one it adopted) and the herdr-core terminals
//! labeled with the session's id. This crate keeps the records and does the
//! git work; the terminals stay in core and the daemon reads them live.
//!
//! Naming, recycling and remote matching follow Hive's session service.

pub mod asks;
pub mod context;
pub mod cow;
pub mod discover;
pub mod git;
pub mod input;
mod model;
pub mod name;
pub mod notifications;
pub mod pr;
pub mod push;
pub mod queue;
pub mod remote;
pub mod screen;
pub mod share_actions;
pub mod share_decisions;
pub mod ship;
mod store;
pub mod tags;
pub mod view;
pub mod worktree;

pub use ktrlr_kernel::LOCAL_MACHINE;
pub use ktrlr_kernel::pins::PinKey;

/// The machine a core address belongs to: `box` for `box/t7`, local for `t7`.
pub fn machine_of(address: &str) -> &str {
    address.split_once('/').map_or(LOCAL_MACHINE, |(machine, _)| machine)
}

pub use git::{GitRunner, Risk};
pub use model::{AgentRecord, AgentState, Identity, ItemKind, KIND_ONLY, Kind, Launch, Pin, PinKind, ScheduleState, Session, SessionError, State, TagCount, Timestamp};
pub use notifications::{NewNotification, Notification, NotificationEvent, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich};
pub use push::PushPhone;
pub use queue::{QueueState, QueuedPrompt, SENT_KEPT_MS};
pub use store::{ItemKey, SessionStore, new_id, new_session, new_uuid, random_chars};
pub use tags::TagChanges;

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_names_its_machine() {
        assert_eq!(super::machine_of("t7"), "local");
        assert_eq!(super::machine_of("box/t7"), "box");
    }
}
