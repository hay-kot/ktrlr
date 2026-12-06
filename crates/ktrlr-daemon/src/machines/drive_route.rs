//! Drive ops through the hub. Each machine has its own Drive root, and a
//! project id names its machine (`box/drive/hay-kot/ktrlr`); the project list
//! merges every machine. A bare id is invalid: a missing machine never means
//! "here". The hub rewrites the id to `local/drive/<project>` before it
//! forwards, so the remote reads its own root.

use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::core::drive::{DriveProjectsIn, DriveSearchIn};
use ktrlr_ops::core::machines::LOCAL;
use serde_json::{Value, json};

use super::qualify;
use super::route::{Merge, Routed, forward, linked, merged, not_linked};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "drive.projects" => projects(inner, caller, params),
        "drive.search" => search(inner, caller, params),
        "drive.list" | "drive.read" | "drive.file" | "drive.mkdir" | "drive.move" | "drive.delete" => by_project(inner, method, params),
        _ => Routed::Here(params),
    }
}

/// Projects are not cached: a machine that does not answer has none, and `machines` says so.
fn projects(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<DriveProjectsIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "drive.projects", key: "projects", qualify_row: qualify::drive_project, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(projects, machines)| json!({ "projects": projects, "machines": machines })))
}

/// A search with a project runs on that project's machine. Without one it asks every machine and joins the hits; `machine` narrows it.
fn search(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<DriveSearchIn>(params.clone()) else { return Routed::Here(params) };
    if input.project.is_some() {
        return by_project(inner, "drive.search", params);
    }
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "drive.search", key: "hits", qualify_row: qualify::drive_hit, cached: |_, _| None, keep: &keep };
    let wanted = input.machine.as_deref();
    let result = merged(inner, caller, wanted, &local_params, &local_params, &how).map(|(hits, machines)| {
        let indexing = wanted.is_none_or(|machine| machine == LOCAL) && inner.drive_index.indexing();
        json!({ "query": input.query, "hits": hits, "machines": machines, "indexing": indexing })
    });
    Routed::Done(result)
}

/// `box/drive/<project>` to `box` and `<project>`. Anything else is left to the
/// handler here, which refuses it with the reason.
pub(super) fn split(id: &str) -> Option<(&str, &str)> {
    let (machine, rest) = id.split_once('/')?;
    let project = rest.strip_prefix("drive/").filter(|p| !p.is_empty())?;
    Some((machine, project))
}

fn by_project(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let Some(id) = params.get("project").and_then(Value::as_str).map(str::to_owned) else { return Routed::Here(params) };
    let Some((machine, project)) = split(&id) else { return Routed::Here(params) };
    if machine == LOCAL {
        return Routed::Here(params);
    }
    if !linked(inner, machine) {
        return Routed::Done(Err(not_linked(machine)));
    }
    params["project"] = json!(format!("{LOCAL}/drive/{project}"));
    // The remote names its projects as its own `local`; the caller knows them by the machine's name.
    let prefix = format!("{LOCAL}/drive/");
    Routed::Done(forward(inner, machine, method, params, Duration::ZERO).map_err(|mut e| {
        e.message = e.message.replace(&prefix, &format!("{machine}/drive/"));
        e
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_project_id_splits_into_its_machine_and_project() {
        assert_eq!(super::split("box/drive/hay-kot/ktrlr"), Some(("box", "hay-kot/ktrlr")));
        assert_eq!(super::split("local/drive/workspaces/home"), Some(("local", "workspaces/home")));
        for bare in ["hay-kot/ktrlr", "shared", "box/drive/", "box/drive", "box/hay-kot/ktrlr", ""] {
            assert_eq!(super::split(bare), None, "{bare}");
        }
    }
}
