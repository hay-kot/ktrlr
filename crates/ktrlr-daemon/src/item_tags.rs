//! The tag ops (`tag.edit`, `tag.set`, `tag.list`) on this daemon's items. The hub has already
//! sent an op on another machine's item there (`machines::route`), so every id here is local.
//!
//! A session's tags change with a `session.updated` event, as any change to its record does. A
//! terminal has no record of its own, so its tags go out on the `tags` topic as `tag.changed`. So do an inbox's, a folder's and a workflow's:
//! they live here, in `sessions.db`, and `inbox.list` reads them back.

use std::collections::BTreeSet;
use std::sync::Arc;

use ktrlr_ops::agent::tags::{TagEdit, TagKind, TagList, TagListOut, TagRow, TagSet, TagsOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE, TagChanges};

use ktrlr_tasks::ItemUpdate;

use crate::agent_sessions::{publish, session_error};
use crate::tasks::{publish_changes, task_error};
use crate::{Ctx, Inner, Router, State};

enum Change<'a> {
    Edit(TagChanges),
    Set(&'a [String]),
}

fn write(state: &mut State, key: sessions::ItemKey<'_>, change: Change<'_>) -> Result<Vec<String>, RpcError> {
    match change {
        Change::Edit(changes) => state.sessions.edit_item_tags(key, &changes),
        Change::Set(tags) => state.sessions.set_item_tags(key, tags),
    }
    .map_err(session_error)
}

fn change(inner: &Arc<Inner>, kind: TagKind, id: &str, change: Change<'_>) -> Result<TagsOut, RpcError> {
    match kind {
        TagKind::Session => {
            let mut state = inner.state();
            let session = state.sessions.resolve(id).map_err(session_error)?;
            let tags = write(&mut state, (session.machine.as_str(), ItemKind::Session, session.id.as_str()), change)?;
            let session = state.sessions.get(&session.id).map_err(session_error)?;
            publish(&mut state, &session, "session.updated");
            Ok(TagsOut { kind, id: session.id, tags })
        }
        TagKind::Task => {
            let mut state = inner.state();
            let update = match change {
                Change::Edit(changes) => ItemUpdate { add_tags: changes.add, remove_tags: changes.remove, ..ItemUpdate::default() },
                Change::Set(tags) => ItemUpdate { clear_tags: true, add_tags: tags.to_vec(), ..ItemUpdate::default() },
            };
            let (item, changes) = state.tasks.update(id, update).map_err(task_error)?;
            publish_changes(&mut state.hub, changes);
            Ok(TagsOut { kind, id: item.id, tags: item.tags })
        }
        TagKind::Inbox | TagKind::Folder => {
            let (item_kind, wanted) = if kind == TagKind::Inbox { (ItemKind::Inbox, "inbox") } else { (ItemKind::Folder, "folder") };
            let mut state = inner.state();
            let exists = if kind == TagKind::Inbox { state.inbox.has_inbox(id) } else { state.inbox.has_folder(id) };
            if !exists {
                return Err(RpcError::new(
                    ErrorKind::NotFound,
                    format!("no {wanted} {id:?} on this machine"),
                )
                .hint("inbox.list shows the inboxes and folders"));
            }
            let tags = write(&mut state, (LOCAL_MACHINE, item_kind, id), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", row(wanted, id, &tags));
            Ok(TagsOut { kind, id: id.to_owned(), tags })
        }
        TagKind::Workflow => {
            let mut state = inner.state();
            if !state.inbox.has_workflow(id) {
                return Err(RpcError::new(ErrorKind::NotFound, format!("no workflow {id:?} on this machine")).hint("workflow.list shows the workflows"));
            }
            let tags = write(&mut state, (LOCAL_MACHINE, ItemKind::Workflow, id), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", row("workflow", id, &tags));
            Ok(TagsOut { kind, id: id.to_owned(), tags })
        }
        TagKind::Terminal => {
            // Asked before the state lock: a core call must not hold up every other connection. A kept terminal that exited
            // still holds its address and can restart, so it can carry tags, as it keeps its pin.
            inner.terminals.get(id)?;
            let mut state = inner.state();
            let tags = write(&mut state, (LOCAL_MACHINE, ItemKind::Terminal, id), change)?;
            publish_terminal(&mut state, id, &tags);
            Ok(TagsOut { kind, id: id.to_owned(), tags })
        }
    }
}

fn row(kind: &str, id: &str, tags: &[String]) -> Value {
    json!({ "kind": kind, "id": id, "tags": tags })
}

fn terminal_row(address: &str, tags: &[String]) -> Value {
    row("terminal", address, tags)
}

fn publish_terminal(state: &mut State, address: &str, tags: &[String]) {
    state.hub.publish(Topic::Tags, "tag.changed", terminal_row(address, tags));
}

/// The tagged terminals, inboxes, folders and workflows of this machine, as the `tags` topic's snapshot. A tag on an inbox, folder or workflow that no
/// inbox or workflow file has now stays in the table but is not shown.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let tagged = state.sessions.tagged(ItemKind::Terminal).map_err(session_error)?;
    let mut rows: Vec<Value> = tagged.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, address, tags)| terminal_row(&address, &tags)).collect();
    for (kind, name) in [(ItemKind::Inbox, "inbox"), (ItemKind::Folder, "folder")] {
        let tagged = state.sessions.tagged(kind).map_err(session_error)?;
        let present = |id: &str| if kind == ItemKind::Inbox { state.inbox.has_inbox(id) } else { state.inbox.has_folder(id) };
        rows.extend(tagged.into_iter().filter(|(machine, id, _)| machine == LOCAL_MACHINE && present(id)).map(|(_, id, tags)| row(name, &id, &tags)));
    }
    let tagged = state.sessions.tagged(ItemKind::Workflow).map_err(session_error)?;
    rows.extend(tagged.into_iter().filter(|(machine, id, _)| machine == LOCAL_MACHINE && state.inbox.has_workflow(id)).map(|(_, id, tags)| row("workflow", &id, &tags)));
    Ok(rows)
}

