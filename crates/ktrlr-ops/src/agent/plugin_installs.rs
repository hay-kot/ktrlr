//! Installed plugins: read-only copies of one plugin folder of a collection that lives in a git repository or a folder, fetched at a
//! `<plugin>-v<semver>` tag, a ref or the default branch into the machine's `plugins.installed` folder. Each machine trusts sources for
//! itself, so an install on a machine that has not trusted the source waits for the person there.

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::plugins::{AvailableUpdate, PluginRow};
use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "plugins";

fn check(machine: &str, what: &str, value: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    if value.trim().is_empty() {
        return Err(invalid(format!("give the {what}")));
    }
    Ok(())
}

/// A workspace an installed plugin brings, with what it lets and tells its agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddedWorkspace {
    pub name: String,
    /// ask, auto or full; empty when the workspace leaves it to the agent's own setting.
    #[serde(default)]
    pub permission: String,
    /// The extra arguments it gives each agent, by driver name.
    #[serde(default)]
    pub args: std::collections::BTreeMap<String, Vec<String>>,
}

/// A workflow an installed plugin brings, with the node types it runs: `exec` runs commands, `chat` starts agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddedWorkflow {
    pub name: String,
    pub nodes: Vec<String>,
}

/// What a plugin adds to a machine, for the person to read before they trust its source.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginAdds {
    pub workspaces: Vec<AddedWorkspace>,
    pub workflows: Vec<AddedWorkflow>,
    /// The workspace schedules it brings, as `<workspace>#<schedule>`.
    pub schedules: Vec<String>,
    /// MCP servers its plugin.yaml defines.
    pub mcps: Vec<String>,
    pub mods: Vec<String>,
    pub skills: Vec<String>,
    /// Executables its plugin.yaml puts on PATH.
    pub bin: Vec<String>,
    /// The plugins its `requires.plugins` names, as written (`feed` or `feed@hay-kot`). It installs without them; each one missing on
    /// the machine is a `requires_plugin` problem on its row.
    #[serde(default)]
    pub requires: Vec<String>,
    /// The same, in words for the person, written by the daemon: show this, not the raw lists.
    #[serde(default)]
    pub summary: TrustSummary,
}

/// What a plugin adds, as the person reads it before they trust its source: every screen and command that asks for trust shows this.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrustSummary {
    /// One line per kind, counted and named: `2 workspaces: foreman, setup.`
    pub lines: Vec<String>,
    /// What matters for trust, one plain line each: an agent that runs without asking, a job that starts on its own, a workflow that
    /// runs commands, a command put on PATH.
    pub risks: Vec<String>,
    /// The arguments a workspace adds to an agent's command line, one entry per workspace and agent: `claude --settings hooks.json`.
    pub commands: Vec<LaunchCommand>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LaunchCommand {
    pub workspace: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InstallIn {
    /// The machine that installs it. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// `<plugin>@<source>`, then `:<version>` for that version's tag or `#<ref>` for a branch or commit; none follows the default branch.
    /// The source is a git URL, `github.com/<owner>/<repo>`, a folder on that machine, or the name of a source it trusts. A git URL alone
    /// (https, ssh or `git@host:owner/repo`, optionally with `#<ref>`) installs the plugin the repo is, or the one plugin its collection
    /// lists.
    #[arg(index = 1)]
    pub spec: String,
    /// A branch, tag or commit to install, the same as `#<ref>` on the spec.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    #[arg(long = "ref")]
    pub git_ref: Option<String>,
    /// The id it gets on the machine, when another plugin there holds its name.
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    #[arg(long = "as")]
    pub as_id: Option<String>,
    /// Trust the source on the machine in the same call, then install: the install never waits for trust. The machine records who
    /// called with the trust (the person, or the agent session). Without it, a source the machine does not trust yet waits as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub trust: bool,
    /// The `digest` plugin.catalog gave for the plugin: install only what was read there. Refused when the source has changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub digest: Option<String>,
}

impl Validate for InstallIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "plugin to install: <plugin>@<source> or a git URL", &self.spec)
    }
}

