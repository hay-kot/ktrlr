//! Plugins: bundles of workspaces, workflows and the rest, listed in the collections a machine loads. A collection is a folder with a
//! `ktrlr-plugins.yaml`. Each machine reads its own collections, so every row names its machine.

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::machines::{LOCAL, MachineStatus};
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "plugins";

fn check_machine(machine: &str) -> Result<(), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PluginOrigin {
    /// In the person's own collection (the first one), or at an outside path it lists.
    Mine,
    /// In another collection the machine loads live.
    Collection,
    /// A read-only copy that plugin.install fetched from a source.
    Installed,
    /// `ktrlr`, the plugin of the daemon itself.
    BuiltIn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    /// Loaded and enabled, with no problem.
    Ok,
    /// Loadable, and switched off on this machine.
    Disabled,
    /// A problem blocks it, or it is enabled and one of its parts is broken.
    Problem,
}

/// The sections of a plugin's Settings page that a problem points at. `app.settings` takes one as its `anchor`, and the Settings
/// mod's `PLUGIN_ANCHORS` must hold each of them (a daemon test reads it).
pub mod section {
    /// The page's list of problems, for one that no other section shows.
    pub const PROBLEMS: &str = "problems";
    pub const BINDINGS: &str = "bindings";
    /// The plugin's inputs: for a workflow that takes its schedule from an input that has no usable value on the machine.
    pub const INPUTS: &str = "inputs";
    pub const JOBS: &str = "jobs";
    /// What it adds: workspaces, workflows, skills, MCP servers, mods, layouts and bin commands.
    pub const ADDS: &str = "adds";
    /// Version and source: the folder, the collection entry and the installed copy.
    pub const SOURCE: &str = "source";

    pub const ALL: &[&str] = &[PROBLEMS, BINDINGS, INPUTS, JOBS, ADDS, SOURCE];
}

/// What `ktrlr do` runs to open `plugin`'s Settings page at `section` for `machine`: `app.settings:plugin:<id>#<section>@<machine>`.
/// Plugin ids are `[a-z0-9-]`, so `#` and `@` never occur in one.
pub fn settings_target(plugin: &str, section: &str, machine: &str) -> String {
    format!("app.settings:plugin:{plugin}#{section}@{machine}")
}

/// What is wrong with a plugin or a collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginProblem {
    /// A stable word: `index`, `entry`, `folder_missing`, `path_missing`, `unreadable`, `outside_path`, `plugin_yaml`, `duplicate`, `reserved`,
    /// `job`, `piece`, `requires_ktrlr` or `requires_plugin`.
    pub kind: String,
    pub message: String,
    /// The piece the problem is about, when it is narrower than the plugin: the job that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece: Option<String>,
    /// The section of the plugin's Settings page where it gets fixed: `problems`, `bindings`, `inputs`, `jobs`, `adds` or `source`. Empty from a daemon
    /// that predates it.
    #[serde(default)]
    pub section: String,
    /// What `ktrlr do` runs to open that section on this row's machine (`settings_target`). Absent on a collection's problems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<String>,
    /// For a plugin_yaml or index problem: the file to edit, a path on the row's machine. None for an installed copy, which an update replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginRow {
    pub machine: String,
    /// The plugin's id, as its collection's index names it. An entry whose name is bad shows as written, or as `plugins[<i>]`.
    pub name: String,
    /// The name to show: the index entry's `title`, or `Scratch` for the default plugin `scratch` without one. None: show `name`.
    /// Two plugins may share a title; the id tells them apart, and every op takes the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The collection's name. None for the built-in plugin.
    #[serde(default)]
    pub collection: Option<String>,
    pub origin: PluginOrigin,
    #[serde(default)]
    pub version: Option<String>,
    pub description: String,
    /// The plugin's folder on its machine.
    pub path: String,
    /// Whether this machine runs the plugin's pieces. A plugin with a blocking problem is never enabled.
    pub enabled: bool,
    /// False for the built-in plugin.
    pub can_toggle: bool,
    /// The plugin showed up in a collection this machine already knew (a sync or a pull) and nobody has enabled or disabled it yet. It starts disabled.
    pub new: bool,
    pub state: PluginState,
    pub problems: Vec<PluginProblem>,
    /// Where an installed plugin came from and what it follows. Absent for the other origins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<InstalledFrom>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InstalledFrom {
    /// The source: a git URL, or a folder on the plugin's machine.
    pub source: String,
    /// The plugin's name in the source, which differs from the id when it was installed under another one.
    pub plugin: String,
    /// The tag or ref it was fetched at. None when it follows the source's default branch.
    #[serde(default)]
    pub git_ref: Option<String>,
    /// The commit it was fetched at. None for a folder that is not a git repository.
    #[serde(default)]
    pub commit: Option<String>,
    /// An update keeps this version or ref; an unpinned install follows the default branch.
    pub pinned: bool,
    /// Its chats live on the machine now, as `<machine>/<session>`. Update and remove refuse while any runs, unless asked to stop them.
    #[serde(default)]
    pub live_chats: Vec<String>,
    /// What `ktrl plugin update` would fetch, from the machine's last update check (`plugin.check_updates`, also run a minute after
    /// the daemon starts and every 6 hours). None when the check found nothing newer, or no check has run since this copy came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<AvailableUpdate>,
    /// The machine no longer trusts the source: plugin.update is refused until it is trusted again, and with `review: true` answers
    /// needs_trust with what the update adds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
}

