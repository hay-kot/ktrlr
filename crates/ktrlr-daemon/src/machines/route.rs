//! The router in front of the session handlers (remote-machines design,
//! Decision 6). An op that names a machine, through a qualified id or a
//! `machine` input, goes to that machine's daemon over its call stream. A
//! list asks every machine and merges. Everything else runs here.
//!
//! The hub forwards every id as `local/<id>` and every create as
//! `machine: "local"`, so the remote runs it on its own data and never
//! relays it to a machine it links to itself.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::agent::sessions::{MachineStatus, SessionListIn};
use ktrlr_ops::core::machines::{LOCAL, LinkState};
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::Timestamp;
use serde_json::{Value, json};
use sessions::view::SessionView;

use super::conn::Deadline;
use super::qualify;
use super::remote::cached_sessions;
use super::tasks;
use crate::{Inner, State};

/// Ops whose target is a session reference under `session`.
const BY_SESSION: &[&str] = &["session.show", "session.read", "session.send", "session.stop", "session.start", "session.open", "session.risk", "session.recycle", "session.delete"];
/// Ops that only read: a failed call cannot have changed anything.
/// `task.next` is a write only with `assign`, and the hub refuses that for another machine, so a forwarded one reads.
const READS: &[&str] = &["session.show", "session.read", "session.risk", "session.list", "task.show", "task.list", "task.next", "workspace.list", "workspace.show", "workspace.library"];
/// How long `session.send` with `wait` may take when it gives no timeout.
const DEFAULT_SEND_WAIT: f64 = 180.0;
/// How long a call waits for a daemon that has just started to read core's machine list.
const FIRST_SYNC_WAIT: Duration = Duration::from_secs(3);

pub(crate) enum Routed {
    /// Run the op here, with these params.
    Here(Value),
    Done(Result<Value, RpcError>),
}

pub(crate) fn route(inner: &Arc<Inner>, caller: Option<&str>, method: &str, params: Value) -> Routed {
    match method {
        "session.list" => list(inner, caller, params),
        "session.create" => create(inner, params),
        "session.update" => by_reference(inner, method, "id", params),
        _ if BY_SESSION.contains(&method) => by_reference(inner, method, "session", params),
        _ if method.starts_with("task.") => tasks::route(inner, caller, method, params),
        _ if method.starts_with("workspace.") => super::workspace_route::route(inner, caller, method, params),
        _ => Routed::Here(params),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Here,
    There(String),
}

pub(super) fn linked(inner: &Inner, name: &str) -> bool {
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    inner.state().links.entries.contains_key(name)
}

/// Splits `box/s-1a2b` into the machine and the id. A reference with no machine part, or whose first part is no machine, is this daemon's own:
/// session names may hold a slash, so `fix/menu` stays a name. This is Decision 5's bare id, accepted until the app qualifies its ids.
pub(super) fn split<'a>(inner: &Inner, reference: &'a str) -> (Target, &'a str) {
    match reference.split_once('/') {
        Some((LOCAL, rest)) if !rest.is_empty() => (Target::Here, rest),
        Some((machine, rest)) if !rest.is_empty() && linked(inner, machine) => (Target::There(machine.to_owned()), rest),
        _ => (Target::Here, reference),
    }
}

fn by_reference(inner: &Arc<Inner>, method: &str, key: &str, mut params: Value) -> Routed {
    let Some(reference) = params.get(key).and_then(Value::as_str).map(str::to_owned) else { return Routed::Here(params) };
    match split(inner, &reference) {
        (Target::Here, id) => {
            params[key] = json!(id);
            Routed::Here(params)
        }
        (Target::There(machine), id) => {
            params[key] = json!(format!("{LOCAL}/{id}"));
            let wait = send_wait(method, &params);
            Routed::Done(forward(inner, &machine, method, params, wait))
        }
    }
}

fn send_wait(method: &str, params: &Value) -> Duration {
    if method == "session.send" && params["wait"].as_bool() == Some(true) {
        Duration::from_secs_f64(params["timeout"].as_f64().unwrap_or(DEFAULT_SEND_WAIT).clamp(0.0, 86_400.0))
    } else {
        Duration::ZERO
    }
}

