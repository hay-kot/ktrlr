//! Task ops through the hub (remote-machines design, Decision 5). An item lives
//! on one machine and its id names it (`box/t-1a2b`); a bare id or
//! `local/<id>` is this daemon's own. A create or a next names its machine with
//! `machine` or through the machine part of its parent or epic, and the two
//! must agree.
//!
//! Links stay on the record's machine: a blocker, an assigned session or a
//! parent of another machine is invalid. The hub strips the machine part before
//! it forwards, so the remote runs the op on its own data.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ktrlr_kernel::tags;
use ktrlr_ops::agent::tasks::TaskListIn;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::tasks::{TaskGroupEntry, TaskGroupListIn, merge_declared};
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::{Item, Status, StatusFilter};
use serde_json::{Value, json};

use super::qualify;
use super::remote::cached_tasks;
use super::route::{Merge, Routed, Target, forward, linked, merged, split};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "task.list" => list(inner, caller, params),
        "task.create" => forward_single(inner, method, "parent_id", with_caller_repo(inner, caller, params)),
        "task.next" => forward_single(inner, method, "epic_id", params),
        "task.show" | "task.update" | "task.delete" | "task.comment" | "task.archive" | "task.restore" => by_id(inner, method, params),
        _ => Routed::Here(params),
    }
}

fn invalid(message: String) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message).hint("an id of another machine starts with its name (box/t-1a2b); links stay on one machine")
}

fn name(target: &Target) -> &str {
    match target {
        Target::Here => LOCAL,
        Target::There(machine) => machine,
    }
}

/// The one machine an op targets, from its `machine` input and the machine part of each reference, with each reference as that machine knows it.
/// A reference with no machine part is this daemon's own, so it disagrees with another machine's `machine`. None means the op named no machine at all.
fn resolve(inner: &Inner, machine: Option<&str>, references: &[(&str, Option<&str>)]) -> Result<(Option<Target>, Vec<Option<String>>), RpcError> {
    let mut target = machine.map(|m| if m == LOCAL { Target::Here } else { Target::There(m.to_owned()) });
    let mut own = Vec::new();
    for (what, reference) in references {
        let Some(reference) = reference.filter(|reference| !reference.is_empty()) else {
            own.push(None);
            continue;
        };
        let (found, rest) = split(inner, reference);
        match &target {
            Some(chosen) if *chosen != found => return Err(invalid(format!("the op is on {} but {what} {reference:?} is on {}", name(chosen), name(&found)))),
            _ => target = Some(found),
        }
        own.push(Some(rest.to_owned()));
    }
    Ok((target, own))
}

fn connected(inner: &Inner, target: &Target) -> Result<(), RpcError> {
    match target {
        Target::There(machine) if !linked(inner, machine) => {
            Err(RpcError::new(ErrorKind::Unavailable, format!("machine {machine:?} is not connected")).hint("ktrl machine list shows the machines this daemon links to"))
        }
        _ => Ok(()),
    }
}

fn assign_is_local_only(params: &Value, machine: &str) -> Result<(), RpcError> {
    if params["assign"].as_bool() == Some(true) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("assign is for tasks on the local machine; {machine} cannot tell which session on this machine is the caller"))
            .hint("name the session instead: task update <id> --assign-session <session>"));
    }
    Ok(())
}

/// A create without `repo` takes the calling session's repo. The hub fills it in before it forwards, because only this
/// machine knows its own sessions; a present `repo`, even an empty one, is the caller's choice and stays.
fn with_caller_repo(inner: &Inner, caller: Option<&Caller>, mut params: Value) -> Value {
    let Some(caller) = caller.filter(|caller| caller.foreign_machine.is_none()) else { return params };
    if params.get("repo").is_some_and(|repo| !repo.is_null()) {
        return params;
    }
    let repo = inner.state().sessions.get(&caller.id).map(|session| session.repo).unwrap_or_default();
    if !repo.is_empty() {
        params["repo"] = json!(repo);
    }
    params
}

/// A create or a next: its machine comes from `machine` or from the one reference `key`, and that reference reaches the machine as its own.
fn forward_single(inner: &Arc<Inner>, method: &str, key: &str, mut params: Value) -> Routed {
    let resolved = resolve(inner, params["machine"].as_str(), &[(key, params[key].as_str())]).and_then(|(target, mut own)| {
        let target = target.unwrap_or(Target::Here);
        connected(inner, &target)?;
        Ok((target, own.remove(0)))
    });
    let (target, reference) = match resolved {
        Ok(found) => found,
        Err(e) => return Routed::Done(Err(e)),
    };
    if let Some(reference) = reference {
        params[key] = json!(reference);
    }
    let Target::There(machine) = target else { return Routed::Here(params) };
    if let Err(e) = assign_is_local_only(&params, &machine) {
        return Routed::Done(Err(e));
    }
    params["machine"] = json!(LOCAL);
    Routed::Done(forward(inner, &machine, method, params, Duration::ZERO))
}

