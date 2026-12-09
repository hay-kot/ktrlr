//! Repository memories: lessons learned that people and agents add, scoped to a repo, workspace, project or everything, and for a repo to path globs,
//! with links to other records, feedback and a revision history. One store per machine; the daemon
//! routes and merges across machines.

mod model;
mod pre_scope;
pub mod secrets;
mod store;

pub use ktrlr_kernel::Timestamp;
pub use model::{
    Approval, ApproverKind, Author, AuthorKind, Change, Cite, Feedback, Link, LinkKind, ListFilter, Listed, Memory, MemoryError, MemoryUpdate, MemoryUse, NewFeedback, NewLink, NewMemory, NewUse,
    Retired, Revision, USER_KIND, Usage, UseCounts, UseOp, Visibility, limits, parse_scope, repo_scope, scope_kind, user_scope,
};
pub use store::{MEMORY_PREFIX, MemoryStore, covers};

#[cfg(test)]
mod tests;
