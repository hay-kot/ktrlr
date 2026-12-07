//! Repository memories: lessons learned that people and agents add, scoped to a repo and path globs,
//! with links to other records, feedback and a revision history. One store per machine; the daemon
//! routes and merges across machines.

mod model;
pub mod secrets;
mod store;

pub use ktrlr_tasks::Timestamp;
pub use model::{Author, AuthorKind, Change, Cite, Feedback, Link, LinkKind, ListFilter, Listed, Memory, MemoryError, MemoryUpdate, NewFeedback, NewLink, NewMemory, Retired, Revision, Visibility, limits};
pub use store::{MEMORY_PREFIX, MemoryStore, covers};

#[cfg(test)]
mod tests;