/// An install that waits for the person to trust its source on the machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrustRequest {
    /// The source as resolved: a git URL or a folder on the machine.
    pub source: String,
    /// The key trust is recorded under.
    pub source_key: String,
    /// The source's collection name.
    pub collection: String,
    pub adds: PluginAdds,
    /// The commit `adds` was read from, which trust installs. None for a folder that is not a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The digest of the files `adds` was read from, for plugin_source.trust.
    #[serde(default)]
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InstallOut {
    pub machine: String,
    /// The plugin's id on the machine.
    pub plugin: String,
    /// The plugin's row once installed. None while it waits for trust.
    #[serde(default)]
    pub row: Option<PluginRow>,
    /// Set when the machine does not trust the source yet: nothing is installed, and the request waits as a pending row of
    /// plugin_source.list until the person trusts the source there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_trust: Option<TrustRequest>,
}

pub struct PluginInstall;

impl Op for PluginInstall {
    const SPEC: Spec = Spec {
        name: "plugin.install",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Install a plugin from a git repository or a folder onto a machine",
        guidance: "Fetches only the plugin's folder at the tag `<plugin>-v<version>` (`:<version>`), a ref (`#<ref>` or ref) or the default branch into the machine's `plugins.installed` folder, as a read-only copy, and switches it and its jobs on there. \
                   A git URL alone installs the repo when it is one plugin (no ktrlr-plugins.yaml, but plugin.yaml, workspaces/, workflows/, skills/, mods/ or layouts/ at its top), or the only plugin its collection lists; a collection of several is refused with the specs to use (plugin.catalog lists them), and a repo that is neither is refused. \
                   Its workspaces run in `plugin-state/<id>/workspaces/<name>` on that machine; the copy is never written. \
                   A machine that does not trust the source yet installs nothing: the answer has needs_trust with what the plugin adds (workspaces and their commands, workflows and their exec and chat nodes, schedules, MCP servers, mods, skills, bin), and the request waits until the person runs plugin_source.trust there. \
                   With `trust: true` (`--trust`) the machine trusts the source and installs in the same call, never waiting; the trust is recorded with who called (plugin_source.list shows trusted_by). Other installs that wait on the source keep waiting: plugin_source.trust installs them, plugin_source.dismiss drops them. \
                   Refused when the id is taken (pass as), already installed (use plugin.update), reserved, or when the source's entry is an outside path.",
    };
    type In = InstallIn;
    type Out = InstallOut;
}

/// One source a machine knows: one it trusts, or one an install named.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceRow {
    pub machine: String,
    /// The source: a git URL or a folder on the machine.
    pub source: String,
    /// The key trust is recorded under: one per repository, whichever URL form named it.
    pub key: String,
    /// The source's collection name, once read. Installs may name the source by it.
    #[serde(default)]
    pub name: Option<String>,
    pub trusted: bool,
    /// Ids whose install waits for the person's answer on the machine. A trusted source has some when it was trusted by an install of
    /// another plugin.
    pub pending: Vec<String>,
    /// The same installs with what each adds, for the person to read before they trust the source.
    #[serde(default)]
    pub waiting: Vec<WaitingInstall>,
    /// Ids installed from it.
    pub installed: Vec<String>,
    /// Ids removed from the machine on purpose with plugin.remove and not installed since.
    #[serde(default)]
    pub removed: Vec<String>,
    /// Who trusted the source on the machine, when it is trusted and the trust was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted_by: Option<TrustedBy>,
}

/// Who trusted a source: the person at the machine or an agent session, the way memory.approve records an approver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrustedBy {
    /// `person` or `agent`.
    pub kind: String,
    /// The person's name, or the agent's session.
    pub by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct SourceListIn {
    /// Only this machine's sources. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for SourceListIn {}

/// An install that waits for the person to trust its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WaitingInstall {
    /// The id it installs as.
    pub plugin: String,
    /// What was asked for: `<plugin>@<source>[:<version>|#<ref>]`.
    pub spec: String,
    pub adds: PluginAdds,
    /// The commit `adds` was read from, which trust installs. None for a folder that is not a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The digest of the files `adds` was read from, for plugin_source.trust.
    #[serde(default)]
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SourceListOut {
    pub sources: Vec<SourceRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginSourceList;

impl Op for PluginSourceList {
    const SPEC: Spec = Spec {
        name: "plugin_source.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the plugin sources each machine trusts or has installs waiting on",
        guidance: "Each machine trusts sources for itself. A row is a source the machine trusts, installed from, or has an install waiting on: pending names the ids that wait for the person's answer there (plugin_source.trust or plugin_source.dismiss), also on a source that is trusted by now. \
                   The list merges every linked machine; machine narrows it.",
    };
    type In = SourceListIn;
    type Out = SourceListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SourceRef {
    /// The machine whose trust changes. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The source: a git URL, `github.com/<owner>/<repo>`, a folder on that machine, its key or its name, as plugin_source.list shows it.
    #[arg(index = 1)]
    pub source: String,
}

impl Validate for SourceRef {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "source", &self.source)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TrustIn {
    /// The machine whose trust changes. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The source: a git URL, `github.com/<owner>/<repo>`, a folder on that machine, its key or its name, as plugin_source.list shows it.
    #[arg(index = 1)]
    pub source: String,
    /// The `digest` of each waiting install that was read before the answer. Refused when other installs or other files wait now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "digest")]
    pub digests: Vec<String>,
}

impl Validate for TrustIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "source", &self.source)
    }
}

