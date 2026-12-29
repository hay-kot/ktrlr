use ktrlr_ops::agent::tasks::{TaskList, TaskListOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::tasks::{
    DEFAULT_PRUNE_AGE, PruneStatus, TaskArchive, TaskChildIn, TaskComment, TaskCreate, TaskCreateOut, TaskDelete, TaskDeleteOut, TaskGroupDelete, TaskGroupDeleteOut, TaskGroupEntry, TaskGroupList,
    TaskGroupListOut, TaskGroupOut, TaskGroupSet, TaskNext, TaskPrune, TaskPruneOut, TaskRestore, TaskShow, TaskShowOut, TaskUpdate, parse_age,
};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use std::collections::BTreeMap;

use ktrlr_kernel::Timestamp;
use ktrlr_tasks::{Change, Item, ItemType, ItemUpdate, ListFilter, NewItem, NewTree, NextFilter, Status, StatusFilter};

use crate::errors::store_error;
use crate::{Ctx, EventHub, Router, State};

/// Publishes in the order the store reports. Callers hold the state lock, so a
/// snapshot never falls between a write and its events. Every task write ends here, and the shares look at their tasks again.
pub(crate) fn publish_changes(state: &mut State, changes: Vec<Change>) {
    if changes.is_empty() {
        return;
    }
    crate::share::tasks_changed(state, &changes);
    let hub = &mut state.hub;
    for change in changes {
        let (kind, data) = match change {
            Change::Created(item) => ("task.created", serde_json::to_value(item)),
            Change::Updated(item) => ("task.updated", serde_json::to_value(item)),
            Change::Commented(comment) => ("task.comment.created", serde_json::to_value(comment)),
            Change::Deleted(id) => ("task.deleted", Ok(serde_json::json!({ "id": id }))),
        };
        match data {
            Ok(data) => hub.publish(Topic::Tasks, kind, data),
            Err(e) => tracing::error!(error = %e, kind, "cannot serialize an event"),
        }
    }
}

/// Tells every subscriber that this machine's declared namespaces changed. The app and a hub read them again with `task_group.list`.
fn publish_groups_changed(hub: &mut EventHub, namespace: &str) {
    hub.publish(Topic::Tasks, "task_group.changed", serde_json::json!({ "machine": LOCAL, "namespace": namespace }));
}

/// A child takes the repo of the call's top item unless it names its own.
fn child_tree(child: TaskChildIn, repo: &str) -> NewTree {
    let repo = child.repo.unwrap_or_else(|| repo.to_owned());
    let children = child.children.into_iter().map(|grandchild| child_tree(grandchild, &repo)).collect();
    let item = NewItem {
        kind: ItemType::Task,
        title: child.title,
        desc: child.desc.unwrap_or_default(),
        parent_id: None,
        repo,
        tags: child.tags,
        session_id: String::new(),
        props: child.props.unwrap_or_default(),
    };
    NewTree { item, reference: child.reference.unwrap_or_default(), blockers: child.blockers, children }
}

fn need_caller<'a>(ctx: &Ctx<'a>) -> Result<&'a str, RpcError> {
    ctx.caller.ok_or_else(|| RpcError::new(ErrorKind::Invalid, "assign needs KTRLR_SESSION"))?.assignee()
}