pub(super) fn not_linked(name: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no machine {name:?} in core's list")).hint("ktrl machine list shows them; ktrl machine add adds one")
}

/// Calls `method` on `machine` and qualifies the reply. The caller has already made every id in `params` the remote's own.
pub(super) fn forward(inner: &Arc<Inner>, machine: &str, method: &str, params: Value, extra_wait: Duration) -> Result<Value, RpcError> {
    let changes = !READS.contains(&method);
    let Some(conn) = inner.machines.conn(machine) else { return Err(unreachable(inner, machine, changes)) };
    let link = crate::lock(&inner.config).link.clone();
    let within = if changes { link.change() } else { link.read() } + extra_wait;
    let mut reply = conn.call(method, params, Deadline { within, write_line: link.write(), changes })?;
    qualify::reply(machine, method, &mut reply);
    Ok(reply)
}

fn unreachable(inner: &Inner, machine: &str, changes: bool) -> RpcError {
    let state = inner.state().links.entries.get(machine).map_or("offline", |entry| super::view(machine, entry).link.as_str());
    let message = if changes { format!("{machine} is {state}; nothing changed") } else { format!("{machine} is {state}") };
    RpcError::new(ErrorKind::Unavailable, message).hint(format!("ktrl machine connect {machine} retries now"))
}

/// The machines a create names: the top-level `machine`, or each entry's.
fn create_machines(params: &Value) -> Vec<String> {
    let name = |value: &Value| value["machine"].as_str().unwrap_or(LOCAL).to_owned();
    match params.get("sessions").and_then(Value::as_array) {
        Some(entries) => entries.iter().map(name).collect(),
        None => vec![name(params)],
    }
}

fn create(inner: &Arc<Inner>, mut params: Value) -> Routed {
    let named: BTreeSet<String> = create_machines(&params).into_iter().collect();
    let remote: Vec<&String> = named.iter().filter(|m| *m != LOCAL).collect();
    if remote.is_empty() {
        return Routed::Here(params);
    }
    if named.len() > 1 {
        let all: Vec<&str> = named.iter().map(String::as_str).collect();
        return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("a batch must name one machine; it names {}", all.join(", "))).hint("send one session.create per machine")));
    }
    let machine = remote[0].clone();
    if !linked(inner, &machine) {
        return Routed::Done(Err(RpcError::new(ErrorKind::Unavailable, format!("machine {machine:?} is not connected")).hint("ktrl machine list shows the machines this daemon links to")));
    }
    if let Some(entries) = params.get_mut("sessions").and_then(Value::as_array_mut) {
        entries.iter_mut().for_each(|entry| entry["machine"] = json!(LOCAL));
    } else {
        params["machine"] = json!(LOCAL);
    }
    Routed::Done(forward(inner, &machine, "session.create", params, Duration::ZERO))
}

fn list(inner: &Arc<Inner>, caller: Option<&str>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<SessionListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |row: &Value| wanted(&input, row);
    let how = Merge { method: "session.list", key: "sessions", qualify_row: qualify::session_view, cached: cached_sessions, keep: &keep };
    // Every remote lists only its own sessions, whatever it links to.
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(sessions, machines)| json!({ "sessions": sessions, "machines": machines })))
}

/// What differs between the lists the hub merges: the rows' key in a reply, how a remote's row is qualified, where its cached rows are, and which of them a filter keeps.
pub(super) struct Merge<'a> {
    pub method: &'static str,
    pub key: &'static str,
    pub qualify_row: fn(&str, &mut Value),
    pub cached: fn(&State, &str) -> Option<(Timestamp, Vec<Value>)>,
    pub keep: &'a (dyn Fn(&Value) -> bool + Sync),
}

