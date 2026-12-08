//! Bindings and inputs of plugins: what the inbox and Drive keys and the inputs of a plugin's `plugin.yaml` mean on each machine. Each
//! machine keeps its own, so a plugin folder two machines share never holds an inbox id, a path or a per-machine value.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "plugins";

fn local() -> String {
    LOCAL.to_owned()
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn check(machine: &str, plugin: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    if plugin.trim().is_empty() {
        return Err(invalid("give the plugin's id"));
    }
    Ok(())
}

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).or_else(|_| Ok(Value::String(text.to_owned())))
}

/// One key of a plugin's `inboxes` or `drive` on one machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BindingRow {
    pub machine: String,
    pub plugin: String,
    /// `inbox.<key>` or `drive.<key>`, as `$inbox.<key>` and `KTRLR_DRIVE_<KEY>` name it.
    pub binding: String,
    /// What it points at on the machine: an inbox id (`in-3k9x0abq`), or a Drive folder `<project>/<path>`. Null while the key is
    /// unbound: its plugin is disabled there, or two inboxes could be it.
    #[serde(default)]
    pub target: Option<String>,
    /// The inbox's title, or the Drive folder's path on the machine. Null when the target is gone or unbound.
    #[serde(default)]
    pub label: Option<String>,
    /// The key took over an inbox that was there before, with its items.
    pub adopted: bool,
    /// Why the key does not work on the machine. Absent when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The plugin no longer lists the key (its entry left the index, or plugin.yaml dropped or renamed the key). The binding no
    /// longer holds its inbox: another key may take it, which drops this row, and plugin_binding.unset releases it. If the key comes
    /// back first, it is bound as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orphaned: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct BindingListIn {
    /// Only this machine's bindings: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only this plugin's bindings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
}

impl Validate for BindingListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BindingListOut {
    /// Local bindings first, then each linked machine's, each sorted by plugin and binding.
    pub bindings: Vec<BindingRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginBindingList;

impl Op for PluginBindingList {
    const SPEC: Spec = Spec {
        name: "plugin_binding.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List what each plugin's inbox and Drive keys point at on every machine",
        guidance: "A plugin's plugin.yaml declares inboxes and Drive folders by key; its workflows deliver with `inbox: $inbox.<key>` and its processes get `KTRLR_INBOX_<KEY>` and `KTRLR_DRIVE_<KEY>`. \
                   Each machine binds the keys of an enabled plugin itself: an inbox key takes over the inbox with the same title in a folder of that name when exactly one is free (adopted: true, its items stay), else it makes one. \
                   target is null while a key is unbound; problem says why a key does not work (two inboxes could be it, or the bound inbox was deleted). \
                   A row with orphaned: true is a binding whose plugin or key is no longer declared: its inbox is free for another key, and plugin_binding.unset releases the row. \
                   The list merges every linked machine. machine and plugin narrow it.",
    };
    type In = BindingListIn;
    type Out = BindingListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BindingSetIn {
    /// The machine whose binding changes. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
    /// The key: `inbox.<key>`, as plugin_binding.list shows it.
    #[arg(index = 2)]
    pub binding: String,
    /// An inbox of that machine to point the key at (`in-3k9x0abq`). Without it, a new inbox is made with the title and folder plugin.yaml gives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub to: Option<String>,
}

impl Validate for BindingSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, &self.plugin)?;
        if !self.binding.trim().starts_with("inbox.") {
            return Err(invalid(format!("{:?} is not an inbox key: use inbox.<key>; Drive keys follow plugin.yaml", self.binding)).hint("plugin_binding.list shows the keys"));
        }
        Ok(())
    }
}

pub struct PluginBindingSet;

impl Op for PluginBindingSet {
    const SPEC: Spec = Spec {
        name: "plugin_binding.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Point a plugin's inbox key at an inbox of a machine, or at a new one",
        guidance: "With to, the key takes over that inbox of the machine, with its items and unread marks: use it to pick between two candidates, or to move a key whose inbox was deleted. \
                   Without to, the machine makes a new inbox with the title and folder plugin.yaml gives. \
                   The binding is per machine; the plugin's files do not change. Refused for a key the plugin does not declare and for an inbox another key holds.",
    };
    type In = BindingSetIn;
    type Out = BindingRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct BindingUnsetIn {
    /// The machine whose binding goes. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin_binding.list shows it. It may be a plugin that no longer loads.
    #[arg(index = 1)]
    pub plugin: String,
    /// The key: `inbox.<key>` or `drive.<key>`, as plugin_binding.list shows it.
    #[arg(index = 2)]
    pub binding: String,
}

impl Validate for BindingUnsetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, &self.plugin)?;
        let binding = self.binding.trim();
        if !(binding.starts_with("inbox.") || binding.starts_with("drive.")) {
            return Err(invalid(format!("{binding:?} is not a key: use inbox.<key> or drive.<key>")).hint("plugin_binding.list shows the keys"));
        }
        Ok(())
    }
}

