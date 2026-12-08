//! `plugin_secret.*`: this machine's secret inputs of plugins (plugin design doc, "Bindings, inputs and secrets"; review B2, S8).
//!
//! Home-only: a secret is a credential, so it stays on the machine whose processes use it (multi-machine checklist 4). The hub forwards
//! a set to the machine it names; the value crosses the link once, inside the call, and is written only there. Values never go into a
//! reply, an event, a log or an idempotency record (`op_ids::takes_key` leaves these ops out).

use std::sync::Arc;

use ::plugins::secrets::{Error as StoreError, Secrets, env_name};
use ktrlr_ops::agent::plugin_secrets::{PERSON_ONLY, PERSON_ONLY_HINT, PluginSecretList, PluginSecretSet, PluginSecretUnset, SecretListIn, SecretListOut, SecretRef, SecretRow, SecretSetIn, SecretSetOut, SecretUnsetOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use crate::{Caller, Inner, Router};

fn store(inner: &Inner) -> Secrets {
    Secrets::new(&inner.options.paths.data_home)
}

/// Why `text`, which `what` is about to put into a file or a prompt, must not go there: it holds a stored secret's value. The reason
/// names the secret, never its value. A file in a root syncs and a prompt lands in a transcript, so a token reaches neither (review B2).
pub(crate) fn leak(inner: &Inner, what: &str, text: &str) -> Option<String> {
    let (plugin, key) = store(inner).leak(text)?;
    Some(format!("{what} holds the value of secret {key} of plugin {plugin}, and a secret never goes into a file or a prompt: refer to ${} instead", env_name(&key)))
}

/// Builds the check a workspace store runs on what it is about to generate.
pub(crate) fn leak_guard(inner: &Inner) -> ::workspaces::store::LeakGuard {
    let secrets = store(inner);
    Arc::new(move |what: &str, text: &str| {
        let (plugin, key) = secrets.leak(text)?;
        Some(format!("{what} holds the value of secret {key} of plugin {plugin}, and a secret never goes into a generated file: refer to ${} instead", env_name(&key)))
    })
}

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a plugin op to its machine"));
    }
    Ok(())
}

/// A secret decides what a plugin's processes can reach, so setting one is the person's call, as `plugin.yaml` inputs of type secret
/// are. The hub checks this before it forwards, because a forwarded call has no caller on the other machine.
pub(crate) fn refuse_agent(caller: Option<&Caller>) -> Result<(), RpcError> {
    if caller.is_some_and(|caller| caller.verified) {
        return Err(RpcError::new(ErrorKind::Invalid, PERSON_ONLY).hint(PERSON_ONLY_HINT));
    }
    Ok(())
}

fn refused(error: StoreError) -> RpcError {
    let kind = match error {
        StoreError::Io(_) => ErrorKind::Internal,
        StoreError::Plugin(_) | StoreError::Key(_) | StoreError::Value(_) => ErrorKind::Invalid,
    };
    RpcError::new(kind, format!("{error}; nothing changed"))
}

/// The secret inputs `plugin.yaml` declares: `inputs.<key>.type: secret`.
fn declared_secrets(manifest: &Value) -> Vec<&str> {
    let Some(inputs) = manifest.get("inputs").and_then(Value::as_object) else { return Vec::new() };
    inputs.iter().filter(|(_, input)| input.get("type").and_then(Value::as_str) == Some("secret")).map(|(key, _)| key.as_str()).collect()
}

/// Refuses a key the plugin does not declare as a secret input, so a typo or a plain input never lands in the store.
fn check_declared(inner: &Inner, plugin: &str, key: &str) -> Result<(), RpcError> {
    let manifest = crate::plugins::manifest_of(inner, plugin).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no plugin {plugin:?} on this machine; nothing changed")).hint("ktrl plugin list shows the plugins"))?;
    let secrets = declared_secrets(&manifest);
    if secrets.contains(&key) {
        return Ok(());
    }
    let declared = manifest.get("inputs").and_then(|inputs| inputs.get(key)).is_some();
    let message = if declared {
        format!("input {key:?} of plugin {plugin:?} is not a secret; nothing changed")
    } else if secrets.is_empty() {
        format!("plugin {plugin:?} declares no secret input; nothing changed")
    } else {
        format!("plugin {plugin:?} has no secret input {key:?}, it has {}; nothing changed", secrets.join(", "))
    };
    Err(RpcError::new(ErrorKind::Invalid, message).hint("declare it in the plugin's plugin.yaml: inputs: { <key>: { type: secret } }"))
}

fn set(inner: &Arc<Inner>, caller: Option<&Caller>, input: SecretSetIn) -> Result<SecretSetOut, RpcError> {
    refuse_agent(caller)?;
    this_machine(&input.machine)?;
    let (plugin, key) = (input.plugin.trim(), input.key.trim());
    check_declared(inner, plugin, key)?;
    let replaced = store(inner).set(plugin, key, &input.value).map_err(refused)?;
    Ok(SecretSetOut { machine: LOCAL.to_owned(), plugin: plugin.to_owned(), key: key.to_owned(), env: env_name(key), replaced })
}

