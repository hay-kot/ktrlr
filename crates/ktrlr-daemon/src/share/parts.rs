//! `share.parts`: what guests see besides the conversation, the chat and each other.

use ktrlr_ops::agent::share::{ShareDecider, ShareDeciderKind, ShareView};
use ktrlr_ops::agent::share_documents::{ShareDiffShowIn, SharePartsIn};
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
            .hint("an agent can switch documents, tasks and the diff off, and share.create takes them for a new share"));
    }
    Ok(())
}

/// Checks the whole call before it switches anything, so a refused one leaves both as they were.
pub(super) fn set_parts(state: &mut State, caller: Option<&Caller>, input: &SharePartsIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let not_found = || RpcError::new(ErrorKind::NotFound, format!("no share {id}")).hint("ktrl share list shows the shares");
    let hosted = state.shares.hosted.get(&id).ok_or_else(not_found)?;
    let shows_more = (input.documents == Some(true) && !hosted.shows_documents()) || (input.tasks == Some(true) && !hosted.tasks.on()) || (input.diff == Some(true) && !hosted.shows_diff());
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
    let diff = input.diff.is_some_and(|on| hosted.switch_diff(on));
    if documents {
        state.shares.look_at_documents(Look::Share(id.clone()));
    }
    if diff {
        state.shares.look_at_diff(super::diff::Look::Share(id.clone()));
    }
    if tasks {
        tasks::tasks_changed(state, &[]);
    }
    if documents || tasks || diff {
        changed(state, vec![id.clone()]);
    }
    state.shares.view(&id).ok_or_else(not_found)
}

/// `share.diff_show`: a person's yes for one held file of the diff, as it is at the version they saw.
pub(super) fn show_held(state: &mut State, caller: Option<&Caller>, input: &ShareDiffShowIn) -> Result<ShareView, RpcError> {
    let id = own_id(&input.share).to_owned();
    let not_found = || RpcError::new(ErrorKind::NotFound, format!("no share {id}")).hint("ktrl share list shows the shares");
    let hosted = state.shares.hosted.get(&id).ok_or_else(not_found)?;
    let diff = hosted.diff.clone().filter(|_| hosted.ended.is_none() && hosted.shows_diff());
    person_shows_more(state, caller, input.on_behalf_of.as_ref())?;
    let Some(diff) = diff else {
        return Err(RpcError::new(ErrorKind::Conflict, format!("share {id} does not show its diff")));
    };
    let held = diff.held_back().into_iter().find(|file| file.path == input.path);
    match held {
        None => return Err(RpcError::new(ErrorKind::NotFound, format!("{} is not held back in share {id}", input.path)).hint("diff_held of ktrl share show lists the held files")),
        Some(file) if file.version != input.version || !diff.show(&file.path, &file.version) => {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{} changed since that version", input.path)).hint("look at the file again: diff_held of ktrl share show has its new version"));
        }
        Some(_) => {}
    }
    state.shares.look_at_diff(super::diff::Look::Share(id.clone()));
    changed(state, vec![id.clone()]);
    state.shares.view(&id).ok_or_else(not_found)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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

    #[test]
    fn only_a_person_switches_the_diff_on_or_says_yes_to_a_held_file_as_it_was_seen() {
        let (mut state, _, _queue) = super::super::tests::state_with_a_task(true);
        let diff = Arc::new(super::super::diff::SharedDiff::new("sh-1".into(), "s-1".into(), false, None));
        state.shares.hosted.get_mut("sh-1").unwrap().diff = Some(diff.clone());
        let agent = Caller { verified: true, ..Caller::free("s-1") };
        let parts = |state: &mut State, caller: Option<&Caller>, on: bool| set_parts(state, caller, &serde_json::from_value(json!({"share": "sh-1", "diff": on})).unwrap()).map(|view| view.diff);
        assert_eq!(parts(&mut state, Some(&agent), true).unwrap_err().kind(), ErrorKind::Conflict);
        assert_eq!(parts(&mut state, None, true).unwrap(), Some(true));
        assert!(diff.on());

        let checkout = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(checkout.path()).unwrap();
        let git = |args: &[&str]| assert!(crate::repo_info::git(dir.to_str().unwrap(), args).unwrap().0, "git {args:?}");
        git(&["init", "-b", "main"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--allow-empty", "-m", "first"]);
        std::fs::write(dir.join(".env"), "A=1\n").unwrap();
        let (changes, range) = gitdiff::Repo::new(&dir).changes(&gitdiff::Target { base: gitdiff::Base::Uncommitted, ..Default::default() }).unwrap();
        diff.take(super::super::diff::read_of(&diff, dir.clone(), changes, range)).unwrap();
        let held = state.shares.view("sh-1").unwrap().diff_held;
        assert_eq!(held.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), [".env"], "the host sees which file is held");

        let show = |state: &mut State, caller: Option<&Caller>, version: &str| {
            show_held(state, caller, &serde_json::from_value(json!({"share": "sh-1", "path": ".env", "version": version})).unwrap()).map_err(|e| e.kind())
        };
        assert_eq!(show(&mut state, Some(&agent), &held[0].version).unwrap_err(), ErrorKind::Conflict, "an agent cannot say yes");
        assert_eq!(show(&mut state, None, "an older one").unwrap_err(), ErrorKind::Conflict, "a yes is for the version the person saw");
        assert!(show(&mut state, None, &held[0].version).is_ok());
        assert_eq!(parts(&mut state, Some(&agent), false).unwrap(), Some(false), "an agent may take the diff away");
        assert_eq!(show(&mut state, None, &held[0].version).unwrap_err(), ErrorKind::Conflict, "nothing is held while the diff is off");
    }
}
