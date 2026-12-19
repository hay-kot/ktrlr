//! The daemon calls the window makes for a session's lifecycle, behind a
//! trait so a window test can answer them without a daemon.

use crate::session_risk::Risk;
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

/// Both methods block: call them off the UI thread.
pub trait SessionCalls: Send + Sync {
    /// What recycling or deleting the session would lose (`session.risk`).
    fn risk(&self, session: &str) -> Result<Risk, String>;
    /// `session.create` (a chat started at once), `session.stop`, `session.start`, `session.open`, `session.recycle`, `session.delete`, a run's `run.cancel` and `run.retry`, a share's `share.allow`, `share.deny` and `share.stop`, or a pin's `pin.add`, `pin.remove` and `pin.move`, or a group's session order (`kv.set`).
    #[allow(clippy::result_large_err)]
    fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError>;
}

pub struct DaemonCalls;

impl SessionCalls for DaemonCalls {
    fn risk(&self, session: &str) -> Result<Risk, String> {
        crate::daemon::call("session.risk", json!({ "session": session })).map(|answer| Risk::from_detail(&answer)).map_err(|e| format!("{e:#}"))
    }

    #[allow(clippy::result_large_err)]
    fn lifecycle(&self, command: &str, params: Value) -> Result<Value, RpcError> {
        crate::daemon::call(command, params)
    }
}