pub fn task_handlers(router: &mut Router) {
    router.bind::<TaskCreate>(|ctx, input| {
        let session_id = if input.assign { need_caller(ctx)?.to_string() } else { String::new() };
        let repo = input.repo.unwrap_or_default();
        let children = input.children.into_iter().map(|child| child_tree(child, &repo)).collect();
        let root = NewItem {
            kind: input.kind.unwrap_or(ItemType::Task),
            title: input.title,
            desc: input.desc.unwrap_or_default(),
            parent_id: input.parent_id,
            repo,
            tags: input.tags,
            session_id,
            props: input.props.unwrap_or_default(),
        };
        let tree = NewTree { item: root, reference: String::new(), blockers: Vec::new(), children };
        let (task, refs, changes) = ctx.state.tasks.create_tree(tree).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(TaskCreateOut { task, refs })
    });

    router.bind::<TaskList>(|ctx, input| {
        let filter = ListFilter {
            epic_id: input.epic_id,
            status: input.status.unwrap_or(StatusFilter::Open).status(),
            session_id: input.session_id,
            repo: input.repo,
            tags: input.tags,
            archived: input.archived,
        };
        Ok(TaskListOut { tasks: ctx.state.tasks.list(&filter).map_err(store_error)?, machines: Vec::new() })
    });

    router.bind::<TaskShow>(|ctx, input| {
        let task = ctx.state.tasks.get(&input.id).map_err(store_error)?;
        let comments = ctx.state.tasks.comments(&input.id).map_err(store_error)?;
        Ok(TaskShowOut { task, comments })
    });

    router.bind::<TaskUpdate>(|ctx, input| {
        let session_id = if input.assign {
            Some(need_caller(ctx)?.to_string())
        } else if input.unassign {
            Some(String::new())
        } else {
            input.assign_session
        };
        let update = ItemUpdate {
            status: input.status,
            title: input.title,
            desc: input.desc,
            session_id,
            clear_tags: input.clear_tags,
            add_tags: input.add_tag,
            remove_tags: input.remove_tag,
            add_blocker: input.add_blocker,
            remove_blocker: input.remove_blocker,
            parent_id: input.parent_id,
            props: input.props,
        };
        let (item, changes) = ctx.state.tasks.update(&input.id, update).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(item)
    });

    router.bind::<TaskDelete>(|ctx, input| {
        let changes = ctx.state.tasks.delete(&input.id).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(TaskDeleteOut { id: input.id })
    });

    router.bind::<TaskPrune>(|ctx, input| {
        let age = parse_age(input.older_than.as_deref().unwrap_or(DEFAULT_PRUNE_AGE))?;
        let cutoff = Timestamp::now().0.saturating_sub(i64::try_from(age).unwrap_or(i64::MAX).saturating_mul(1_000_000_000));
        let statuses = if input.status.is_empty() { vec![PruneStatus::Done, PruneStatus::Cancelled] } else { input.status };
        let finished = |item: &Item| statuses.iter().any(|s| matches!((s, item.status), (PruneStatus::Done, Status::Done) | (PruneStatus::Cancelled, Status::Cancelled)));
        let items = ctx.state.tasks.all().map_err(store_error)?;
        let deleted = prunable(&items, |item| finished(item) && item.updated_at.0 < cutoff);
        if !input.dry_run {
            for id in &deleted {
                let changes = ctx.state.tasks.delete(id).map_err(store_error)?;
                publish_changes(ctx.state, changes);
            }
        }
        Ok(TaskPruneOut { deleted, dry_run: input.dry_run })
    });

    router.bind::<TaskArchive>(|ctx, input| {
        let (item, changes) = ctx.state.tasks.archive(&input.id).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(item)
    });

    router.bind::<TaskRestore>(|ctx, input| {
        let (item, changes) = ctx.state.tasks.restore(&input.id).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(item)
    });

    router.bind::<TaskComment>(|ctx, input| {
        let (comment, changes) = ctx.state.tasks.comment(&input.id, &input.message, input.props.unwrap_or_default()).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(comment)
    });

    router.bind::<TaskGroupSet>(|ctx, input| {
        let group = ctx.state.tasks.set_task_group(&input.namespace, &input.values).map_err(store_error)?;
        publish_groups_changed(&mut ctx.state.hub, &group.namespace);
        Ok(TaskGroupOut { machine: LOCAL.to_owned(), namespace: group.namespace, values: group.values })
    });

    router.bind::<TaskGroupDelete>(|ctx, input| {
        let namespace = ktrlr_tasks::clean_namespace(&input.namespace).map_err(store_error)?;
        ctx.state.tasks.delete_task_group(&namespace).map_err(store_error)?;
        publish_groups_changed(&mut ctx.state.hub, &namespace);
        Ok(TaskGroupDeleteOut { machine: LOCAL.to_owned(), namespace })
    });

    // The hub merges the machines; this answers the daemon's own records, each as an entry of one machine.
    router.bind::<TaskGroupList>(|ctx, _input| {
        let groups = ctx.state.tasks.task_groups().map_err(store_error)?;
        let groups = groups.into_iter().map(|group| TaskGroupEntry { namespace: group.namespace, values: group.values, machines: vec![LOCAL.to_owned()] }).collect();
        Ok(TaskGroupListOut { groups, machines: Vec::new() })
    });

    router.bind::<TaskNext>(|ctx, input| {
        let caller = if input.assign { Some(need_caller(ctx)?) } else { ctx.caller.map(|caller| caller.id.as_str()) };
        let filter = NextFilter { epic_id: input.epic_id, repo: input.repo, session_id: caller.map(str::to_string) };
        let item = ctx.state.tasks.next(&filter).map_err(store_error)?;
        let Some(caller) = caller.filter(|_| input.assign && item.status == Status::Open) else {
            return Ok(item);
        };
        let claim = ItemUpdate { status: Some(Status::InProgress), session_id: Some(caller.to_string()), ..ItemUpdate::default() };
        let (claimed, changes): (Item, _) = ctx.state.tasks.update(&item.id, claim).map_err(store_error)?;
        publish_changes(ctx.state, changes);
        Ok(claimed)
    });
}

