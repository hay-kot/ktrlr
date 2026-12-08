//! `plugin_secret.*` through the hub. Each machine keeps its own secrets, so the list merges every machine and a set or unset goes to
//! the machine in its `machine` input.

use std::sync::Arc;

use ktrlr_ops::agent::plugin_secrets::SecretListIn;
use ktrlr_ops::core::machines::LOCAL;
use serde_json::{Value, json};

use super::qualify;
use super::route::{Merge, Routed, by_machine, merged};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "plugin_secret.list" => list(inner, caller, params),
        // A forwarded call carries no caller on the other machine, so the refusal for an agent is made here, whichever machine it names.
        _ => match crate::plugin_secrets::refuse_agent(caller) {
            Ok(()) => by_machine(inner, method, params),
            Err(e) => Routed::Done(Err(e)),
        },
    }
}

fn list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<SecretListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "plugin_secret.list", key: "secrets", qualify_row: qualify::plugin_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(secrets, machines)| json!({ "secrets": secrets, "machines": machines })))
}