/// Asks this daemon and every linked machine `wanted` allows, in parallel, and joins their rows: the local ones first, then each machine's.
pub(super) fn merged(inner: &Arc<Inner>, caller: Option<&str>, wanted: Option<&str>, local_params: &Value, remote_params: &Value, how: &Merge) -> Result<(Vec<Value>, Vec<MachineStatus>), RpcError> {
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    let names: Vec<String> = inner.state().links.entries.keys().filter(|name| wanted.is_none_or(|w| w == name.as_str())).cloned().collect();
    let with_local = wanted.is_none_or(|w| w == LOCAL);
    if !with_local && names.is_empty() {
        return Err(not_linked(wanted.unwrap_or_default()));
    }
    let list_deadline = crate::lock(&inner.config).link.list();

    let (own, answers) = std::thread::scope(|scope| {
        let jobs: Vec<_> = names.iter().map(|name| scope.spawn(|| list_machine(inner, name, how, remote_params, list_deadline))).collect();
        let own = with_local.then(|| crate::call_here(inner, caller, how.method, local_params.clone()));
        (own, jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>())
    });

    let (mut rows, mut machines) = (Vec::new(), Vec::new());
    if let Some(own) = own {
        let mut own = own?;
        if let Some(Value::Array(own_rows)) = own.get_mut(how.key).map(Value::take) {
            rows = own_rows;
        }
        machines.push(MachineStatus { name: LOCAL.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
    }
    for (machine_rows, status) in answers {
        rows.extend(machine_rows);
        machines.push(status);
    }
    Ok((rows, machines))
}

/// One machine's part of a merged list: its live rows, or its cached rows marked stale when it cannot answer within `deadline`.
fn list_machine(inner: &Arc<Inner>, name: &str, how: &Merge, params: &Value, deadline: Duration) -> (Vec<Value>, MachineStatus) {
    let link = crate::lock(&inner.config).link.clone();
    let live = inner.machines.conn(name).map(|conn| conn.call(how.method, params.clone(), Deadline { within: deadline, write_line: link.write(), changes: false }));
    let mut error = None;
    match live {
        Some(Ok(mut reply)) => {
            let mut rows = match reply.get_mut(how.key).map(Value::take) {
                Some(Value::Array(rows)) => rows,
                _ => Vec::new(),
            };
            rows.iter_mut().for_each(|row| (how.qualify_row)(name, row));
            return (rows, MachineStatus { name: name.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
        }
        Some(Err(e)) => error = Some(e.message),
        None => {}
    }
    let state = inner.state();
    let entry = state.links.entries.get(name);
    let link_state = entry.map_or(LinkState::Offline, |entry| super::view(name, entry).link);
    let error = error.or_else(|| entry.and_then(|entry| entry.error.clone())).or_else(|| Some(format!("{name} is {}", link_state.as_str())));
    match (how.cached)(&state, name) {
        Some((as_of, rows)) => {
            let rows = rows
                .into_iter()
                .filter(|row| (how.keep)(row))
                .map(|mut row| {
                    (how.qualify_row)(name, &mut row);
                    row
                })
                .collect();
            (rows, MachineStatus { name: name.to_owned(), state: link_state, as_of: Some(as_of), error, stale: true })
        }
        None => (Vec::new(), MachineStatus { name: name.to_owned(), state: link_state, as_of: None, error, stale: false }),
    }
}

/// The list's filters, applied to a cached row as the machine's own handler applies them to a live one.
fn wanted(input: &SessionListIn, row: &Value) -> bool {
    let Ok(view) = serde_json::from_value::<SessionView>(row.clone()) else { return true };
    let session = &view.session;
    input.state.map_or(session.state.holds_name(), |filter| crate::agent_sessions::wants(filter, session.state)) && input.repo.as_ref().is_none_or(|repo| session.repo.eq_ignore_ascii_case(repo)) && sessions::tags::has_all(&session.tags, &input.tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_create_names_its_machines_from_the_top_or_from_each_entry() {
        assert_eq!(create_machines(&json!({"name": "a"})), ["local"]);
        assert_eq!(create_machines(&json!({"name": "a", "machine": "box"})), ["box"]);
        assert_eq!(create_machines(&json!({"sessions": [{"name": "a"}, {"name": "b", "machine": "box"}]})), ["local", "box"]);
    }

    #[test]
    fn a_send_waits_as_long_as_its_timeout() {
        assert_eq!(send_wait("session.send", &json!({"wait": true, "timeout": 20.0})), Duration::from_secs(20));
        assert_eq!(send_wait("session.send", &json!({"wait": true})), Duration::from_secs(180));
        assert_eq!(send_wait("session.send", &json!({"text": "hi"})), Duration::ZERO);
        assert_eq!(send_wait("session.stop", &json!({"wait": true})), Duration::ZERO);
    }
}
