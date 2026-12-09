use ktrlr_proto::{ErrorKind, RpcError};
use sessions::SessionError;

/// The RPC error for a failure of the `sessions` store, which also holds pins, item tags,
/// schedule state and notifications.
pub(crate) fn session_error(error: SessionError) -> RpcError {
    match error {
        SessionError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        SessionError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        SessionError::Conflict(message) => RpcError::new(ErrorKind::Conflict, message),
        SessionError::Git(message) => RpcError::new(ErrorKind::Unavailable, message),
        SessionError::Open(_) => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        SessionError::Db(cause) => {
            tracing::error!(error = %cause, "session store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}