fn unset(inner: &Arc<Inner>, caller: Option<&Caller>, input: SecretRef) -> Result<SecretUnsetOut, RpcError> {
    refuse_agent(caller)?;
    this_machine(&input.machine)?;
    let (plugin, key) = (input.plugin.trim(), input.key.trim());
    let removed = store(inner).unset(plugin, key).map_err(refused)?;
    Ok(SecretUnsetOut { machine: LOCAL.to_owned(), plugin: plugin.to_owned(), key: key.to_owned(), removed })
}

fn list(inner: &Arc<Inner>, input: SecretListIn) -> Result<SecretListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref() {
        this_machine(machine)?;
    }
    let wanted = input.plugin.as_deref().map(str::trim);
    let secrets = store(inner)
        .list()
        .into_iter()
        .filter(|(plugin, _)| wanted.is_none_or(|wanted| wanted == plugin))
        .map(|(plugin, keys)| SecretRow { machine: LOCAL.to_owned(), plugin, keys })
        .collect();
    Ok(SecretListOut { secrets, machines: Vec::new() })
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginSecretSet>(set);
    router.bind_free::<PluginSecretUnset>(unset);
    router.bind_free::<PluginSecretList>(|inner, _, input| list(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_inputs_of_type_secret_count_as_declared_secrets() {
        let manifest = json!({"inputs": {"gitea_repo": {"type": "string"}, "gitea_token": {"type": "secret"}, "grafana_token": {"type": "secret", "title": "t"}}});
        assert_eq!(declared_secrets(&manifest), ["gitea_token", "grafana_token"]);
        assert!(declared_secrets(&json!(null)).is_empty());
        assert!(declared_secrets(&json!({"inputs": []})).is_empty());
    }

    /// A daemon whose only collection holds `lab`, which declares the secret input `token`.
    fn daemon() -> (tempfile::TempDir, crate::Daemon) {
        let dir = tempfile::tempdir().unwrap();
        let paths = ktrlr_proto::Paths::under(dir.path());
        let collection = dir.path().join("plugins");
        std::fs::create_dir_all(collection.join("lab")).unwrap();
        std::fs::write(collection.join("ktrlr-plugins.yaml"), "schema: 1\nname: mine\nplugins:\n  - {name: lab, folder: lab, description: Lab}\n").unwrap();
        std::fs::write(collection.join("lab/plugin.yaml"), "schema: 1\ninputs:\n  token: { type: secret }\n").unwrap();
        std::fs::create_dir_all(&paths.config_home).unwrap();
        std::fs::write(paths.config_home.join("daemon.json"), json!({"plugins": {"collections": [collection]}}).to_string()).unwrap();
        let mut options = crate::DaemonOptions::new(paths);
        options.built_in_plugin = false;
        (dir, crate::Daemon::open(options).unwrap())
    }

    #[test]
    fn an_agent_is_refused_at_the_hub_and_on_the_machine_and_nothing_is_stored() {
        let (dir, daemon) = daemon();
        let inner = &daemon.inner;
        let agent = Caller { id: "s-1".into(), verified: true, foreign_machine: None };
        let set = |machine: &str| json!({"machine": machine, "plugin": "lab", "key": "token", "value": "agent-token-0123"});
        let unset = json!({"machine": "local", "plugin": "lab", "key": "token"});
        for machine in ["local", "box"] {
            let refused = crate::call(inner, Some(&agent), "plugin_secret.set", set(machine)).unwrap_err();
            assert_eq!(refused.message, PERSON_ONLY, "{machine}: the hub refuses before it forwards");
        }
        // A forwarded call has no caller, so the machine's own check is what stops an agent that reaches the handler directly.
        assert_eq!(crate::call_here(inner, Some(&agent), "plugin_secret.set", set("local")).unwrap_err().message, PERSON_ONLY);
        assert!(!dir.path().join("data/secrets").exists(), "a refused set stores nothing");

        let person = crate::call(inner, None, "plugin_secret.set", set("local")).unwrap();
        assert_eq!(person["replaced"], false, "{person}");
        assert_eq!(crate::call(inner, Some(&Caller::free("s-1")), "plugin_secret.list", json!({})).unwrap()["secrets"][0]["keys"], json!(["token"]));
        assert_eq!(crate::call(inner, Some(&agent), "plugin_secret.unset", unset.clone()).unwrap_err().message, PERSON_ONLY);
        assert_eq!(crate::call_here(inner, Some(&agent), "plugin_secret.unset", unset.clone()).unwrap_err().message, PERSON_ONLY);
        assert!(dir.path().join("data/secrets/lab.json").is_file(), "a refused unset keeps the secret");
        assert_eq!(crate::call(inner, None, "plugin_secret.unset", unset).unwrap()["removed"], true);
        daemon.stop();
    }
}
