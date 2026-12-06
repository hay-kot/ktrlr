//! The inbox: items that sources bring in, the inboxes they sit in, and a seen mark per inbox.
//! This crate keeps them in SQLite, reads the workflow sheet files, maps GitHub search answers to items and reads what an exec command prints.
//! It starts no processes: the daemon polls the sources and writes what they return here.

pub mod classify;
pub mod exec;
pub mod github;
pub mod github_client;
pub mod graph;
pub mod route;
pub mod sheet;
mod store;

pub use store::{ARCHIVED_RETENTION_MS, Archive, EVENTS_PER_ITEM, Counts, Cursor, InboxError, InboxStore, Item, ItemEvent, ItemRow, Observation, Outcome, Pruned, new_id};