/// An install a trust released that did not go through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FailedInstall {
    /// The plugin's id on the machine.
    pub plugin: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrustOut {
    pub source: SourceRow,
    /// The pending installs the trust released, installed now.
    #[serde(default)]
    pub installed: Vec<PluginRow>,
    /// Released installs that failed; they stay pending.
    #[serde(default)]
    pub failed: Vec<FailedInstall>,
}

pub struct PluginSourceTrust;

impl Op for PluginSourceTrust {
    const SPEC: Spec = Spec {
        name: "plugin_source.trust",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Trust a plugin source on a machine and run the installs that waited for it",
        guidance: "Records the source as trusted on that machine, once for every plugin of it, and installs each pending install of it there, at the commit its request was read from. An install that fails stays pending and shows in failed. \
                   A source that is trusted already keeps who trusted it, and its waiting installs run. \
                   When a source has other files than a request showed (a rewritten branch, an edited folder), nothing is trusted or installed: the request is read again, and the call is a conflict until the source is trusted with what it shows now. \
                   A plugin that cannot be installed any more (a link out of its folder, a newer ktrlr needed, a broken index) shows in failed and keeps waiting as it was until plugin_source.dismiss drops it; the others install. When none of them can be installed, that is a conflict too and nothing is trusted. \
                   Later installs and updates from the source run without asking.",
    };
    type In = TrustIn;
    type Out = TrustOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DismissIn {
    /// The machine whose requests go. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The source: a git URL, `github.com/<owner>/<repo>`, a folder on that machine, its key or its name, as plugin_source.list shows it.
    #[arg(index = 1)]
    pub source: String,
    /// Only the requests of these ids; an id that no longer waits is skipped. Default: every request of the source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "plugin")]
    pub plugins: Vec<String>,
}

impl Validate for DismissIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "source", &self.source)
    }
}

pub struct PluginSourceDismiss;

impl Op for PluginSourceDismiss {
    const SPEC: Spec = Spec {
        name: "plugin_source.dismiss",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Drop the installs that wait on a plugin source on a machine",
        guidance: "Drops the requests plugin_source.list shows in waiting, all of the source or only the plugins named, and installs nothing. The source stays trusted or untrusted as it was; plugin_source.untrust drops the trust too.",
    };
    type In = DismissIn;
    type Out = SourceRow;
}

pub struct PluginSourceUntrust;

