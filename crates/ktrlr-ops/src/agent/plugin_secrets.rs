//! Secret inputs of plugins: tokens meant for a plugin's processes as `KTRLR_INPUT_<KEY>` env. Each machine keeps its own in its
//! data home. The ops set, unset and list names. No op answers a value.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "plugins";

/// The message of the refusal an agent gets for setting or unsetting a secret.
pub const PERSON_ONLY: &str = "setting a plugin's secret is the person's call";
/// Its hint.
pub const PERSON_ONLY_HINT: &str = "ask the person to run `ktrl plugin secret set <plugin> <key>` and paste the value";

fn local() -> String {
    LOCAL.to_owned()
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn check_ref(machine: &str, plugin: &str, key: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    if plugin.trim().is_empty() {
        return Err(invalid("give the plugin's id"));
    }
    if key.trim().is_empty() {
        return Err(invalid("give the secret input's key, as the plugin's plugin.yaml names it"));
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SecretSetIn {
    /// The machine that keeps the secret. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
    /// The secret input's key, as the plugin's plugin.yaml declares it under `inputs` with `type: secret`.
    #[arg(index = 2)]
    pub key: String,
    /// The secret's value. `ktrl plugin secret set` reads it from stdin, so it never shows in a command line or a shell's history.
    #[arg(skip)]
    pub value: String,
}

/// Leaves the value out, so a logged or panicking input never prints it.
impl std::fmt::Debug for SecretSetIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretSetIn").field("machine", &self.machine).field("plugin", &self.plugin).field("key", &self.key).finish_non_exhaustive()
    }
}

/// The value is checked where it is stored: the CLI builds this input before it reads the value from stdin.
impl Validate for SecretSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_ref(&self.machine, &self.plugin, &self.key)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecretSetOut {
    /// The machine that keeps the secret.
    pub machine: String,
    pub plugin: String,
    pub key: String,
    /// The env name the plugin's processes will get it under, once plugin inputs reach processes.
    pub env: String,
    /// Whether it replaced an earlier value.
    pub replaced: bool,
}

pub struct PluginSecretSet;

impl Op for PluginSecretSet {
    const SPEC: Spec = Spec {
        name: "plugin_secret.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Store a plugin's secret input on a machine",
        guidance: "Keeps the value in the machine's secret store (`secrets/<plugin>.json` in its data home, mode 0600 on macOS and Linux). \
                   It is meant for the plugin's processes on that machine as `KTRLR_INPUT_<KEY>` env; nothing passes it to a process yet, that comes with plugin inputs. \
                   No reply, file in a plugin folder or prompt holds it. The key must be an input the plugin's plugin.yaml declares with `type: secret`. \
                   Give the value with `ktrl plugin secret set <plugin> <key>`, which reads stdin: a value passed as a tool argument stays in the caller's transcript. \
                   The person's call: a caller that is an agent's session is refused.",
    };
    type In = SecretSetIn;
    type Out = SecretSetOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SecretRef {
    /// The machine that keeps the secret. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
    /// The secret input's key.
    #[arg(index = 2)]
    pub key: String,
}

impl Validate for SecretRef {
    fn validate(&self) -> Result<(), RpcError> {
        check_ref(&self.machine, &self.plugin, &self.key)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecretUnsetOut {
    pub machine: String,
    pub plugin: String,
    pub key: String,
    /// Whether there was a value to remove.
    pub removed: bool,
}

pub struct PluginSecretUnset;

impl Op for PluginSecretUnset {
    const SPEC: Spec = Spec {
        name: "plugin_secret.unset",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Remove a plugin's secret input from a machine",
        guidance: "Removes the value from the machine's secret store; `removed` is false when there was none. \
                   Processes started after it no longer get the env. The person's call: a caller that is an agent's session is refused.",
    };
    type In = SecretRef;
    type Out = SecretUnsetOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct SecretListIn {
    /// Only this machine's secrets: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only this plugin's secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
}

impl Validate for SecretListIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SecretRow {
    /// The machine that keeps them.
    pub machine: String,
    pub plugin: String,
    /// The keys with a value, sorted. Never the values.
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SecretListOut {
    /// Local rows first, then each linked machine's. One row per plugin with secrets.
    pub secrets: Vec<SecretRow>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginSecretList;

impl Op for PluginSecretList {
    const SPEC: Spec = Spec {
        name: "plugin_secret.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List which plugin secrets each machine holds",
        guidance: "Answers the keys that have a value, per plugin and machine, never the values. The list merges every linked machine; machine narrows it to one.",
    };
    type In = SecretListIn;
    type Out = SecretListOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_input_never_prints_its_value() {
        let input = SecretSetIn { machine: local(), plugin: "homelab".into(), key: "grafana_token".into(), value: "glsa_0123456789".into() };
        assert!(!format!("{input:?}").contains("glsa"));
        assert!(input.validate().is_ok());
        assert!(SecretSetIn { key: " ".into(), ..input }.validate().is_err());
    }
}
