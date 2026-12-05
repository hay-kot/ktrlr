use ktrlr_ops::core::tasks::{TaskComment, TaskCreate, TaskDelete, TaskDeleteOut, TaskList, TaskNext, TaskShow, TaskShowOut, TaskListOut, TaskUpdate};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ktrlr_tasks::{Change, Item, ItemType, ItemUpdate, ListFilter, NewItem, NextFilter, Status, StatusFilter, TaskError};

use crate::{Ctx, EventHub, Router};

/// Maps a store error to the wire. `From` cannot do it: both types belong to
/// other crates.
pub(crate) fn task_error(error: TaskError) -> RpcError {
    match error {
        TaskError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        TaskError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        TaskError::Cycle { .. } => RpcError::new(ErrorKind::Conflict, error.to_string()),
        TaskError::TooNew { .. } => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        TaskError::Db(cause) => {
            tracing::error!(error = %cause, "task store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

/// Publishes in the order the store reports. Callers hold the state lock, so a
/// snapshot never falls between a write and its events.
pub(crate) fn publish_changes(hub: &mut EventHub, changes: Vec<Change>) {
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

fn need_caller<'a>(ctx: &Ctx<'a>) -> Result<&'a str, RpcError> {
    ctx.caller.map(|caller| caller.id.as_str()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, "assign needs KTRLR_SESSION"))
}

pub fn task_handlers(router: &mut Router) {
    router.bind::<TaskCreate>(|ctx, input| {
        let session_id = if input.assign { need_caller(ctx)?.to_string() } else { String::new() };
        let new = NewItem {
            kind: input.kind.unwrap_or(ItemType::Task),
            title: input.title,
            desc: input.desc.unwrap_or_default(),
            parent_id: input.parent_id,
            repo: input.repo.unwrap_or_default(),
            tags: input.tags,
            session_id,
            props: input.props.unwrap_or_default(),
        };
        let (item, changes) = ctx.state.tasks.create(new).map_err(task_error)?;
        publish_changes(&mut ctx.state.hub, changes);
        Ok(item)
    });

    router.bind::<TaskList>(|ctx, input| {
        let filter = ListFilter {
            epic_id: input.epic_id,
            status: input.status.unwrap_or(StatusFilter::Open).status(),
            session_id: input.session_id,
            repo: input.repo,
            tags: input.tags,
        };
        Ok(TaskListOut { tasks: ctx.state.tasks.list(&filter).map_err(task_error)?, machines: Vec::new() })
    });

    router.bind::<TaskShow>(|ctx, input| {
        let task = ctx.state.tasks.get(&input.id).map_err(task_error)?;
        let comments = ctx.state.tasks.comments(&input.id).map_err(task_error)?;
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
            props: input.props,
        };
        let (item, changes) = ctx.state.tasks.update(&input.id, update).map_err(task_error)?;
        publish_changes(&mut ctx.state.hub, changes);
        Ok(item)
    });

    router.bind::<TaskDelete>(|ctx, input| {
        let changes = ctx.state.tasks.delete(&input.id).map_err(task_error)?;
        publish_changes(&mut ctx.state.hub, changes);
        Ok(TaskDeleteOut { id: input.id })
    });

    router.bind::<TaskComment>(|ctx, input| {
        let (comment, changes) = ctx.state.tasks.comment(&input.id, &input.message, input.props.unwrap_or_default()).map_err(task_error)?;
        publish_changes(&mut ctx.state.hub, changes);
        Ok(comment)
    });

    router.bind::<TaskNext>(|ctx, input| {
        let caller = if input.assign { Some(need_caller(ctx)?) } else { ctx.caller.map(|caller| caller.id.as_str()) };
        let filter = NextFilter { epic_id: input.epic_id, repo: input.repo, session_id: caller.map(str::to_string) };
        let item = ctx.state.tasks.next(&filter).map_err(task_error)?;
        let Some(caller) = caller.filter(|_| input.assign && item.status == Status::Open) else {
            return Ok(item);
        };
        let claim = ItemUpdate { status: Some(Status::InProgress), session_id: Some(caller.to_string()), ..ItemUpdate::default() };
        let (claimed, changes): (Item, _) = ctx.state.tasks.update(&item.id, claim).map_err(task_error)?;
        publish_changes(&mut ctx.state.hub, changes);
        Ok(claimed)
    });
}
