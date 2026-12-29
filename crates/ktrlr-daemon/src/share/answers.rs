//! A guest's answers to the host's agent: `share.answer` on the guest's machine.

use ktrlr_ops::agent::share::JoinedView;
use ktrlr_ops::agent::share_commands::ShareAnswerIn;
use ktrlr_proto::{ErrorKind, RpcError};
use std::sync::Arc;

use crate::Inner;

/// `share.answer`. No host gives `Can::Answer` yet, so the guest sends nothing.
pub(super) fn joined_answer(_inner: &Arc<Inner>, _input: &ShareAnswerIn) -> Result<JoinedView, RpcError> {
    Err(RpcError::new(ErrorKind::Conflict, "you cannot answer the agent in this share").hint("the host's Editors answer at the level Me and Editors"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_answer_limits_of_the_op_and_the_wire_are_the_same() {
        use ktrlr_ops::agent::share_commands as op;
        assert_eq!((op::MAX_ANSWER_QUESTIONS, op::MAX_ANSWER_PICKS), (::share::wire::MAX_ANSWER_QUESTIONS, ::share::wire::MAX_ANSWER_PICKS));
    }
}
