//! The inbox: items that sources bring in, the inboxes they sit in, and a seen mark per inbox.
//! This crate keeps them in SQLite, reads the workflow sheet files and maps GitHub search answers to items.
//! It starts no processes: the daemon polls the sources and writes what they return here.

pub mod github;
pub mod sheet;
mod store;

pub use store::{Counts, Cursor, InboxError, InboxStore, Item, ItemRow, Observation, Outcome, new_id};
