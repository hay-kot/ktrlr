//! Workspace ops through the hub. A workspace lives on one machine and its id
//! names it (`box/workspace/homelab`); the list merges every machine. A bare
//! key is invalid: a missing machine never means "here". The hub rewrites the
//! id to `local/workspace/<key>` before it forwards, so the remote reads its own root.

use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::agent::schedules::ScheduleListIn;
use ktrlr_ops::agent::workspaces::{WorkspaceId, WorkspaceListIn};
use ktrlr_ops::core::machines::LOCAL;
use serde_json::{Value, json};

use super::qualify;
use super::remote::cached_workspaces;
use super::route::{Merge, Routed, forward, linked, merged, not_linked};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "workspace.list" => list(inner, caller, params),
        "schedule.list" => schedule_list(inner, caller, params),
        "workspace.show" | "workspace.update" | "workspace.delete" | "schedule.pause" | "schedule.resume" | "schedule.run" => by_id(inner, method, params),
        "workspace.library" | "workspace.create" | "workspace.add" | "schedule.preview" => by_machine(inner, method, params),
        _ => Routed::Here(params),
    }
}

fn list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<WorkspaceListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "workspace.list", key: "workspaces", qualify_row: qualify::workspace_row, cached: cached_workspaces, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(workspaces, machines)| json!({ "workspaces": workspaces, "machines": machines })))
}

/// Schedules are not cached: a machine that does not answer has no rows, and `machines` says so.
fn schedule_list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<ScheduleListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "schedule.list", key: "schedules", qualify_row: qualify::schedule_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(schedules, machines)| json!({ "schedules": schedules, "machines": machines })))
}

fn reach(inner: &Arc<Inner>, machine: &str, method: &str, params: Value) -> Routed {
    if !linked(inner, machine) {
        return Routed::Done(Err(not_linked(machine)));
    }
    // The remote names a workspace as its own `local`; the caller knows it by the machine's name.
    let prefix = format!("{LOCAL}/workspace/");
    Routed::Done(forward(inner, machine, method, params, Duration::ZERO).map_err(|mut e| {
        e.message = e.message.replace(&prefix, &format!("{machine}/workspace/"));
        e
    }))
}

fn by_id(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let Some(reference) = params.get("workspace").and_then(Value::as_str) else { return Routed::Here(params) };
    let id = match WorkspaceId::parse(reference) {
        Ok(id) => id,
        Err(e) => return Routed::Done(Err(e)),
    };
    if id.is_local() {
        return Routed::Here(params);
    }
    params["workspace"] = json!(WorkspaceId::new(LOCAL, &id.key).to_string());
    reach(inner, &id.machine, method, params)
}

fn by_machine(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let machine = params.get("machine").and_then(Value::as_str).unwrap_or(LOCAL).to_owned();
    if machine == LOCAL {
        return Routed::Here(params);
    }
    params["machine"] = json!(LOCAL);
    reach(inner, &machine, method, params)
}