/// The items that qualify and have only qualifying items under them, each after every item under it, so the store's refusal to delete a parent with children never fires.
fn prunable(items: &[Item], qualifies: impl Fn(&Item) -> bool) -> Vec<String> {
    let mut children: BTreeMap<&str, Vec<&Item>> = BTreeMap::new();
    for item in items {
        let mut parents = vec![item.parent_id.as_str(), item.epic_id.as_str()];
        parents.dedup();
        for parent in parents.into_iter().filter(|p| !p.is_empty()) {
            children.entry(parent).or_default().push(item);
        }
    }
    // An item's height is 0 with nothing under it, else one more than its highest child; None when it or anything under it stays.
    fn height<'a>(item: &'a Item, children: &BTreeMap<&str, Vec<&'a Item>>, qualifies: &dyn Fn(&Item) -> bool, memo: &mut BTreeMap<&'a str, Option<usize>>) -> Option<usize> {
        if let Some(known) = memo.get(item.id.as_str()) {
            return *known;
        }
        let mut found = qualifies(item).then_some(0);
        for child in children.get(item.id.as_str()).into_iter().flatten() {
            found = match (found, height(child, children, qualifies, memo)) {
                (Some(own), Some(below)) => Some(own.max(below + 1)),
                _ => None,
            };
        }
        memo.insert(&item.id, found);
        found
    }
    let mut memo = BTreeMap::new();
    let mut going: Vec<(usize, &str)> = items.iter().filter_map(|item| height(item, &children, &qualifies, &mut memo).map(|h| (h, item.id.as_str()))).collect();
    going.sort();
    going.into_iter().map(|(_, id)| id.to_owned()).collect()
}

/// Archives the finished trees older than `tasks.archive_after`. The scheduler runs it every minute and on a config change.
pub(crate) fn archive_finished(inner: &crate::Inner) {
    let after = match crate::lock(&inner.config).tasks.archive_after() {
        Ok(Some(after)) => after,
        Ok(None) | Err(_) => return,
    };
    let age = i64::try_from(after.as_nanos()).unwrap_or(i64::MAX);
    let cutoff = Timestamp(Timestamp::now().0.saturating_sub(age));
    let mut state = inner.state();
    match state.tasks.archive_finished(cutoff) {
        Ok(changes) => publish_changes(&mut state, changes),
        Err(e) => {
            // The trees before the one that failed are archived all the same.
            crate::share::tasks_changed(&mut state, &[]);
            tracing::warn!(error = %e, "cannot archive finished tasks");
        }
    }
}