/// Drops the tags of local terminals that are not live, telling subscribers each one is now untagged.
/// `live` must be every local terminal core lists, so a tag on an address core reuses never carries over.
pub(crate) fn keep_terminals(state: &mut State, live: &BTreeSet<String>) {
    match state.sessions.retain_terminal_tags(LOCAL_MACHINE, live) {
        Ok(gone) => gone.iter().for_each(|address| publish_terminal(state, address, &[])),
        Err(e) => tracing::warn!(error = %e, "cannot drop the tags of terminals that ended"),
    }
}

/// Drops the tags of the local terminals in `ended`.
pub(crate) fn forget_terminals(state: &mut State, ended: &BTreeSet<String>) {
    for address in ended {
        let key = (LOCAL_MACHINE, ItemKind::Terminal, address.as_str());
        match state.sessions.item_tags(key) {
            Ok(tags) if tags.is_empty() => {}
            Ok(_) => {
                if let Err(e) = state.sessions.set_item_tags(key, &[]) {
                    tracing::warn!(error = %e, "cannot drop the tags of a terminal that ended");
                } else {
                    publish_terminal(state, address, &[]);
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot read the tags of a terminal that ended"),
        }
    }
}

/// Sessions and terminals from the tag table, joined by tag (case ignored) with the tasks' own tags.
fn list(state: &State) -> Result<TagListOut, RpcError> {
    let mut tags: Vec<TagRow> = state.sessions.tag_counts().map_err(session_error)?.into_iter().map(|c| TagRow { machine: LOCAL_MACHINE.to_owned(), tag: c.tag, sessions: c.sessions, terminals: c.terminals, tasks: 0, inboxes: c.inboxes, folders: c.folders, workflows: c.workflows }).collect();
    for item in state.tasks.all().map_err(task_error)? {
        for tag in item.tags {
            match tags.iter_mut().find(|row| row.tag.to_lowercase() == tag.to_lowercase()) {
                Some(row) => row.tasks += 1,
                None => tags.push(TagRow { machine: LOCAL_MACHINE.to_owned(), tag, tasks: 1, ..TagRow::default() }),
            }
        }
    }
    tags.sort_by_key(|row| row.tag.to_lowercase());
    Ok(TagListOut { tags, machines: Vec::new() })
}

pub fn tag_handlers(router: &mut Router) {
    router.bind_free::<TagEdit>(|inner, _, input| change(inner, input.item.kind, &input.item.id, Change::Edit(TagChanges { add: input.add, remove: input.remove })));
    router.bind_free::<TagSet>(|inner, _, input| change(inner, input.item.kind, &input.item.id, Change::Set(&input.tags)));
    router.bind::<TagList>(|ctx: &mut Ctx, _| list(ctx.state));
}
