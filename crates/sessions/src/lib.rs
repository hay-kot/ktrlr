//! Coding sessions, the agent layer's unit of work: a folder on one machine
//! (a clone the daemon made, or one it adopted) and the herdr-core terminals
//! labeled with the session's id. This crate keeps the records and does the
//! git work; the terminals stay in core and the daemon reads them live.
//!
//! Naming, recycling and remote matching follow Hive's session service.

pub mod git;
mod model;
pub mod name;
pub mod remote;
mod store;
pub mod view;

pub use model::{Session, SessionError, State, Timestamp};
pub use store::{SessionStore, new_id, new_session, random_chars};
