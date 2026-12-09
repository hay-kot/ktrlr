use ::inbox::InboxError;
use ::memories::MemoryError;
use ::reviews::ReviewError;
use ::runs::RunError;
use ::sessions::SessionError;
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::TaskError;

/// What a store failure means on the wire. Every SQLite store has these cases; a store with a case of its own maps it to `Rpc`.
pub(crate) enum StoreFailure {
    NotFound(String),
    Invalid(String),
    Conflict(String),
    Unavailable(String),
    Db(rusqlite::Error),
    Rpc(RpcError),
}

/// An error of one of the SQLite stores. `From` cannot map it to `RpcError`: both types belong to other crates.
pub(crate) trait StoreError: std::error::Error + Sized {
    /// The store's name in the log line for a database failure, such as "task store".
    const STORE: &'static str;

    fn failure(self) -> StoreFailure;
}

/// Maps a store error to the wire. A database failure is logged and answers a bare "internal error", so SQL never reaches a client.
pub(crate) fn store_error<E: StoreError>(error: E) -> RpcError {
    match error.failure() {
        StoreFailure::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        StoreFailure::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        StoreFailure::Conflict(message) => RpcError::new(ErrorKind::Conflict, message),
        StoreFailure::Unavailable(message) => RpcError::new(ErrorKind::Unavailable, message),
        StoreFailure::Db(cause) => {
            tracing::error!(error = %cause, "{} failed", E::STORE);
            RpcError::new(ErrorKind::Internal, "internal error")
        }
        StoreFailure::Rpc(error) => error,
    }
}

impl StoreError for TaskError {
    const STORE: &'static str = "task store";

    fn failure(self) -> StoreFailure {
        match self {
            TaskError::NotFound(message) => StoreFailure::NotFound(message),
            TaskError::Invalid(message) => StoreFailure::Invalid(message),
            error @ (TaskError::Cycle { .. } | TaskError::ParentCycle { .. }) => StoreFailure::Conflict(error.to_string()),
            error @ TaskError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            TaskError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

/// The `sessions` store also holds pins, item tags, schedule state and notifications.
impl StoreError for SessionError {
    const STORE: &'static str = "session store";

    fn failure(self) -> StoreFailure {
        match self {
            SessionError::NotFound(message) => StoreFailure::NotFound(message),
            SessionError::Invalid(message) => StoreFailure::Invalid(message),
            SessionError::Conflict(message) => StoreFailure::Conflict(message),
            SessionError::Git(message) => StoreFailure::Unavailable(message),
            error @ SessionError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            SessionError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

impl StoreError for RunError {
    const STORE: &'static str = "run store";

    fn failure(self) -> StoreFailure {
        match self {
            RunError::NotFound(message) => StoreFailure::NotFound(message),
            error @ RunError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            RunError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

impl StoreError for ReviewError {
    const STORE: &'static str = "review store";

    fn failure(self) -> StoreFailure {
        match self {
            ReviewError::NotFound(message) => StoreFailure::NotFound(message),
            ReviewError::Invalid(message) => StoreFailure::Invalid(message),
            ReviewError::Conflict(message) => StoreFailure::Conflict(message),
            error @ ReviewError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            ReviewError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

impl StoreError for MemoryError {
    const STORE: &'static str = "memory store";

    fn failure(self) -> StoreFailure {
        match self {
            MemoryError::NotFound(message) => StoreFailure::NotFound(message),
            MemoryError::Invalid(message) => StoreFailure::Invalid(message),
            error @ MemoryError::SecretSuspected(..) => {
                StoreFailure::Rpc(RpcError::new(ErrorKind::Invalid, error.to_string()).hint("leave the secret out: describe where it lives, or link a Drive document that names it"))
            }
            error @ MemoryError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            MemoryError::Db(cause) if stale_memory_schema(&cause) => {
                tracing::error!(error = %cause, "memories.db does not match this build");
                StoreFailure::Rpc(
                    RpcError::new(ErrorKind::Unavailable, "memories.db is from an older ktrlr build: delete memories.db from ktrlr's data folder and restart")
                        .hint("stop ktrlr, delete memories.db from its data folder, and start it again"),
                )
            }
            MemoryError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

/// A store whose tables lack what this build reads: a memories.db from 0.1.114 to 0.1.118, before the schema settled.
/// Hayden's rule is no migration for it, so the person deletes the file.
fn stale_memory_schema(cause: &rusqlite::Error) -> bool {
    let text = cause.to_string();
    text.contains("no such column") || text.contains("no such table")
}

impl StoreError for InboxError {
    const STORE: &'static str = "inbox store";

    fn failure(self) -> StoreFailure {
        match self {
            InboxError::NotFound(message) => StoreFailure::Rpc(RpcError::new(ErrorKind::NotFound, message).hint("inbox.list shows the inboxes and folders")),
            InboxError::Invalid(message) => StoreFailure::Invalid(message),
            error @ InboxError::Open(_) => StoreFailure::Unavailable(error.to_string()),
            InboxError::Db(cause) => StoreFailure::Db(cause),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql_failure(message: &str) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(1), Some(message.into()))
    }

    #[test]
    fn a_database_failure_hides_its_sql_from_the_client() {
        let error = store_error(RunError::Db(sql_failure("SELECT secret FROM runs")));
        assert_eq!((error.kind(), error.message.as_str()), (ErrorKind::Internal, "internal error"));
    }

    #[test]
    fn shared_cases_map_to_the_same_kind_in_every_store() {
        assert_eq!(store_error(TaskError::NotFound("t".into())).kind(), ErrorKind::NotFound);
        assert_eq!(store_error(SessionError::Conflict("s".into())).kind(), ErrorKind::Conflict);
        assert_eq!(store_error(SessionError::Git("g".into())).kind(), ErrorKind::Unavailable);
        assert_eq!(store_error(ReviewError::Invalid("r".into())).kind(), ErrorKind::Invalid);
        assert_eq!(store_error(TaskError::Cycle { blocker: "a".into(), blocked: "b".into() }).kind(), ErrorKind::Conflict);
    }

    #[test]
    fn store_specific_cases_keep_their_hints() {
        let missing = store_error(InboxError::NotFound("no item".into()));
        assert_eq!((missing.kind(), missing.data.hint.as_str()), (ErrorKind::NotFound, "inbox.list shows the inboxes and folders"));
        let stale = store_error(MemoryError::Db(sql_failure("no such column: scope")));
        assert_eq!(stale.kind(), ErrorKind::Unavailable);
        assert!(stale.message.contains("memories.db is from an older ktrlr build"), "{}", stale.message);
    }
}
