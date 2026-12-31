//! The tag ops (`tag.edit`, `tag.set`, `tag.list`) on this daemon's items. The hub has already
//! sent an op on another machine's item there (`machines::route`), so every id here is local.
//!
//! A session's tags change with a `session.updated` event, as any change to its record does. A
//! terminal has no record of its own, so its tags go out on the `tags` topic as `tag.changed`. So do an inbox's, a folder's and a workflow's:
//! they live here, in `sessions.db`, and `inbox.list` reads them back.

use std::collections::BTreeSet;
use std::sync::Arc;

use ktrlr_ops::core::tags::{TagEdit, TagKind, TagList, TagListOut, TagRow, TagSet, TagsOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE, TagChanges};

use ktrlr_tasks::ItemUpdate;

use crate::agent_sessions::publish;
use crate::errors::store_error;
use crate::tasks::publish_changes;
use crate::{Caller, Ctx, Inner, Router, State};

enum Change<'a> {
    Edit(TagChanges),
    Set(&'a [String]),
}

fn write(state: &mut State, key: sessions::ItemKey<'_>, change: Change<'_>) -> Result<Vec<String>, RpcError> {
    match change {
        Change::Edit(changes) => state.sessions.edit_item_tags(key, &changes),
        Change::Set(tags) => state.sessions.set_item_tags(key, tags),
    }
    .map_err(store_error)
}