/// A link a task update names, as the machine of the task knows it. Links stay on that machine.
fn own_link(inner: &Inner, task_machine: &Target, field: &str, value: &str) -> Result<String, RpcError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    let (found, rest) = split(inner, value);
    if found == *task_machine { Ok(rest.to_owned()) } else { Err(invalid(format!("{field} {value:?} is on {}, but the task is on {}", name(&found), name(task_machine)))) }
}

fn by_id(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let Some(reference) = params["id"].as_str().map(str::to_owned) else { return Routed::Here(params) };
    let (target, id) = split(inner, &reference);
    params["id"] = json!(id);
    if method == "task.update" {
        for field in ["add_blocker", "remove_blocker", "assign_session", "parent_id"] {
            let Some(value) = params[field].as_str().map(str::to_owned) else { continue };
            match own_link(inner, &target, field, &value) {
                Ok(own) => params[field] = json!(own),
                Err(e) => return Routed::Done(Err(e)),
            }
        }
    }
    let Target::There(machine) = target else { return Routed::Here(params) };
    if let Err(e) = assign_is_local_only(&params, &machine) {
        return Routed::Done(Err(e));
    }
    Routed::Done(forward(inner, &machine, method, params, Duration::ZERO))
}

fn list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<TaskListIn>(params.clone()) else { return Routed::Here(params) };
    let references = [("epic_id", input.epic_id.as_deref()), ("session_id", input.session_id.as_deref())];
    let (target, own) = match resolve(inner, input.machine.as_deref(), &references) {
        Ok(resolved) => resolved,
        Err(e) => return Routed::Done(Err(e)),
    };
    let mut every_params = params;
    for (key, rest) in ["epic_id", "session_id"].into_iter().zip(own) {
        if let Some(rest) = rest {
            every_params[key] = json!(rest);
        }
    }
    every_params["machine"] = json!(LOCAL);
    let Ok(filter) = serde_json::from_value::<TaskListIn>(every_params.clone()) else { return Routed::Here(every_params) };
    let keep = |row: &Value| wanted(&filter, row);
    let how = Merge { method: "task.list", key: "tasks", qualify_row: qualify::task_item, cached: cached_tasks, keep: &keep };
    // Every remote lists only its own tasks, whatever it links to.
    Routed::Done(merged(inner, caller, target.as_ref().map(name), &every_params, &every_params, &how).map(|(tasks, machines)| json!({ "tasks": tasks, "machines": machines })))
}

/// The list's filters, applied to a cached row as the machine's own store applies them to a live one.
fn wanted(input: &TaskListIn, row: &Value) -> bool {
    let Ok(item) = serde_json::from_value::<Item>(row.clone()) else { return true };
    let status: Option<Status> = input.status.unwrap_or(StatusFilter::Open).status();
    let matches = |filter: &Option<String>, value: &str| filter.as_deref().is_none_or(|filter| filter.is_empty() || filter == value);
    (input.archived || item.archived_at.is_none())
        && status.is_none_or(|status| status == item.status)
        && matches(&input.epic_id, &item.epic_id)
        && matches(&input.session_id, &item.session_id)
        && matches(&input.repo, &item.repo)
        && tags::contains_all(&item.tags, &input.tags)
}

/// `task_group.list`: every machine's declared namespaces, one entry for each namespace with the merged order.
/// Records are not cached, so an offline machine declares nothing until it is back.
pub(super) fn list_groups(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<TaskGroupListIn>(params.clone()) else { return Routed::Here(params) };
    let own = json!({ "machine": LOCAL });
    let keep = |_: &Value| true;
    let how = Merge { method: "task_group.list", key: "groups", qualify_row: qualify::task_group_entry, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &own, &own, &how).map(|(rows, machines)| json!({ "groups": merge_entries(rows), "machines": machines })))
}

/// One entry for each namespace, by name. `rows` come local first, then each machine's, each row naming the machine that declares it.
fn merge_entries(rows: Vec<Value>) -> Vec<TaskGroupEntry> {
    let mut by_namespace: BTreeMap<String, Vec<(String, Vec<ktrlr_tasks::GroupValue>)>> = BTreeMap::new();
    for row in rows {
        let Ok(entry) = serde_json::from_value::<TaskGroupEntry>(row) else { continue };
        let machine = entry.machines.into_iter().next().unwrap_or_else(|| LOCAL.to_owned());
        by_namespace.entry(entry.namespace).or_default().push((machine, entry.values));
    }
    by_namespace
        .into_iter()
        .map(|(namespace, declared)| {
            let (values, machines) = merge_declared(&declared);
            TaskGroupEntry { namespace, values, machines }
        })
        .collect()
}
