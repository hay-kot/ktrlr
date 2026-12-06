//! Coding sessions, the agent layer's unit of work: a folder on one machine
//! (a clone the daemon made, or one it adopted) and the herdr-core terminals
//! labeled with the session's id. This crate keeps the records and does the
//! git work; the terminals stay in core and the daemon reads them live.
//!
//! Naming, recycling and remote matching follow Hive's session service.

pub mod context;
pub mod discover;
pub mod git;
pub mod input;
mod model;
pub mod notifications;
pub mod name;
pub mod pr;
pub mod remote;
pub mod screen;
mod store;
pub mod tags;
pub mod view;
pub mod worktree;

/// The machine name a daemon gives its own records. Another machine's records
/// carry that machine's name once the local daemon reaches remote daemons.
pub const LOCAL_MACHINE: &str = "local";

/// The machine a core address belongs to: `box` for `box/t7`, local for `t7`.
pub fn machine_of(address: &str) -> &str {
    address.split_once('/').map_or(LOCAL_MACHINE, |(machine, _)| machine)
}

pub use git::{GitRunner, Risk};
pub use model::{ItemKind, KIND_ONLY, Kind, Launch, Pin, PinKind, ScheduleState, Session, SessionError, State, TagCount, Timestamp};
pub use notifications::{NewNotification, Notification, NotificationEvent, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich};
pub use tags::TagChanges;
pub use store::{ItemKey, PinKey, SessionStore, new_agent_session_id, new_id, new_session, random_chars};

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_names_its_machine() {
        assert_eq!(super::machine_of("t7"), "local");
        assert_eq!(super::machine_of("box/t7"), "box");
    }
}