fn change(inner: &Arc<Inner>, caller: Option<&Caller>, kind: TagKind, id: &str, change: Change<'_>) -> Result<TagsOut, RpcError> {
    match kind {
        TagKind::Repo => {
            if !is_repo(id) {
                return Err(RpcError::new(ErrorKind::Invalid, format!("{id:?} is no repository: give it as owner/repo")));
            }
            let mut state = inner.state();
            let tags = write(&mut state, (LOCAL_MACHINE, ItemKind::Repo, id), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", row("repo", id, &tags));
            Ok(TagsOut { kind, id: id.to_owned(), tags })
        }
        TagKind::Memory => {
            let mut state = inner.state();
            let current = state.memories.get(id).map_err(crate::errors::store_error)?.tags;
            let has = |tags: &[String], tag: &str| tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase());
            let update = match change {
                Change::Edit(changes) => ::memories::MemoryUpdate { add_tags: changes.add, remove_tags: changes.remove, ..Default::default() },
                Change::Set(tags) => ::memories::MemoryUpdate {
                    add_tags: tags.iter().filter(|t| !has(&current, t)).cloned().collect(),
                    remove_tags: current.iter().filter(|t| !has(tags, t)).cloned().collect(),
                    ..Default::default()
                },
            };
            if update.is_empty() {
                return Ok(TagsOut { kind, id: id.to_owned(), tags: current });
            }
            let by = crate::memories::label(&crate::memories::caller_author(&state, caller));
            let (memory, event) = state.memories.update(id, &by, update).map_err(crate::errors::store_error)?;
            crate::memories::publish(&mut state.hub, event);
            Ok(TagsOut { kind, id: memory.id, tags: memory.tags })
        }
        TagKind::Session => {
            let mut state = inner.state();
            let session = state.sessions.resolve(id).map_err(store_error)?;
            let tags = write(&mut state, (session.machine.as_str(), ItemKind::Session, session.id.as_str()), change)?;
            let session = state.sessions.get(&session.id).map_err(store_error)?;
            publish(&mut state, &session, "session.updated");
            Ok(TagsOut { kind, id: session.id, tags })
        }
        TagKind::Task => {
            let mut state = inner.state();
            let update = match change {
                Change::Edit(changes) => ItemUpdate { add_tags: changes.add, remove_tags: changes.remove, ..ItemUpdate::default() },
                Change::Set(tags) => ItemUpdate { clear_tags: true, add_tags: tags.to_vec(), ..ItemUpdate::default() },
            };
            let (item, changes) = state.tasks.update(id, update).map_err(store_error)?;
            publish_changes(&mut state, changes);
            Ok(TagsOut { kind, id: item.id, tags: item.tags })
        }
        TagKind::Inbox | TagKind::Folder => {
            let (item_kind, wanted) = if kind == TagKind::Inbox { (ItemKind::Inbox, "inbox") } else { (ItemKind::Folder, "folder") };
            let mut state = inner.state();
            let exists = if kind == TagKind::Inbox { state.inbox.has_inbox(id) } else { state.inbox.has_folder(id) };
            if !exists {
                return Err(RpcError::new(ErrorKind::NotFound, format!("no {wanted} {id:?} on this machine")).hint("inbox.list shows the inboxes and folders"));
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
        TagKind::Workspace | TagKind::Schedule => {
            let full = if id.starts_with("local/") { id.to_owned() } else { format!("local/{id}") };
            let (workspace, schedule) = match kind {
                TagKind::Schedule => {
                    let (workspace, schedule) = full.rsplit_once('#').filter(|(_, s)| !s.is_empty()).ok_or_else(|| {
                        RpcError::new(ErrorKind::Invalid, format!("{id:?} is not a schedule id"))
                            .hint("a schedule id is <machine>/workspace/<key>#<schedule>, for example local/workspace/homelab#daily")
                    })?;
                    (workspace.to_owned(), Some(schedule.to_owned()))
                }
                _ => (full, None),
            };
            let workspace = crate::agent_workspaces::canonical(inner, crate::agent_workspaces::local_id(&workspace)?);
            let mut state = inner.state();
            if !crate::agent_workspaces::has(&state, &workspace.key, schedule.as_deref()) {
                let what = schedule.as_ref().map_or_else(|| format!("no workspace {workspace}"), |s| format!("workspace {workspace} has no schedule {s:?}"));
                return Err(RpcError::new(ErrorKind::NotFound, format!("{what} on this machine")).hint("workspace.list shows the workspaces and their schedules"));
            }
            let (item_kind, target, wire, shown) = match &schedule {
                Some(s) => (ItemKind::Schedule, crate::agent_workspaces::schedule_target(&workspace.key, s), "schedule", format!("{workspace}#{s}")),
                None => (ItemKind::Workspace, workspace.key.clone(), "workspace", workspace.to_string()),
            };
            let tags = write(&mut state, (LOCAL_MACHINE, item_kind, &target), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", row(wire, &shown, &tags));
            crate::agent_workspaces::publish_changed(inner, &mut state, std::slice::from_ref(&workspace.key));
            Ok(TagsOut { kind, id: shown, tags })
        }
        TagKind::Run => {
            let mut state = inner.state();
            match state.runs.get_run(id) {
                Ok(_) => {}
                Err(runs::RunError::NotFound(_)) => return Err(RpcError::new(ErrorKind::NotFound, format!("no run {id:?} on this machine")).hint("run.list shows the runs this machine keeps")),
                Err(e) => return Err(crate::errors::store_error(e)),
            }
            let tags = write(&mut state, (LOCAL_MACHINE, ItemKind::Run, id), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", row("run", id, &tags));
            crate::run_service::publish_detail(&mut state, "run.updated", id);
            Ok(TagsOut { kind, id: id.to_owned(), tags })
        }
        TagKind::Drive => {
            let item = crate::drive_tags::parse(id)?;
            crate::drive::root(inner).stat(&item.project, &item.path).map_err(crate::drive::error_at(&item.project, &item.path))?;
            let mut state = inner.state();
            let tags = write(&mut state, (LOCAL_MACHINE, ItemKind::Drive, &item.target()), change)?;
            state.hub.publish(Topic::Tags, "tag.changed", crate::drive_tags::row(&item, &tags));
            Ok(TagsOut { kind, id: item.id(), tags })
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

/// owner/repo: two non-empty parts.
fn is_repo(id: &str) -> bool {
    id.split_once('/').is_some_and(|(owner, name)| !owner.trim().is_empty() && !name.trim().is_empty() && !name.contains('/'))
}

/// The repositories of this machine that carry `tag`, case ignored.
pub(crate) fn repos_tagged(state: &State, tag: &str) -> Vec<String> {
    match state.sessions.tagged(ItemKind::Repo) {
        Ok(tagged) => tagged.into_iter().filter(|(machine, _, tags)| machine == LOCAL_MACHINE && tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase())).map(|(_, repo, _)| repo).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the tags of repositories");
            Vec::new()
        }
    }
}

/// The `project/<name>` scopes of the tags this machine gives `repo`. Repo tags are per machine, so a hub does not ask another machine's.
pub(crate) fn repo_project_scopes(state: &State, repo: &str) -> Vec<String> {
    match state.sessions.tagged(ItemKind::Repo) {
        Ok(tagged) => tagged
            .into_iter()
            .filter(|(machine, tagged_repo, _)| machine == LOCAL_MACHINE && tagged_repo.eq_ignore_ascii_case(repo))
            .flat_map(|(_, _, tags)| tags)
            .filter(|tag| tag.starts_with("project/") && ::memories::parse_scope(tag).is_ok())
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the tags of repositories");
            Vec::new()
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

/// The tagged terminals, inboxes, folders, workflows, repos and Drive items of this machine, as the `tags` topic's snapshot. A tag on an inbox, folder or workflow that no
/// inbox or workflow file has now stays in the table but is not shown.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let tagged = state.sessions.tagged(ItemKind::Terminal).map_err(store_error)?;
    let mut rows: Vec<Value> = tagged.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, address, tags)| terminal_row(&address, &tags)).collect();
    for (kind, name) in [(ItemKind::Inbox, "inbox"), (ItemKind::Folder, "folder")] {
        let tagged = state.sessions.tagged(kind).map_err(store_error)?;
        let present = |id: &str| if kind == ItemKind::Inbox { state.inbox.has_inbox(id) } else { state.inbox.has_folder(id) };
        rows.extend(tagged.into_iter().filter(|(machine, id, _)| machine == LOCAL_MACHINE && present(id)).map(|(_, id, tags)| row(name, &id, &tags)));
    }
    let tagged = state.sessions.tagged(ItemKind::Workflow).map_err(store_error)?;
    rows.extend(tagged.into_iter().filter(|(machine, id, _)| machine == LOCAL_MACHINE && state.inbox.has_workflow(id)).map(|(_, id, tags)| row("workflow", &id, &tags)));
    let tagged = state.sessions.tagged(ItemKind::Repo).map_err(store_error)?;
    rows.extend(tagged.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, repo, tags)| row("repo", &repo, &tags)));
    rows.extend(crate::drive_tags::snapshot(state));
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
    let mut tags: Vec<TagRow> = state
        .sessions
        .tag_counts()
        .map_err(store_error)?
        .into_iter()
        .map(|c| TagRow {
            machine: LOCAL_MACHINE.to_owned(),
            tag: c.tag,
            sessions: c.sessions,
            terminals: c.terminals,
            tasks: 0,
            inboxes: c.inboxes,
            folders: c.folders,
            workflows: c.workflows,
            repos: c.repos,
            memories: 0,
            workspaces: c.workspaces,
            schedules: c.schedules,
            runs: c.runs,
            drive: c.drive,
        })
        .collect();
    for item in state.tasks.all().map_err(store_error)? {
        for tag in item.tags {
            match tags.iter_mut().find(|row| row.tag.to_lowercase() == tag.to_lowercase()) {
                Some(row) => row.tasks += 1,
                None => tags.push(TagRow { machine: LOCAL_MACHINE.to_owned(), tag, tasks: 1, ..TagRow::default() }),
            }
        }
    }
    let every = ::memories::ListFilter { status: None, limit: 0, ..Default::default() };
    for memory in state.memories.list(&every).map_err(crate::errors::store_error)? {
        for tag in memory.tags {
            match tags.iter_mut().find(|row| row.tag.to_lowercase() == tag.to_lowercase()) {
                Some(row) => row.memories += 1,
                None => tags.push(TagRow { machine: LOCAL_MACHINE.to_owned(), tag, memories: 1, ..TagRow::default() }),
            }
        }
    }
    tags.sort_by_key(|row| row.tag.to_lowercase());
    Ok(TagListOut { tags, machines: Vec::new() })
}

pub fn tag_handlers(router: &mut Router) {
    router.bind_free::<TagEdit>(|inner, caller, input| change(inner, caller, input.item.kind, &input.item.id, Change::Edit(TagChanges { add: input.add, remove: input.remove })));
    router.bind_free::<TagSet>(|inner, caller, input| change(inner, caller, input.item.kind, &input.item.id, Change::Set(&input.tags)));
    router.bind::<TagList>(|ctx: &mut Ctx, _| list(ctx.state));
}