/// A newer copy of an installed plugin in its source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AvailableUpdate {
    /// The newest `<plugin>-v<semver>` tag, for a pinned plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The default branch's commit, for a plugin that follows it, when it differs from the installed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CollectionRow {
    pub machine: String,
    /// The index's name, else the folder's.
    pub name: String,
    /// The collection's folder on its machine.
    pub path: String,
    /// The first collection of the machine's list: the person's own, which holds the default plugin.
    pub own: bool,
    pub problems: Vec<PluginProblem>,
    /// How many plugin entries it lists, bad ones included.
    pub plugins: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct PluginListIn {
    /// Only this machine's plugins: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for PluginListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginListOut {
    /// Local plugins first, then each linked machine's. Each machine lists the built-in plugin, then its collections' plugins in index order.
    pub plugins: Vec<PluginRow>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginList;

impl Op for PluginList {
    const SPEC: Spec = Spec {
        name: "plugin.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the plugins of every machine with their state and problems",
        guidance: "Answer with each plugin the machine's collections (`plugins.collections` in daemon.json) list, in collection and index order, then the built-in `ktrlr` plugin. \
                   A bad index entry, a missing or unreadable folder, a broken plugin.yaml, an outside path in a collection that is not the first, and an id taken twice each show as a problem on that row; the other plugins load. \
                   Each problem names the section of the plugin's Settings page that fixes it, and settings is the `ktrlr do` target that opens it there (app.settings:plugin:<id>#<section>@<machine>). \
                   state is ok, disabled or problem. new is true for a plugin that appeared in a known collection and has not been enabled yet. \
                   The list merges every linked machine: machines says how each answered, and a machine that does not answer has no rows. machine narrows the list to one machine.",
    };
    type In = PluginListIn;
    type Out = PluginListOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct CollectionListIn {
    /// Only this machine's collections: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for CollectionListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CollectionListOut {
    /// Local collections first, then each linked machine's, each in the order of its machine's `plugins.collections`.
    pub collections: Vec<CollectionRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginCollectionList;

impl Op for PluginCollectionList {
    const SPEC: Spec = Spec {
        name: "plugin_collection.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the plugin collections each machine loads",
        guidance: "Answer with the collections in the order of each machine's `plugins.collections` (daemon.json): the first is the person's own. \
                   A collection whose index does not read keeps its last good copy and shows a problem; an entry of the list that is empty, not an absolute path or listed twice is a row with a problem. \
                   The list merges every linked machine. machine narrows it to one machine.",
    };
    type In = CollectionListIn;
    type Out = CollectionListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PluginRef {
    /// The machine that holds the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
}

impl Validate for PluginRef {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.plugin.trim().is_empty() {
            return Err(invalid("give the plugin's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginDetail {
    #[serde(flatten)]
    pub row: PluginRow,
    /// The plugin's entry in its collection's index, as written. Null for the built-in plugin.
    pub index_entry: Value,
    /// The plugin's plugin.yaml as data. Null when the folder has none or it does not pass.
    pub manifest: Value,
}

pub struct PluginShow;

impl Op for PluginShow {
    const SPEC: Spec = Spec {
        name: "plugin.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read one plugin with its index entry and plugin.yaml",
        guidance: "Answer with the plugin as plugin.list shows it, plus index_entry (the entry as its collection's index wrote it) and manifest (plugin.yaml as data, null when there is none or it has a problem). \
                   Nothing is written. An id that two collections list answers the first holder.",
    };
    type In = PluginRef;
    type Out = PluginDetail;
}

/// What a plugin adds to its machine, each piece with the name the rest of ktrlr knows it by.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginPiecesOut {
    pub machine: String,
    pub plugin: String,
    /// Workspaces, then workflows, skills, skill packages, MCP servers, mods, layouts and bin commands, each kind sorted by id.
    pub pieces: Vec<PluginPiece>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PluginPiece {
    /// workspace, workflow, skill, package (a skill package of its skills.yml), mcp, mod, layout or bin.
    pub kind: String,
    /// The name the piece goes by elsewhere: a workspace key, a workflow id, a skill, mod or layout name, an MCP server, a bin path.
    /// Names of the default plugin's pieces have no `<plugin>:` in front.
    pub id: String,
    /// The name people read, when the piece has one: a workspace's or a workflow's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What opens it in the app, as `ktrlr do <name> <args>` takes it. Null when nothing opens this kind, or not here and now (see `note`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<PieceOpen>,
    /// Why a piece that could open does not: the plugin is switched off here, or mods and layouts load only on the app's own computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// For a package: the skills it selects, its plugin's own and shipped ones, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PieceOpen {
    /// An app command: workspace.open, workflow.open, mod.open or layout.switch.
    pub name: String,
    pub args: Value,
}

pub struct PluginPieces;

impl Op for PluginPieces {
    const SPEC: Spec = Spec {
        name: "plugin.pieces",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List what one plugin adds: workspaces, workflows, skills, skill packages, MCP servers, mods, layouts and bin commands",
        guidance: "Reads the plugin's folder on its machine and answers each piece with its kind, its id and, where the app can open it, `open` (a command and args for `ktrlr do`). \
                   A switched-off plugin still lists its pieces; its workspaces, mods and layouts have no `open` until it is on. Mods and layouts open only on the app's own computer. \
                   A plugin that does not load (a missing folder, a bad entry) adds nothing. Nothing is written.",
    };
    type In = PluginRef;
    type Out = PluginPiecesOut;
}

pub struct PluginEnable;

impl Op for PluginEnable {
    const SPEC: Spec = Spec {
        name: "plugin.enable",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Switch a plugin on for a machine",
        guidance: "Writes `plugins.<id>.enabled: true` in the machine's plugins.json and answers the plugin's row. The switch is per machine: another machine with the same plugin keeps its own. \
                   Refused for `ktrlr` (always on), for an id no collection lists, and for a plugin with a blocking problem (a missing folder, a bad entry, a duplicate id): fix that first.",
    };
    type In = PluginRef;
    type Out = PluginRow;
}

pub struct PluginDisable;

impl Op for PluginDisable {
    const SPEC: Spec = Spec {
        name: "plugin.disable",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Switch a plugin off for a machine",
        guidance: "Writes `plugins.<id>.enabled: false` in the machine's plugins.json and answers the plugin's row. Nothing new of the plugin starts on that machine; chats already running finish. \
                   Refused for `ktrlr` (always on), for an id no collection lists, and for a plugin with a blocking problem.",
    };
    type In = PluginRef;
    type Out = PluginRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PluginAddIn {
    /// The machine whose own collection gets the entry. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's folder on that machine, outside the collection. `~` expands there.
    #[arg(index = 1)]
    pub path: String,
    /// The plugin's id. Default: the folder's name, when that is a usable id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// One line for lists. Default: the name of the workspace at the folder's top, else the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub description: Option<String>,
}

impl Validate for PluginAddIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.path.trim().is_empty() {
            return Err(invalid("give the plugin's folder"));
        }
        Ok(())
    }
}

pub struct PluginAdd;

impl Op for PluginAdd {
    const SPEC: Spec = Spec {
        name: "plugin.add",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List a folder outside the collection as a plugin",
        guidance: "Adds an entry with `path:` to the machine's own collection index (ktrlr-plugins.yaml) and switches the plugin on there; the folder stays where it is and is read in place. \
                   A folder with an agent-workspace.yaml at its top is one workspace, `<plugin>:<plugin>`. \
                   Refused when the folder is missing, is inside a collection, is already listed, or when the id is taken, reserved (scratch, ktrlr) or not `[a-z0-9-]` (pass name).",
    };
    type In = PluginAddIn;
    type Out = PluginRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PluginNewIn {
    /// The machine whose own collection gets the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id and folder name: `[a-z0-9-]`, no `--`.
    #[arg(index = 1)]
    pub name: String,
    /// The name to show; written as the index entry's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    /// One line for lists. Default: "New plugin."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub description: Option<String>,
}

impl Validate for PluginNewIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.name.trim().is_empty() {
            return Err(invalid("give the plugin's id"));
        }
        Ok(())
    }
}

pub struct PluginNew;

impl Op for PluginNew {
    const SPEC: Spec = Spec {
        name: "plugin.new",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Make an empty plugin in the machine's own collection",
        guidance: "Makes the folder `<name>/` with an empty `workspaces/` in the machine's own collection, adds its entry (with `title`, when given) to ktrlr-plugins.yaml and switches it on there. \
                   Refused when the id is taken, reserved (scratch, ktrlr) or not `[a-z0-9-]`, or when the folder exists. \
                   Open to agents: an agent makes the plugin itself and says which one it made.",
    };
    type In = PluginNewIn;
    type Out = PluginRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PluginSetTitleIn {
    /// The machine that holds the plugin. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The plugin's id, as plugin.list shows it.
    #[arg(index = 1)]
    pub plugin: String,
    /// The name to show. Empty removes the title, so lists show the id again.
    #[arg(index = 2)]
    pub title: String,
}

impl Validate for PluginSetTitleIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.plugin.trim().is_empty() {
            return Err(invalid("give the plugin's id"));
        }
        Ok(())
    }
}

pub struct PluginSetTitle;

impl Op for PluginSetTitle {
    const SPEC: Spec = Spec {
        name: "plugin.set_title",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set the name a plugin shows",
        guidance: "Writes `title` on the plugin's entry in its collection's ktrlr-plugins.yaml on that machine, keeping the rest of the file, and answers the plugin's row. An empty title removes the key. \
                   Refused for the built-in plugin and for a plugin that is not in the machine's own collection: installed copies and other collections are read-only. \
                   Open to agents: the title is a label, and an agent could edit the index by hand.",
    };
    type In = PluginSetTitleIn;
    type Out = PluginRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CollectionAddIn {
    /// The machine that loads the collection. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The collection's folder on that machine. `~` expands there. It holds a ktrlr-plugins.yaml.
    #[arg(index = 1)]
    pub path: String,
}

impl Validate for CollectionAddIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.path.trim().is_empty() {
            return Err(invalid("give the collection's folder"));
        }
        Ok(())
    }
}

pub struct PluginCollectionAdd;

impl Op for PluginCollectionAdd {
    const SPEC: Spec = Spec {
        name: "plugin_collection.add",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Load a plugin collection on a machine",
        guidance: "Appends the folder to `plugins.collections` in the machine's daemon.json and answers the collection's row. The path is on that machine. \
                   Refused when the folder or its ktrlr-plugins.yaml is missing (create the index first), and when the machine already lists it.",
    };
    type In = CollectionAddIn;
    type Out = CollectionRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct CollectionRemoveIn {
    /// The machine that loads the collection. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The collection's name or folder, as plugin_collection.list shows it.
    #[arg(index = 1)]
    pub collection: String,
}

impl Validate for CollectionRemoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.collection.trim().is_empty() {
            return Err(invalid("give the collection's name or folder"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CollectionRemoveOut {
    pub machine: String,
    /// The collection's name.
    pub name: String,
    /// The folder the machine no longer lists. Its files stay.
    pub path: String,
}

pub struct PluginCollectionRemove;

impl Op for PluginCollectionRemove {
    const SPEC: Spec = Spec {
        name: "plugin_collection.remove",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop loading a plugin collection on a machine",
        guidance: "Removes the collection from `plugins.collections` in the machine's daemon.json. The collection's folder and files stay as they are. A name that two collections share is refused: give the folder.",
    };
    type In = CollectionRemoveIn;
    type Out = CollectionRemoveOut;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    /// A whole workflow: its sources, notifies and chat starts go together.
    Workflow,
    /// One schedule of an agent workspace.
    Schedule,
}

/// One job on one machine: a workflow or a workspace schedule, with that machine's switch for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobRow {
    pub machine: String,
    /// The plugin that owns the job. None for a job that belongs to no plugin yet (a schedule of an external workspace).
    #[serde(default)]
    pub plugin: Option<String>,
    /// The job's id on its machine: `workflow:<id>` or `schedule:<workspace key>#<schedule id>`. The same job on two machines that share
    /// its folder has the same id on both.
    pub job: String,
    pub kind: JobKind,
    /// The workflow's or the schedule's name.
    pub title: String,
    /// What starts the job, in words: a schedule's time (`Weekdays at 9:00`, or `Cron <expression>` for a shape with no words), a
    /// workflow's sources (`GitHub every 5m, Every day at 9:00`). Absent for a workflow with no source, and from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// The machine's switch for the job: whether it runs there.
    pub on: bool,
    /// The job appeared on the machine by a sync or a hand edit, not through an op of that machine, and nobody has switched it yet. It
    /// starts off.
    pub new: bool,
    /// Why a new job is new: `plugin_new` (none of its plugin's jobs was ever switched on the machine: an added collection or folder)
    /// or `folder` (it appeared beside switched jobs in its plugin's folder, by a sync or a hand edit). Absent when the job is not new, and from a
    /// daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_reason: Option<String>,
    /// Why the job starts nothing on the machine although it is switched on: its plugin is disabled there. Absent when it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct JobListIn {
    /// Only this machine's jobs: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only this plugin's jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
}

impl Validate for JobListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobListOut {
    /// Local jobs first, then each linked machine's, each sorted by plugin and job.
    pub jobs: Vec<JobRow>,
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct PluginJobList;

impl Op for PluginJobList {
    const SPEC: Spec = Spec {
        name: "plugin_job.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the jobs (workflows and workspace schedules) of every machine with each machine's switch",
        guidance: "A job is one whole workflow or one workspace schedule. Each machine has its own switch per job (plugins.json), so a job in a folder that \
                   two machines share runs only where it is on. on is the switch; new marks a job that appeared by a sync or a hand edit and was never \
                   switched there, which starts off; stopped says why a job that is on starts nothing (its plugin is disabled there). \
                   The list merges every linked machine: the rows of one job id on several machines say where it runs, and a job that is off on every \
                   machine runs nowhere. Machines that are not linked cannot see each other, so that covers linked machines only. machine and plugin narrow the list.",
    };
    type In = JobListIn;
    type Out = JobListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JobSetIn {
    /// The machine whose switch changes. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The job's id, as plugin_job.list shows it: `workflow:<id>` or `schedule:<workspace key>#<schedule id>`.
    #[arg(index = 1)]
    pub job: String,
    /// true runs the job on the machine, false stops it there.
    #[arg(long, action = clap::ArgAction::Set)]
    pub on: bool,
}

impl Validate for JobSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        let job = self.job.trim();
        let well_formed = job.strip_prefix("workflow:").is_some_and(|id| !id.is_empty())
            || job.strip_prefix("schedule:").and_then(|rest| rest.rsplit_once('#')).is_some_and(|(workspace, id)| !workspace.is_empty() && !id.is_empty());
        if !well_formed {
            return Err(invalid(format!("{job:?} is not a job id: use workflow:<id> or schedule:<workspace key>#<schedule id>")).hint("plugin_job.list shows the ids"));
        }
        Ok(())
    }
}

pub struct PluginJobSet;

impl Op for PluginJobSet {
    const SPEC: Spec = Spec {
        name: "plugin_job.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Switch a job on or off for a machine",
        guidance: "Writes the job's switch in the machine's plugins.json and answers the job's row. The switch is per machine: another machine that \
                   shares the job's folder keeps its own, so switching a schedule on here does not stop it elsewhere. Switching off stops new runs; a \
                   chat already running finishes. Fails with kind not_found for a job the machine does not have.",
    };
    type In = JobSetIn;
    type Out = JobRow;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ModRootsIn {
    /// The machine whose plugins' mods and layouts the app loads. Only local: a headless machine's mods do not load anywhere.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for ModRootsIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

/// The mods and layouts folders of one enabled plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModRoot {
    /// The plugin. Its mods and layouts are named `<plugin>:<name>`.
    pub plugin: String,
    /// The plugin's `mods/` folder, when it has one.
    #[serde(default)]
    pub mods: Option<String>,
    /// The plugin's `layouts/` folder, when it has one.
    #[serde(default)]
    pub layouts: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModRootsOut {
    pub machine: String,
    /// Enabled plugins with a `mods/` or `layouts/` folder, in collection and index order.
    pub roots: Vec<ModRoot>,
}

pub struct PluginModRoots;

impl Op for PluginModRoots {
    const SPEC: Spec = Spec {
        name: "plugin.mod_roots",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the mods and layouts folders of this computer's enabled plugins",
        guidance: "The app reads the files itself: a plugin's mods load as <plugin>:<name>, the default plugin's (scratch) keep bare names and shadow a \
                   shipped mod of the same name. A disabled plugin, or one with a blocking problem, has no row, so its mods unload. \
                   Answers for local only: mods of a headless machine do not load anywhere. A broken mod (a mod.json that does not read, a folder \
                   with no main.js or link.js) or a layout file that does not read is a problem on its plugin in plugin.list, and the rest load.",
    };
    type In = ModRootsIn;
    type Out = ModRootsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct MigrationIn {
    /// The machine to ask. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for MigrationIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

/// One piece that the drop-default migration moves or renames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MigrationMove {
    /// `workflow`, `workspace`, `mcp`, `skill-package`, `shared-skill`, `mod` or `layout`.
    pub kind: String,
    /// The id the piece has now. A loose piece has a bare name.
    pub from: String,
    /// The `<plugin>:<name>` id it gets.
    pub to: String,
}

/// One piece that the migration leaves where it is, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MigrationSkip {
    /// The piece's id, or the name of the group the app migrates.
    pub id: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MigrationOut {
    pub machine: String,
    /// The migration ran on this machine.
    pub done: bool,
    /// The folder that holds the backup the migration took. Absent until it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// The plugin that takes the loose pieces: the old default plugin, or a new `personal` plugin.
    pub target: String,
    /// Pieces of the old default plugin that get their `<plugin>:` id in place.
    pub ids: Vec<MigrationMove>,
    /// Loose pieces that move into the target plugin.
    pub loose: Vec<MigrationMove>,
    pub skipped: Vec<MigrationSkip>,
}

pub struct PluginMigration;

impl Op for PluginMigration {
    const SPEC: Spec = Spec {
        name: "plugin.migration",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show the drop-default migration of a machine",
        guidance: "Shows the drop-default migration of the machine, which the daemon runs once there by itself: ids are the old default plugin's pieces that got a <plugin>:<name> id in place,                    loose the pieces (root workspaces, own workflows, root MCP servers and skills, personal mods and layouts) that moved into target. While done is false they list what moved so far and what is still to move,                    and skipped says what waits and why (a running chat, a move that failed, an index that has not loaded); once done is true they are the final id map. This op only reads.",
    };
    type In = MigrationIn;
    type Out = MigrationOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PieceMoveIn {
    /// The machine that holds the piece. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// What the piece is.
    #[arg(index = 1, value_enum)]
    pub kind: crate::agent::pieces::PieceKind,
    /// The piece's id now on that machine: a workflow id (`wf-jb04e5vn`, `lab:sweep`) or a workspace key (`notes`, `lab:ops`).
    #[arg(index = 2)]
    pub piece: String,
    /// The plugin it goes into, one of the machine's own collection.
    #[arg(long)]
    pub to: String,
}

impl Validate for PieceMoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.piece.trim().is_empty() || self.to.trim().is_empty() {
            return Err(invalid("give the piece's id and the plugin it goes into"));
        }
        Ok(())
    }
}

/// An inbox a moved or copied workflow now names by key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MovedInbox {
    /// `inbox.<key>` of the target plugin.
    pub binding: String,
    /// The inbox the key is bound to on that machine.
    pub inbox: String,
    /// Whether the move added the key to the plugin's plugin.yaml; false when the plugin already had it.
    pub added: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PieceMoveOut {
    pub machine: String,
    pub kind: crate::agent::pieces::PieceKind,
    pub from: String,
    /// The piece's id in the target plugin.
    pub to: String,
    /// For a move, the folder on that machine that holds the copies of its databases taken before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    #[serde(default)]
    pub inboxes: Vec<MovedInbox>,
    /// What the move left for the person: absolute paths outside the plugin that the file still names.
    #[serde(default)]
    pub notes: Vec<String>,
}

pub struct PluginMove;

impl Op for PluginMove {
    const SPEC: Spec = Spec {
        name: "plugin.move",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Move a workflow or a workspace into a plugin of your own collection and keep all of its state",
        guidance: "Writes the file into the plugin's workflows/ as `<plugin>:<stem>` and removes the old one. \
                   A deliver node that names an inbox by id gets `$inbox.<key>`: the key comes from the inbox's title, is added to the plugin's plugin.yaml `inboxes:`, and is bound to that inbox on the machine, so its items and unread marks stay. \
                   Absolute paths into the plugin's folder become `$KTRLR_PLUGIN_PATH`; other absolute paths stay and show in `notes`. \
                   Then inbox items, script kv, node state, tags, runs and job switches move to the new id, as piece.rename moves them, after a backup of the databases. \
                   Refused while the workflow has active sessions, for an inbox another plugin's key holds, and for a plugin.yaml with comments that has an `inboxes:` list already (the error gives the lines to add). \
                   A workspace's folder goes to the plugin's workspaces/ as `<plugin>:<name>` (the root for the default plugin), and its chats' rows, schedule state and switches, memories and Drive project follow, after a backup. \
                   Refused while it has a chat that could be resumed, and for a workspace of another collection or an outside path.",
    };
    type In = PieceMoveIn;
    type Out = PieceMoveOut;
}

pub struct PluginCopy;

impl Op for PluginCopy {
    const SPEC: Spec = Spec {
        name: "plugin.copy",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Copy a workflow or a workspace into a plugin of your own collection",
        guidance: "Writes the file into the plugin's workflows/ with the same rewrites as plugin.move, and leaves the original and its state as they are. \
                   The copy starts switched off on every machine, so it does not deliver the original's items a second time: switch it on with plugin_job.set when the original is off. \
                   A workspace copy takes its authored files, not the generated agent files or docs/, and its schedules start off.",
    };
    type In = PieceMoveIn;
    type Out = PieceMoveOut;
}
