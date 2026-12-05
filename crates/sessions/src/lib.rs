//! Coding sessions, the agent layer's unit of work: a folder on one machine
//! (a clone the daemon made, or one it adopted) and the herdr-core terminals
//! labeled with the session's id. This crate keeps the records and does the
//! git work; the terminals stay in core and the daemon reads them live.
//!
//! Naming, recycling and remote matching follow Hive's session service.

pub mod discover;
pub mod git;
mod model;
pub mod name;
pub mod remote;
mod store;
pub mod view;
pub mod worktree;

/// The machine name a daemon gives its own records. Another machine's records
/// carry that machine's name once the local daemon reaches remote daemons.
pub const LOCAL_MACHINE: &str = "local";

pub use git::{GitRunner, Risk};
pub use model::{Launch, Session, SessionError, State, Timestamp};
pub use store::{SessionStore, new_id, new_session, random_chars};
