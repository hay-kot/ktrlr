//! The inbox: items that sources bring in, the inboxes they sit in, and a read mark per item.
//! This crate keeps them in SQLite, reads the workflow files, maps GitHub search answers to items and reads what an exec command prints.
//! It starts no processes: the daemon polls the sources and writes what they return here.

pub mod actions;
pub mod card;
pub mod classify;
pub mod context;
pub mod cron;
pub mod exec;
pub mod github;
pub mod github_client;
pub mod graph;
pub mod notify;
pub mod route;
pub mod schema;
pub mod start;
mod store;
pub mod template;
pub mod workflow;

/// The key kind of a posted card, and the source of its place in an inbox. It has no `/`, so it never matches a workflow source
/// (`<workflow>/<node>`), whose polls replace only their own memberships.
pub const POST: &str = "post";

/// The key kind of a question card, keyed by its ask's id, so no post can write over it.
pub const QUESTION: &str = "question";

pub use store::{
    ARCHIVED_RETENTION_MS, Archive, Counts, Cursor, EVENTS_PER_ITEM, FolderDelete, FolderPatch, FolderRecord, InboxError, InboxMove, InboxPatch, InboxRecord, InboxStore, Item, ItemEvent, ItemRow,
    Migration, MigrationCounts, NOTIFY_OCCURRENCE_RETENTION_MS, NotifyHistory, Observation, Outcome, Pruned, RemovedSessionInbox, SheetMove, StartHistory, new_folder_id, new_id, new_inbox_id,
    new_workflow_id,
};