pub struct PluginBindingUnset;

impl Op for PluginBindingUnset {
    const SPEC: Spec = Spec {
        name: "plugin_binding.unset",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Release a plugin's binding that its plugin no longer declares",
        guidance: "Removes the binding row of an orphaned key (orphaned: true in plugin_binding.list): one whose plugin left the index or whose plugin.yaml no longer lists the key. \
                   The inbox and its items stay, and so does a Drive folder; only the binding goes. Answers the released row. \
                   Refused for a key the plugin still declares, since the machine would bind it again at once: point it elsewhere with plugin_binding.set, or drop the key from plugin.yaml first.",
    };
    type In = BindingUnsetIn;
    type Out = BindingRow;
}

/// One input of a plugin on one machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputRow {
    pub machine: String,
    pub plugin: String,
    pub key: String,
    /// string, number, bool, cron or secret.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    /// plugin.yaml's line under the title: what the input is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// plugin.yaml's default. Null for a secret.
    #[serde(default)]
    pub default: Value,
    /// The only values a string or number input takes, in plugin.yaml's order. Empty: any value of its type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Value>,
    /// The bounds of a number input, both inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// The machine's own value, from its plugins.json. Null when it has none (the default applies) and always for a secret.
    #[serde(default)]
    pub value: Value,
    /// Why the machine's own value is not used: it no longer fits the input's type, options or bounds, so the default applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unused: Option<String>,
    /// Whether the input has a value on the machine: its own, a default, or for a secret a stored one.
    pub set: bool,
    /// The env name processes of the plugin get it under.
    pub env: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct InputListIn {
    /// Only this machine's inputs. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only this plugin's inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
}

impl Validate for InputListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InputListOut {
    pub inputs: Vec<InputRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginInputList;

impl Op for PluginInputList {
    const SPEC: Spec = Spec {
        name: "plugin_input.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the inputs of each plugin with each machine's value",
        guidance: "Inputs are what a plugin's plugin.yaml declares under `inputs`; processes of the plugin get them as `KTRLR_INPUT_<KEY>`. \
                   value is the machine's own (plugins.json), null when the default applies. A secret never shows a value: set says whether the machine stores one. \
                   The list merges every linked machine. machine and plugin narrow it.",
    };
    type In = InputListIn;
    type Out = InputListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InputSetIn {
    /// The machine whose value changes. Default: local, the daemon's own machine.
    #[serde(default = "local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
    /// The input's key, as plugin.yaml declares it.
    #[arg(index = 2)]
    pub key: String,
    /// The value, of the input's type. Absent: drop the machine's value, so the default applies. On the command line a number or
    /// true/false reads as one; anything else is text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 3, value_parser = parse_json)]
    pub value: Option<Value>,
}

impl Validate for InputSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, &self.plugin)?;
        if self.key.trim().is_empty() {
            return Err(invalid("give the input's key, as plugin.yaml names it"));
        }
        if self.value.as_ref().is_some_and(|value| !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))) {
            return Err(invalid("an input's value is text, a number or true/false"));
        }
        Ok(())
    }
}

pub struct PluginInputSet;

impl Op for PluginInputSet {
    const SPEC: Spec = Spec {
        name: "plugin_input.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set or clear a plugin's input on a machine",
        guidance: "Writes `plugins.<plugin>.inputs.<key>` in the machine's plugins.json and answers the input's row; without value it removes the machine's value, so the default applies. \
                   The plugin's next processes get the new `KTRLR_INPUT_<KEY>`. Refused for a key plugin.yaml does not declare, for a value of another type, outside the input's options or min and max, and for a secret: \
                   the person sets those with ktrl plugin secret set.",
    };
    type In = InputSetIn;
    type Out = InputRow;
}
