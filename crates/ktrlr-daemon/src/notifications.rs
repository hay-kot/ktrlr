//! Notification history: alerts for the person, kept by this daemon for targets on any
//! machine. Every append and read goes out as a `notification` event that carries only the
//! ids; a client reads `notification.list` again.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::notifications::{
    InputActive, InputActiveIn, InputActiveOut, NotificationList, NotificationListIn, NotificationListOut, NotificationRaise, NotificationRaiseIn, NotificationRead, NotificationReadIn,
    NotificationReadOut, ReadSelection,
};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::json;
use sessions::{NewNotification, Notification, NotificationKind, ReadWhich};

use crate::errors::store_error;
use crate::{Caller, Ctx, Inner, Router, State};
use ktrlr_ops::core::machines::{LOCAL, LinkState};

fn publish(state: &mut State, machine: &str, op: &str, ids: &[i64]) {
    state.hub.publish(Topic::Notifications, "notification", json!({ "machine": machine, "op": op, "ids": ids }));
}

/// Stores a notification and tells subscribers. The daemon's own agent watch calls this too.
pub(crate) fn append(state: &mut State, new: &NewNotification) -> Result<Notification, RpcError> {
    let stored = state.sessions.append_notification(new, Timestamp::now()).map_err(store_error)?;
    publish(state, &stored.machine, "appended", &[stored.id]);
    crate::push::queue(state, &stored);
    Ok(stored)
}

fn raise(state: &mut State, input: &NotificationRaiseIn) -> Result<Notification, RpcError> {
    let (machine, target) = input.target()?;
    let kind = input.kind.map_or(NotificationKind::System, Into::into);
    let new = NewNotification::raised(&machine, kind, input.level.unwrap_or_default().into(), input.title.trim(), input.body.clone(), input.source.clone(), target);
    append(state, &new)
}

fn list(state: &State, input: &NotificationListIn) -> Result<NotificationListOut, RpcError> {
    let notifications = state.sessions.notifications(input.before, input.limit(), input.unread, input.kind.map(Into::into), input.machine.as_deref()).map_err(store_error)?;
    let unread = state.sessions.unread_notifications().map_err(store_error)?;
    let settled = notifications.iter().filter(|row| row.read_at.is_none() && !crate::push::still_waits(state, row)).map(|row| row.id).collect();
    Ok(NotificationListOut { notifications, unread, settled })
}

fn read(state: &mut State, input: &NotificationReadIn) -> Result<NotificationReadOut, RpcError> {
    let selection = input.selection()?;
    let which = match &selection {
        ReadSelection::Ids(ids) => ReadWhich::Ids(ids),
        ReadSelection::Target { machine, target } => ReadWhich::Target { machine, target },
        ReadSelection::All => ReadWhich::All,
    };
    mark_read(state, which).map(|changed| NotificationReadOut { changed })
}

/// Marks rows read and tells subscribers. Answers how many were unread.
pub(crate) fn mark_read(state: &mut State, which: ReadWhich) -> Result<u64, RpcError> {
    let changed = state.sessions.mark_notifications_read(which, Timestamp::now()).map_err(store_error)?;
    let mut by_machine: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for row in &changed {
        by_machine.entry(&row.machine).or_default().push(row.id);
    }
    for (machine, ids) in by_machine {
        publish(state, machine, "read", &ids);
    }
    Ok(changed.len() as u64)
}

/// The app with the newest input report, or None before any report.
pub(crate) fn most_recent_app(state: &State) -> Option<String> {
    state.apps.most_recent()
}

/// How long the report to a linked machine may take. The person is not waiting on it.
const REPORT_PASS_ON: Duration = Duration::from_secs(5);

/// Records the report. A report that came from a person's app also goes to every connected linked machine, so a notification raised there
/// names the app on this side. The pass-on carries `relayed`, so the other side records it and goes no further, and two machines that link
/// to each other cannot loop.
fn input_active(inner: &Arc<Inner>, caller: Option<&Caller>, input: InputActiveIn) -> Result<InputActiveOut, RpcError> {
    let linked: Vec<String> = {
        let mut state = inner.state();
        if state.apps.report(&input.app, !input.no_input, input.sessions_on(LOCAL)) {
            inner.check_git_soon();
        }
        if !input.no_input {
            state.apps.input_seen(inner.push_now());
        }
        let from_another_machine = input.relayed || caller.is_some_and(|c| c.foreign_machine.is_some());
        if from_another_machine { Vec::new() } else { state.links.entries.iter().filter(|(_, entry)| entry.link == LinkState::Connected).map(|(name, _)| name.clone()).collect() }
    };
    if !linked.is_empty() {
        let inner = Arc::clone(inner);
        std::thread::spawn(move || {
            for machine in linked {
                // A ktrl that does not know `no_input` would take the report as input and send its notifications to this app.
                if input.no_input && !inner.machines.conn(&machine).is_some_and(|conn| conn.takes("input.active", "no_input")) {
                    continue;
                }
                let pass_on = |params| crate::machines::forward(&inner, &machine, "input.active", params, REPORT_PASS_ON);
                let sent = match input.sessions_on(&machine) {
                    None => pass_on(json!({ "app": input.app, "relayed": true })),
                    Some(sessions) => match pass_on(json!({ "app": input.app, "relayed": true, "sessions": sessions, "no_input": input.no_input })) {
                        // An older ktrl knows only about input. It checks every session often, so it needs no list.
                        Err(error) if error.kind() == ErrorKind::Unsupported && !input.no_input => pass_on(json!({ "app": input.app, "relayed": true })),
                        sent => sent,
                    },
                };
                if let Err(error) = sent {
                    tracing::debug!(%machine, %error, "input report not passed on");
                }
            }
        });
    }
    Ok(InputActiveOut {})
}

pub fn notification_handlers(router: &mut Router) {
    router.bind_free::<InputActive>(|inner, caller, input| input_active(inner, caller, input));
    router.bind::<NotificationRaise>(|ctx: &mut Ctx, input| raise(ctx.state, &input));
    router.bind::<NotificationList>(|ctx: &mut Ctx, input| list(ctx.state, &input));
    router.bind::<NotificationRead>(|ctx: &mut Ctx, input| read(ctx.state, &input));
}
