//! `share.parts`: what guests see besides the conversation, the chat and each other.

use ktrlr_ops::agent::share::{ShareDecider, ShareDeciderKind, ShareView};
use ktrlr_ops::agent::share_documents::SharePartsIn;
use ktrlr_proto::{ErrorKind, RpcError};

use super::documents::Look;
use super::ops::{decider, own_id};
use super::{changed, tasks};
use crate::{Caller, State};

/// Refuses a call to show more to the guests of a running share unless a person makes it, by the rule of `person_says_yes`: an Editor's
/// message can reach the agent with no approval, and the agent can call ops, so a guest could else open the project or the tasks to itself.
/// The hub asks here too before it forwards the call.
pub(crate) fn person_shows_more(state: &State, caller: Option<&Caller>, on_behalf_of: Option<&ShareDecider>) -> Result<(), RpcError> {
    let (by, _) = decider(state, caller, on_behalf_of);
    if by.kind != ShareDeciderKind::Person {
        return Err(RpcError::new(ErrorKind::Conflict, "only a person at the host can show more to the guests of a running share")
            .hint("an agent can switch documents and tasks off, and share.create takes both for a new share"));
    }
    Ok(())
}

/// Checks the whole call before it switches anything, so a refused one leaves both as they were.
pub(super) fn set_parts(state: &mut State, caller: Option<&Caller>, input: &SharePartsIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let not_found = || RpcError::new(ErrorKind::NotFound, format!("no share {id}")).hint("ktrl share list shows the shares");
    let hosted = state.shares.hosted.get(&id).ok_or_else(not_found)?;
    let shows_more = (input.documents == Some(true) && !hosted.shows_documents()) || (input.tasks == Some(true) && !hosted.tasks.on());
    let (over, has_documents) = (hosted.ended.is_some(), hosted.documents.is_some());
    if shows_more {
        person_shows_more(state, caller, input.on_behalf_of.as_ref())?;
    }
    if over {
        return Err(RpcError::new(ErrorKind::Conflict, format!("share {id} has ended")));
    }
    if input.documents == Some(true) && !has_documents {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the session of share {id} has no repo, so it has no documents to share")));
    }
    let hosted = state.shares.hosted.get_mut(&id).ok_or_else(not_found)?;
    let documents = input.documents.is_some_and(|on| hosted.switch_documents(on));
    let tasks = input.tasks.is_some_and(|on| hosted.switch_tasks(on));
    if documents {
        state.shares.look_at_documents(Look::Share(id.clone()));
    }
    if tasks {
        tasks::tasks_changed(state, &[]);
    }
    if documents || tasks {
        changed(state, vec![id.clone()]);
    }
    state.shares.view(&id).ok_or_else(not_found)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_refused_call_switches_neither_and_an_agent_takes_away_but_shows_nothing() {
        let (mut state, _, _queue) = super::super::tests::state_with_a_task(true);
        let agent = Caller { verified: true, ..Caller::free("s-1") };
        let mut call = |caller: Option<&Caller>, input: serde_json::Value| {
            let mut input = input;
            input["share"] = json!("sh-1");
            let answer = set_parts(&mut state, caller, &serde_json::from_value(input).unwrap());
            (answer.map_err(|e| e.kind()).map(|view| view.tasks), state.shares.hosted["sh-1"].tasks.on())
        };
        assert_eq!(call(None, json!({"documents": true, "tasks": false})), (Err(ErrorKind::Conflict), true), "it has no documents, so the tasks stay too");
        assert_eq!(call(Some(&agent), json!({"tasks": true})), (Ok(Some(true)), true), "they are on already");
        assert_eq!(call(Some(&agent), json!({"tasks": false})), (Ok(Some(false)), false));
        assert_eq!(call(Some(&agent), json!({"tasks": true})), (Err(ErrorKind::Conflict), false));
        assert_eq!(call(None, json!({"tasks": true})), (Ok(Some(true)), true));
    }
}
