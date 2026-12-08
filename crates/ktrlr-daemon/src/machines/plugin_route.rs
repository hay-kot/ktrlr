//! Plugin ops through the hub. Plugins live in each machine's own collections and switches, so a list merges every machine and any
//! other op goes to the machine in its `machine` input. A remote runs the op as its own (`machine: local`).

use std::sync::Arc;

use ktrlr_ops::agent::plugins::{CollectionListIn, JobListIn, PluginListIn};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::qualify;
use super::route::{Merge, Routed, by_machine, merged};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "plugin.list" => list(inner, caller, params),
        "plugin_collection.list" => collection_list(inner, caller, params),
        "plugin_job.list" => job_list(inner, caller, params),
        "plugin_binding.list" => merged_list(inner, caller, "plugin_binding.list", "bindings", params),
        "plugin_input.list" => merged_list(inner, caller, "plugin_input.list", "inputs", params),
        // A forwarded call carries no caller on the other machine, so the refusal for an agent is made here, whichever machine it names.
        "plugin_collection.add" | "plugin_collection.remove" | "plugin.add" | "plugin.new" => match crate::plugins::refuse_agent(caller) {
            Ok(()) => by_machine(inner, method, params),
            Err(e) => Routed::Done(Err(e)),
        },
        "plugin_source.list" => merged_list(inner, caller, "plugin_source.list", "sources", params),
        "plugin.install" | "plugin.update" | "plugin.pin" | "plugin.remove" | "plugin_source.trust" | "plugin_source.untrust" => match crate::plugin_installs::refuse_agent(caller) {
            Ok(()) => by_machine(inner, method, params),
            Err(e) => Routed::Done(Err(e)),
        },
        // The app runs mods from this computer's files only (A1), so the hub never forwards this one.
        "plugin.mod_roots" => match params.get("machine").and_then(Value::as_str) {
            Some(machine) if machine != LOCAL => Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("mods and layouts load only from this computer's plugins, not {machine:?}"))
                .hint("a headless machine's mods do not load anywhere: put the mod in a plugin on this computer"))),
            _ => Routed::Here(params),
        },
        _ => by_machine(inner, method, params),
    }
}

fn list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<PluginListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "plugin.list", key: "plugins", qualify_row: qualify::plugin_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(plugins, machines)| json!({ "plugins": plugins, "machines": machines })))
}

fn collection_list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<CollectionListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "plugin_collection.list", key: "collections", qualify_row: qualify::plugin_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(collections, machines)| json!({ "collections": collections, "machines": machines })))
}

fn job_list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<JobListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "plugin_job.list", key: "jobs", qualify_row: qualify::plugin_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(jobs, machines)| json!({ "jobs": jobs, "machines": machines })))
}

/// A list op whose input is `{machine?, plugin?}` and whose rows each name their machine, merged across every machine.
fn merged_list(inner: &Arc<Inner>, caller: Option<&Caller>, method: &'static str, key: &'static str, params: Value) -> Routed {
    let machine = params.get("machine").and_then(Value::as_str).map(str::to_owned);
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method, key, qualify_row: qualify::plugin_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, machine.as_deref(), &local_params, &local_params, &how).map(|(rows, machines)| json!({ key: rows, "machines": machines })))
}
