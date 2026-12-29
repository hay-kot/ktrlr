//! The share's command level (`share.level`) and the agent's skip mode.

use ktrlr_ops::agent::share::ShareView;
use ktrlr_ops::agent::share_commands::ShareLevelIn;
use ktrlr_proto::{ErrorKind, RpcError};
use std::sync::Arc;

use crate::{Caller, Inner};

/// `share.level`. Refuses every call until the level is built: no share has a level, so only the host answers the agent.
pub(super) fn set_level(_inner: &Arc<Inner>, _caller: Option<&Caller>, _input: &ShareLevelIn) -> Result<ShareView, RpcError> {
    Err(RpcError::new(ErrorKind::Conflict, "this ktrlr does not set command levels yet: only the host answers the agent"))
}