impl Op for PluginSourceUntrust {
    const SPEC: Spec = Spec {
        name: "plugin_source.untrust",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop trusting a plugin source on a machine",
        guidance: "Removes the source's trust on that machine and drops the installs waiting on it. Plugins already installed from it stay and keep running; installing or updating from it asks for trust again.",
    };
    type In = SourceRef;
    type Out = SourceRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CatalogIn {
    /// The machine that reads the source. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The source: a git URL (https, ssh or `git@host:owner/repo`), `github.com/<owner>/<repo>`, a folder on that machine, or the key or
    /// name of a source it knows.
    #[arg(index = 1)]
    pub source: String,
    /// A branch, tag or commit to read instead of the default branch.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    #[arg(long = "ref")]
    pub git_ref: Option<String>,
}

impl Validate for CatalogIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "source", &self.source)?;
        if self.git_ref.as_deref().is_some_and(|r| r.trim().starts_with('-')) {
            return Err(invalid("a ref cannot start with '-'"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogRow {
    pub name: String,
    /// What plugin.install takes to install this plugin at the ref read.
    #[serde(default)]
    pub spec: String,
    /// What it adds to a machine once installed: read before Install, since its workflows, schedules and bin run code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adds: Option<PluginAdds>,
    /// The entry's `title`: the name to show. None: show `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub description: String,
    #[serde(default)]
    pub version: Option<String>,
    /// The digest of the plugin's files as read here, for plugin.install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// The id it is installed as on the machine, if it is.
    #[serde(default)]
    pub installed: Option<String>,
    /// Why it cannot be installed: an outside path or a bad entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CatalogOut {
    pub machine: String,
    pub source: String,
    /// The source's collection name; for a one-plugin source, its plugin's name.
    pub name: String,
    /// `collection` for a source with a ktrlr-plugins.yaml, `plugin` for a repo or folder that is one plugin.
    #[serde(default)]
    pub kind: String,
    /// The ref it was read at. None: the default branch.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The commit it was read at. None for a folder that is not a git repository.
    #[serde(default)]
    pub commit: Option<String>,
    pub trusted: bool,
    pub plugins: Vec<CatalogRow>,
}

pub struct PluginCatalog;

impl Op for PluginCatalog {
    const SPEC: Spec = Spec {
        name: "plugin.catalog",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the plugins a source offers and what each adds, read at its default branch or a ref",
        guidance: "The machine reads the source's ktrlr-plugins.yaml (for git, at the default branch's newest commit, or at ref) and answers each plugin with its description and version, the spec plugin.install takes, what it adds (workspaces, workflows, schedules, MCP servers, mods, skills, bin), the id it is installed as there, and a problem for one that cannot be installed (an outside path, a ktrlr too old). \
                   A repo or folder with no index but a plugin at its top (plugin.yaml, workspaces/, workflows/, skills/, mods/ or layouts/) is kind plugin with one row named after the repo; one with neither is refused. \
                   Nothing is installed or trusted.",
    };
    type In = CatalogIn;
    type Out = CatalogOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct VersionsIn {
    /// The machine that asks the source. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// An installed plugin's id, or `<plugin>@<source>`.
    #[arg(index = 1)]
    pub plugin: String,
}

impl Validate for VersionsIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "installed plugin's id, or <plugin>@<source>", &self.plugin)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VersionsOut {
    pub machine: String,
    /// The plugin's name in the source.
    pub plugin: String,
    pub source: String,
    /// The versions with a `<plugin>-v<version>` tag, oldest first.
    pub versions: Vec<String>,
    /// The version installed on the machine, if it is installed.
    #[serde(default)]
    pub installed: Option<String>,
}

pub struct PluginVersions;

impl Op for PluginVersions {
    const SPEC: Spec = Spec {
        name: "plugin.versions",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the tagged versions of a plugin in its source",
        guidance: "Answers the versions of the plugin's `<plugin>-v<semver>` tags in its source, oldest first, and the one installed on the machine. A folder that is not a git repository has none.",
    };
    type In = VersionsIn;
    type Out = VersionsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CheckUpdatesIn {
    /// The machine whose installed plugins to check. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for CheckUpdatesIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CheckUpdatesOut {
    pub machine: String,
    /// The installed plugins it checked, by id.
    pub checked: Vec<String>,
    /// The ones with a newer copy in their source.
    pub available: Vec<UpdateRow>,
    /// The ones whose source did not answer, with why.
    pub failed: Vec<CheckFailure>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateRow {
    pub plugin: String,
    #[serde(flatten)]
    pub update: AvailableUpdate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CheckFailure {
    pub plugin: String,
    pub error: String,
}

pub struct PluginCheckUpdates;

impl Op for PluginCheckUpdates {
    const SPEC: Spec = Spec {
        name: "plugin.check_updates",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Check the sources of a machine's installed plugins for newer copies",
        guidance: "Asks each installed plugin's source, on the machine, whether `plugin.update` would fetch something newer: the newest tag for a pinned plugin, \
                   the default branch's commit for one that follows it, the folder's content for a folder source. A plugin pinned to a ref is not checked. \
                   The answer also lands on the plugin rows as `installed.update`, and `plugin.changed` says so. The daemon checks by itself a minute after \
                   it starts and every 6 hours. Nothing is installed or written.",
    };
    type In = CheckUpdatesIn;
    type Out = CheckUpdatesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct UpdateIn {
    /// The machine that holds the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The installed plugin's id.
    #[arg(index = 1)]
    pub plugin: String,
    /// Fetch this version's tag instead, older or newer, and pin it there. Default: the newest tag for a pinned plugin, the default
    /// branch for one that follows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub version: Option<String>,
    /// Replace a copy that was edited by hand. Without it the update is refused and names the edited files.
    #[serde(default)]
    #[arg(long)]
    pub force: bool,
    /// Stop the plugin's live chats first. Without it the update is refused while any runs, and names them.
    #[serde(default)]
    #[arg(long)]
    pub stop: bool,
    /// When the machine no longer trusts the source, fetch the update and answer needs_trust with what it adds instead of refusing.
    /// Nothing changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub review: bool,
    /// Trust the source on the machine again in the same call, then update. Needs the digest a review answered. The machine records
    /// who called with the trust.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub trust: bool,
    /// The `digest` of needs_trust: update only to what was read there. Refused when the source has changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub digest: Option<String>,
}

impl Validate for UpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "installed plugin's id", &self.plugin)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateOut {
    pub plugin: PluginRow,
    /// The version or commit before and after.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// Whether the copy changed: false when the source had nothing new.
    pub changed: bool,
    /// The chats --stop ended.
    #[serde(default)]
    pub stopped: Vec<String>,
    /// Set when a review found that the machine no longer trusts the source: nothing changed, and this says what the update would add.
    /// `to` names what it would fetch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_trust: Option<TrustRequest>,
}

pub struct PluginUpdate;

impl Op for PluginUpdate {
    const SPEC: Spec = Spec {
        name: "plugin.update",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Update an installed plugin, or move it to another version",
        guidance: "Fetches the plugin again, at version when given (older or newer: that is how to roll back, and it pins the plugin there), else the newest tag for a pinned plugin or the default branch for one that follows it, and replaces the copy whole. \
                   Its switches, inputs, bindings, state and run folders stay, so ended chats still resume. \
                   Refused while one of its chats is live (the error lists them; stop passes them through session.stop first), and when the copy was edited by hand (the error names the files; force replaces them). \
                   When the machine no longer trusts the source (plugin_source.untrust, or an http:// or git:// install whose trust came from the https URL), the update is refused; with `review: true` nothing changes and the answer has needs_trust with what the fetched copy adds and its digest. \
                   Show that to the person, then call again with `trust: true` and that digest to trust the source and update to exactly what was read; the trust is recorded with who called. `trust` without the digest is refused.",
    };
    type In = UpdateIn;
    type Out = UpdateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PinIn {
    /// The machine that holds the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The installed plugin's id.
    #[arg(index = 1)]
    pub plugin: String,
    /// false lets it follow the source's default branch again on the next update.
    #[serde(default = "pinned")]
    #[arg(long, action = clap::ArgAction::Set, default_value_t = true)]
    pub on: bool,
}

fn pinned() -> bool {
    true
}

impl Validate for PinIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "installed plugin's id", &self.plugin)
    }
}

pub struct PluginPin;

impl Op for PluginPin {
    const SPEC: Spec = Spec {
        name: "plugin.pin",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Pin an installed plugin to what it has now, or let it follow its source's default branch",
        guidance: "Pinned, plugin.update without a version moves only to the newest tag; unpinned, it follows the default branch. Nothing is fetched and the copy does not change. To pin another version, run plugin.update with version.",
    };
    type In = PinIn;
    type Out = PluginRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RemoveIn {
    /// The machine that holds the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The installed plugin's id.
    #[arg(index = 1)]
    pub plugin: String,
    /// Stop the plugin's live chats first. Without it the removal is refused while any runs, and names them.
    #[serde(default)]
    #[arg(long)]
    pub stop: bool,
    /// Also delete its state and run folders on the machine. Its inboxes, items and Drive folders stay either way.
    #[serde(default)]
    #[arg(long)]
    pub purge: bool,
}

impl Validate for RemoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        check(&self.machine, "installed plugin's id", &self.plugin)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveOut {
    pub machine: String,
    /// The removed plugin's id.
    pub plugin: String,
    /// The chats --stop ended.
    #[serde(default)]
    pub stopped: Vec<String>,
    /// Whether its state and run folders were deleted.
    pub purged: bool,
}

pub struct PluginRemove;

impl Op for PluginRemove {
    const SPEC: Spec = Spec {
        name: "plugin.remove",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Remove an installed plugin from a machine",
        guidance: "Deletes the copy and the plugin's switches and inputs on that machine, and keeps a record that it was removed. Its inboxes, items, runs and Drive folders stay; purge also deletes its state and run folders. \
                   Refused while one of its chats is live (the error lists them; stop ends them first). Only installed plugins: a plugin of a collection leaves by its index.",
    };
    type In = RemoveIn;
    type Out = RemoveOut;
}
