//! Notification history: alerts for the person, kept by this daemon for targets on any
//! machine. Every append and read goes out as a `notification` event that carries only the
//! ids; a client reads `notification.list` again.

use std::collections::BTreeMap;

use ktrlr_ops::agent::notifications::{NotificationList, NotificationListIn, NotificationListOut, NotificationRaise, NotificationRaiseIn, NotificationRead, NotificationReadIn, NotificationReadOut, ReadSelection};
use ktrlr_proto::{RpcError, Topic};
use ktrlr_tasks::Timestamp;
use serde_json::json;
use sessions::{NewNotification, Notification, NotificationKind, ReadWhich};

use crate::agent_sessions::session_error;
use crate::{Ctx, Router, State};

fn publish(state: &mut State, machine: &str, op: &str, ids: &[i64]) {
    state.hub.publish(Topic::Notifications, "notification", json!({ "machine": machine, "op": op, "ids": ids }));
}

/// Stores a notification and tells subscribers. The daemon's own agent watch calls this too.
pub(crate) fn append(state: &mut State, new: &NewNotification) -> Result<Notification, RpcError> {
    let stored = state.sessions.append_notification(new, Timestamp::now()).map_err(session_error)?;
    publish(state, &stored.machine, "appended", &[stored.id]);
    Ok(stored)
}

fn raise(state: &mut State, input: &NotificationRaiseIn) -> Result<Notification, RpcError> {
    let (machine, target) = input.target()?;
    let kind = input.kind.map_or(NotificationKind::System, Into::into);
    let new = NewNotification::raised(&machine, kind, input.level.unwrap_or_default().into(), input.title.trim(), input.body.clone(), input.source.clone(), target);
    append(state, &new)
}

fn list(state: &State, input: &NotificationListIn) -> Result<NotificationListOut, RpcError> {
    let notifications = state.sessions.notifications(input.before, input.limit(), input.unread, input.kind.map(Into::into), input.machine.as_deref()).map_err(session_error)?;
    let unread = state.sessions.unread_notifications().map_err(session_error)?;
    Ok(NotificationListOut { notifications, unread })
}

fn read(state: &mut State, input: &NotificationReadIn) -> Result<NotificationReadOut, RpcError> {
    let selection = input.selection()?;
    let which = match &selection {
        ReadSelection::Ids(ids) => ReadWhich::Ids(ids),
        ReadSelection::Target { machine, target } => ReadWhich::Target { machine, target },
        ReadSelection::All => ReadWhich::All,
    };
    let changed = state.sessions.mark_notifications_read(which, Timestamp::now()).map_err(session_error)?;
    let mut by_machine: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for row in &changed {
        by_machine.entry(&row.machine).or_default().push(row.id);
    }
    for (machine, ids) in by_machine {
        publish(state, machine, "read", &ids);
    }
    Ok(NotificationReadOut { changed: changed.len() as u64 })
}

pub fn notification_handlers(router: &mut Router) {
    router.bind::<NotificationRaise>(|ctx: &mut Ctx, input| raise(ctx.state, &input));
    router.bind::<NotificationList>(|ctx: &mut Ctx, input| list(ctx.state, &input));
    router.bind::<NotificationRead>(|ctx: &mut Ctx, input| read(ctx.state, &input));
}
