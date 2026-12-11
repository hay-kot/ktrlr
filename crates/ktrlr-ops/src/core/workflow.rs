//! Workflows: the YAML files of nodes and wires that poll sources and deliver what they find into inboxes (`inbox.rs`). Every machine
//! runs its own workflows from its own config home, with its own logins. A workflow's id is generated (`wf-3k9x0abq`) and its title is
//! the name people see. Ids on the wire name their machine: `box/wf-3k9x0abq`; a bare id is this machine's.

use crate::invalid;
use std::collections::BTreeMap;

use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "workflow";

fn check_machine(machine: &Option<String>) -> Result<(), RpcError> {
    match machine {
        Some(name) if name.trim().is_empty() => Err(invalid("machine is empty")),
        _ => Ok(()),
    }
}

/// A workflow is `<machine>/<id>`, as `workflow.list` shows it. The bare `<id>` is the machine that takes the call.
pub fn check_workflow(workflow: &str) -> Result<(), RpcError> {
    let parts: Vec<&str> = workflow.split('/').collect();
    if matches!(parts.len(), 1 | 2) && parts.iter().all(|part| !part.is_empty()) { Ok(()) } else { Err(invalid(format!("workflow {workflow:?} is <machine>/<id> or <id>, as workflow.list shows it"))) }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowListIn {
    /// Only this machine's workflows. Default: every linked machine, and this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowRow {
    /// `<machine>/<id>`: `local/wf-3k9x0abq`, `box/wf-3k9x0abq`.
    pub id: String,
    pub machine: String,
    /// The `name:` of the file, or the id when it has none.
    pub title: String,
    /// Why the newest edit of the file was refused; the last good version keeps running. Null when the file is fine.
    pub error: Option<String>,
    /// The workflow's job id, `workflow:<id>`, as plugin_job.list and plugin_job.set name it.
    #[serde(default)]
    pub job: String,
    /// This machine's switch for the workflow (plugin_job.set). A workflow polls and starts things only where it is on.
    #[serde(default)]
    pub on: bool,
    /// The workflow appeared by a sync or a hand edit and was never switched on this machine, so it is off.
    #[serde(default)]
    pub new: bool,
    /// Why the workflow starts nothing on its machine although its file is fine: it is switched off there, or its plugin is disabled there. Absent when it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    /// Its tags, in the order they were added.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceRow {
    /// `<machine>/<workflow>/<node>`.
    pub id: String,
    pub machine: String,
    pub workflow: String,
    pub node: String,
    /// The node type: `github`, `exec`, `cron`, `script`, `deliver`, `notify`, `chat` or `session`.
    pub kind: String,
    /// When the source was last polled, in milliseconds since the Unix epoch. Null before the first poll, and for a node that is not a source.
    pub last_poll_at: Option<i64>,
    /// Why the last poll failed, or what is wrong with the node (a deliver node whose inbox is missing); null when it works. A failed poll leaves the inboxes as they were.
    pub error: Option<String>,
    /// A `cron` source's next due times, in its machine's time zone, at most three. Empty for every other node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<Timestamp>,
    /// A `chat` or `session` node that a `cron` source feeds, so workflow.run can start it now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runs_now: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowListOut {
    pub workflows: Vec<WorkflowRow>,
    /// Every node of every workflow, with its status.
    pub sources: Vec<SourceRow>,
    /// Every machine asked, with whether it answered. A machine that is offline has a row here and none above.
    pub machines: Vec<MachineStatus>,
}

pub struct WorkflowList;

impl Op for WorkflowList {
    const SPEC: Spec = Spec {
        name: "workflow.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the workflows and their nodes of every machine, with poll status and errors",
        guidance: "Every machine has its own workflows: the YAML files in the workflows folder of its config home. Each machine polls them with its own logins. \
                   Every row names its machine, and the ids start with it. Each source node is shown with its last poll and the error of that poll, and a deliver node whose inbox is missing shows that error. \
                   A machine that is offline shows in machines and has no rows. A workflow whose newest edit was refused shows its error and keeps running as before.",
    };
    type In = WorkflowListIn;
    type Out = WorkflowListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowCreateIn {
    /// The title people see. It becomes the file's `name:`.
    #[arg(index = 1)]
    pub title: String,
    /// The machine that keeps the workflow. Default: `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The plugin to make it in: one of the machine's own plugins (`plugin.list`). The file is `<plugin folder>/workflows/<id>.yaml` and the id `<plugin>:<id>`. Without it the file goes to the machine's workflows folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub plugin: Option<String>,
}

impl Validate for WorkflowCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.title.trim().is_empty() {
            return Err(invalid("a workflow needs a title"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowCreateOut {
    /// The generated id, `<machine>/wf-3k9x0abq`. It never changes.
    pub id: String,
    pub machine: String,
    pub title: String,
}

pub struct WorkflowCreate;

impl Op for WorkflowCreate {
    const SPEC: Spec = Spec {
        name: "workflow.create",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make an empty workflow with a generated id",
        guidance: "Writes `workflows/<id>.yaml` with the title and no nodes, and answers the id. Add nodes with workflow.put.",
    };
    type In = WorkflowCreateIn;
    type Out = WorkflowCreateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowDeleteIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowDeleteOut {
    pub id: String,
    pub machine: String,
}

pub struct WorkflowDelete;

impl Op for WorkflowDelete {
    const SPEC: Spec = Spec {
        name: "workflow.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete a workflow and keep the items it delivered",
        guidance: "Removes the workflow's file and its script `kv` rows. The items it delivered stay in their inboxes: they stop getting updates, and archive by hand or through retention.",
    };
    type In = WorkflowDeleteIn;
    type Out = WorkflowDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowRenameIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// The new title people see. It becomes the file's `name:`.
    #[arg(index = 2)]
    pub title: String,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowRenameIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)?;
        if self.title.trim().is_empty() {
            return Err(invalid("a workflow needs a title"));
        }
        Ok(())
    }
}

pub struct WorkflowRename;

impl Op for WorkflowRename {
    const SPEC: Spec = Spec {
        name: "workflow.rename",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Change a workflow's title and keep the rest of its file",
        guidance: "Rewrites only the top-level `name:` of `workflows/<id>.yaml`, so comments and every other line stay as written. A file with no `name:` gets one. \
                   The id never changes. A file that does not pass the workflow checks can still be renamed. Answers the id, the machine and the title.",
    };
    type In = WorkflowRenameIn;
    type Out = WorkflowCreateOut;
}

fn parse_input(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("input must be a JSON object of source node to messages, for example '{\"prs\": [{\"id\": \"acme/app#1\"}]}'".to_string()),
        Err(e) => Err(format!("input is not valid JSON: {e}")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowGetIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowGetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNode {
    pub id: String,
    /// The node type: `github`, `exec`, `cron`, `script`, `deliver`, `notify`, `chat` or `session`.
    #[serde(rename = "type")]
    pub kind: String,
    /// What the node is for, as Markdown the person who wrote the file meant to be rendered. Null when the file has none.
    #[serde(default)]
    pub description: Option<String>,
    /// Where the node sits in the drawn graph, `[x, y]`. Null when it has no place yet.
    #[serde(default)]
    pub pos: Option<[f64; 2]>,
    /// Every other key of the node, as the file writes it: `{query, limit, ...}`. A key left out has its default.
    #[serde(default)]
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphWire {
    pub from: String,
    /// The output port of `from`. Default 0.
    #[serde(default)]
    pub out: u32,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowGraph {
    /// The workflow's title as the file's `name:` has it. Null when the file has none, which shows the workflow's id.
    #[serde(default)]
    pub name: Option<String>,
    /// What the workflow is for, as Markdown the person who wrote the file meant to be rendered. Null when the file has none.
    #[serde(default)]
    pub description: Option<String>,
    /// In the order of the file.
    pub nodes: Vec<GraphNode>,
    #[serde(default)]
    pub wires: Vec<GraphWire>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodePorts {
    /// 0 for a source, else 1.
    pub inputs: usize,
    /// How many output ports the node has: 1 for a source, the `outputs` of a script, 0 for a deliver node.
    pub outputs: usize,
}

/// How a node is drawn on its card, so a view needs no table of node types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeCard {
    /// The card's icon: `pull-request`, `terminal`, `clock`, `code`, `inbox`, `bell`, `chat` or `play`. A view draws a generic icon for a name it does not know.
    pub icon: String,
    /// The node type in words: `GitHub search`, `Command`, `Script`, ...
    pub label: String,
    /// The node's main settings on one line: a query and its interval, a command, a schedule, an inbox.
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowGetOut {
    /// The workflow's id, the file name without `.yaml`.
    pub id: String,
    pub machine: String,
    /// The absolute path of the workflow's file on `machine`, a path on that machine and never machine-qualified.
    pub path: String,
    /// The file as it is on disk, comments and all.
    pub text: String,
    /// Why the newest text of the file was refused; the last good version keeps running. Null when the file is fine.
    pub error: Option<String>,
    /// The file as nodes and wires, for showing it. The file is the source of truth and is edited as text. Null when the text does not parse (see `error`).
    pub graph: Option<WorkflowGraph>,
    /// The ports of each node of `graph`, by node id. Empty when `graph` is null.
    pub ports: BTreeMap<String, NodePorts>,
    /// How each node of `graph` is drawn, by node id. Empty when `graph` is null, and from a machine whose daemon predates it.
    #[serde(default)]
    pub cards: BTreeMap<String, NodeCard>,
    /// What is wrong with a node of the running workflow, by node id: a deliver node whose inbox is missing or on another machine. A node that works has no entry.
    pub node_errors: BTreeMap<String, String>,
}

pub struct WorkflowGet;

impl Op for WorkflowGet {
    const SPEC: Spec = Spec {
        name: "workflow.get",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a workflow as YAML text and as a graph",
        guidance: "Answers the file as written, with its absolute `path` on the machine that holds it, and the same workflow as a graph of nodes, wires and ports for viewing. Descriptions are Markdown. The file is edited as text: change it in place, or send the whole file back with workflow.put. A workflow whose newest text was refused answers that text with its error.",
    };
    type In = WorkflowGetIn;
    type Out = WorkflowGetOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowPutIn {
    /// The workflow, as `<machine>/<id>` or `<id>`. A workflow that does not exist is made (`workflow.create` makes one with a generated id).
    #[arg(index = 1)]
    pub workflow: String,
    /// The whole file, as YAML.
    #[arg(long)]
    pub text: String,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowPutIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowPutOut {
    pub id: String,
    pub machine: String,
    /// True when no file of this name existed before.
    pub created: bool,
}

pub struct WorkflowPut;

impl Op for WorkflowPut {
    const SPEC: Spec = Spec {
        name: "workflow.put",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Write a workflow and apply it now",
        guidance: "Takes the whole workflow as `text`, the YAML, and writes it as given, comments and all. Checks it first: the YAML, the wires and the code of every script node. One that does not pass is refused as `invalid` with the first problem, and nothing is written. A good one replaces the file in one step and takes effect at once, as if the file was edited.",
    };
    type In = WorkflowPutIn;
    type Out = WorkflowPutOut;
}

/// One change to a workflow's graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowChangeItem {
    /// Add a node. `id` defaults to `<type>-<n>`, the first free one. `fields` default to what `workflow.node_types` says a new node starts with. `pos` is `[x, y]` on the canvas.
    AddNode {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pos: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fields: Option<Map<String, Value>>,
        /// Markdown notes on the node, for people.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Remove a node and every wire to or from it.
    RemoveNode { id: String },
    /// Wire output `out` (default 0) of `from` to the input of `to`.
    AddWire {
        from: String,
        #[serde(default)]
        out: u32,
        to: String,
    },
    RemoveWire {
        from: String,
        #[serde(default)]
        out: u32,
        to: String,
    },
    /// Put a node at `pos`, `[x, y]` on the canvas.
    MoveNode { id: String, pos: [f64; 2] },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowChangeIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// The changes, in order, as a JSON list: `[{"op": "add_node", "type": "notify", "pos": [480, 120]}, {"op": "add_wire", "from": "prs", "to": "notify-1"}]`.
    // The full path stops clap from reading a Vec as a repeated flag: --changes is one JSON list, and parse_changes makes the whole Vec.
    #[arg(long, value_name = "JSON", value_parser = parse_changes)]
    pub changes: ::std::vec::Vec<WorkflowChangeItem>,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

fn parse_changes(text: &str) -> Result<Vec<WorkflowChangeItem>, String> {
    serde_json::from_str(text).map_err(|e| format!("changes is a JSON list of {{\"op\": \"add_node\" | \"remove_node\" | \"add_wire\" | \"remove_wire\" | \"move_node\", ...}}: {e}"))
}

impl Validate for WorkflowChangeIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)?;
        if self.changes.is_empty() {
            return Err(invalid("give at least one change"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowChangeOut {
    pub id: String,
    pub machine: String,
    /// The ids of the nodes `add_node` made, in the order of the changes.
    pub added: Vec<String>,
    /// The changes that take these back, to send as one `workflow.change`. A removed node comes back with its settings, place,
    /// description and wires. A move of a node that had no place has none.
    #[serde(default)]
    pub undo: Vec<WorkflowChangeItem>,
    /// What the changes left for a person to see to, such as a node whose settings still name a removed node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub struct WorkflowChange;

impl Op for WorkflowChange {
    const SPEC: Spec = Spec {
        name: "workflow.change",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Add, remove, wire or move a workflow's nodes",
        guidance: "Applies the changes in order to the workflow's graph and writes the file once, with the same checks as workflow.put: a change that fails, or a result that fails the checks, writes nothing. \
                   The file is written again from its graph: keys keep a fixed order, text over several lines (a script's code, a prompt) stays a | block, and comments are dropped. \
                   Answers the ids of the nodes it added. To undo, send the opposite change: remove_node for an add_node, remove_wire for an add_wire.",
    };
    type In = WorkflowChangeIn;
    type Out = WorkflowChangeOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowNodeTypesIn {
    /// The machine whose node types to list. Default: `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowNodeTypesIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowNodeType {
    /// The `type` a workflow file writes.
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    /// The card's icon, as in workflow.get's `cards`.
    pub icon: String,
    /// `Sources`, `Logic`, `Deliver` or `Start work`.
    pub group: String,
    /// What the node does, in one sentence.
    pub about: String,
    /// 0 for a source, else 1.
    pub inputs: usize,
    /// The fields a new node starts with (workflow.change's add_node without fields).
    pub fields: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowNodeTypesOut {
    pub machine: String,
    /// In palette order: by group, then as listed.
    pub types: Vec<WorkflowNodeType>,
}

pub struct WorkflowNodeTypes;

impl Op for WorkflowNodeTypes {
    const SPEC: Spec = Spec {
        name: "workflow.node_types",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the node types a machine's workflows can use",
        guidance: "Answers every node type the machine's daemon reads, grouped for a palette, with the fields a new node of the type starts with. A machine on an older version lists only what it runs.",
    };
    type In = WorkflowNodeTypesIn;
    type Out = WorkflowNodeTypesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowPreviewIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// Run this text instead of the workflow's file. It is not saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub text: Option<String>,
    /// Messages to run instead of the sources' last polls: a JSON object of source node to a list of messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_input)]
    pub input: Option<Map<String, Value>>,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowPreviewIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)?;
        if let Some(input) = &self.input
            && let Some((node, _)) = input.iter().find(|(_, messages)| !messages.as_array().is_some_and(|list| list.iter().all(Value::is_object)))
        {
            return Err(invalid(format!("input for {node:?} is a list of message objects")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewPort {
    /// How many messages left through this port.
    pub count: usize,
    /// The first 20 of them.
    pub sample: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewNode {
    /// The node's id in the workflow.
    pub id: String,
    /// `github`, `exec`, `cron`, `script`, `deliver`, `notify`, `chat` or `session`.
    pub kind: String,
    /// How many messages the node took in. A source takes none.
    pub received: usize,
    /// One entry per output port: a source has one, a script its `outputs`, a deliver node none.
    pub emitted: Vec<PreviewPort>,
    /// Messages in that produced no message out: dropped by the script, or lost to its error.
    pub dropped: usize,
    /// What `console.log` wrote, at most 200 lines.
    pub logs: Vec<String>,
    /// The last error of a script call. The message that caused it was dropped and the others still ran.
    pub error: Option<String>,
    /// For a deliver node: the ids (`owner/repo#7`) of the items that would be in it. Empty for other nodes.
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowPreviewOut {
    pub machine: String,
    pub workflow: String,
    /// The nodes in the order they ran.
    pub nodes: Vec<PreviewNode>,
}

pub struct WorkflowPreview;

impl Op for WorkflowPreview {
    const SPEC: Spec = Spec {
        name: "workflow.preview",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Run a workflow without saving anything",
        guidance: "Runs the workflow, or the unsaved `text`, on each source's last polled messages (one poll when a source has none yet, whose answer is not stored). `input` replaces them for the sources it names. Commits nothing: no items, no memberships, and the `kv` writes of the scripts stay in memory for the run. Script `state` starts empty.",
    };
    type In = WorkflowPreviewIn;
    type Out = WorkflowPreviewOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowRefreshIn {
    /// Poll the sources of this workflow, as `<machine>/<id>` or `<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub workflow: Option<String>,
    /// Poll the sources of the workflows that deliver to this inbox (`<machine>/<id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub inbox: Option<String>,
    /// The machine whose sources to poll. Default: the machine the workflow or inbox id names, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowRefreshIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        if self.workflow.is_some() && self.inbox.is_some() {
            return Err(invalid("give workflow or inbox, not both"));
        }
        if let Some(workflow) = &self.workflow {
            check_workflow(workflow)?;
        }
        self.inbox.as_deref().map_or(Ok(()), crate::core::inbox::check_inbox)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowRefreshOut {
    pub machine: String,
    /// The sources the poller was told to read now, as `<machine>/<workflow>/<node>`. The poll runs after the answer: read the items again, or wait for `inbox.changed`.
    pub sources: Vec<String>,
}

pub struct WorkflowRefresh;

impl Op for WorkflowRefresh {
    const SPEC: Spec = Spec {
        name: "workflow.refresh",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Poll workflow sources now",
        guidance: "Wakes the poller for every source of a workflow, or every source of the workflows that deliver to an inbox, whatever their interval. Without either, it wakes every source.",
    };
    type In = WorkflowRefreshIn;
    type Out = WorkflowRefreshOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowRunIn {
    /// The workflow, as `<machine>/<id>` or `<id>`.
    #[arg(index = 1)]
    pub workflow: String,
    /// The `chat` or `session` node to start, by its id in the workflow.
    #[arg(index = 2)]
    pub node: String,
    /// The machine that holds the workflow. Default: the machine part of the id, else `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowRunIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)?;
        check_workflow(&self.workflow)?;
        if self.node.trim().is_empty() {
            return Err(invalid("give the node's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowRunOut {
    pub machine: String,
    /// The workflow, as `<machine>/<id>`.
    pub workflow: String,
    pub node: String,
    /// The chat or session the run started, as the machine names it. None for a task node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The task a task node filed. None for a chat or session node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The `unattended.start` run that records the start.
    pub run_id: String,
}

pub struct WorkflowRun;

impl Op for WorkflowRun {
    const SPEC: Spec = Spec {
        name: "workflow.run",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Run a workflow's chat or session node now, as if its cron came due",
        guidance: "Takes a chat or session node that a cron source feeds. The cron source makes its message for the current minute, the workflow's scripts route it as a poll would, and the node starts one chat or session for what reaches it, \
                   on the machine that holds the workflow. It starts whether the workflow is switched off, the node is at max_live, or the due time is not now. \
                   Script state that the route writes is not kept. Answer with the session and the unattended.start run. \
                   A second call for the same node in the same minute fails with kind conflict, so a double click starts one; so does a call in a minute the cron already started. \
                   It does not move the cron's next due time. A node no cron source feeds, or whose message a script drops, fails with kind invalid: workflow.refresh polls the other sources.",
    };
    type In = WorkflowRunIn;
    type Out = WorkflowRunOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct WorkflowMigrateIn {
    /// Print what the migration would do and change nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub dry_run: bool,
    /// The machine whose files to migrate. Default: `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for WorkflowMigrateIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_machine(&self.machine)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MigratedInbox {
    /// The inbox node as the sheet named it: `<sheet>/<node>`.
    pub from: String,
    /// The generated inbox id. A dry run shows `in-<new>`: the id is made when the migration runs.
    pub id: String,
    pub title: String,
    /// The folder's name, when the node had one.
    pub folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MigratedSheet {
    /// The file `inbox/<sheet>.yaml`, without `.yaml`.
    pub sheet: String,
    /// The generated workflow id. A dry run shows `wf-<new>`.
    pub workflow: String,
    /// The workflow's title: the sheet's `name:`, else its file name.
    pub title: String,
    pub inboxes: Vec<MigratedInbox>,
    /// Why the sheet cannot be translated. It moves to `workflows/<sheet>.yaml` as it is and shows its error there.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowMigrateOut {
    pub machine: String,
    pub dry_run: bool,
    /// Whether `inbox/*.yaml` exists and `workflows/` does not. A migration that is not pending changes nothing.
    pub pending: bool,
    pub sheets: Vec<MigratedSheet>,
    /// The folder names the inbox nodes gave, one folder each.
    pub folders: Vec<String>,
    /// Rows `inbox.db` rewrites: memberships (inbox and source ids), seen marks, exec items (their scope) and script `kv` rows.
    pub memberships: u64,
    pub marks: u64,
    pub exec_items: u64,
    pub kv_rows: u64,
    /// Tagged inboxes and folders in `sessions.db` that move to the new ids.
    pub tagged: u64,
}

pub struct WorkflowMigrate;

impl Op for WorkflowMigrate {
    const SPEC: Spec = Spec {
        name: "workflow.migrate",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Turn the old inbox sheets into workflows and inboxes with generated ids",
        guidance: "The daemon runs this once at start, when `inbox/*.yaml` exists and `workflows/` does not (set KTRLR_WORKFLOW_MIGRATE=manual in the daemon's environment to skip that and run it with this op). \
                   Each sheet becomes a workflow with a generated id; each inbox node becomes an inbox, and each distinct folder name becomes a folder. Items, events, seen marks, tags and script `kv` rows follow to the new ids. \
                   The sheet files are renamed to `.yaml.migrated`: nothing is deleted. With dry_run it prints the plan and the row counts and changes nothing.",
    };
    type In = WorkflowMigrateIn;
    type Out = WorkflowMigrateOut;
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: WorkflowChangeIn,
    }

    /// The daemon tests call the op over JSON, so only this one goes through clap.
    #[test]
    fn changes_parse_from_the_command_line_as_one_json_list() {
        let changes = r#"[{"op": "add_node", "type": "notify", "pos": [480, 120]}, {"op": "add_wire", "from": "prs", "to": "notify-1"}]"#;
        let cli = Cli::try_parse_from(["ktrl", "personal:wf", "--changes", changes]).expect("parses");
        assert_eq!(cli.args.changes.len(), 2);
        assert!(matches!(&cli.args.changes[1], WorkflowChangeItem::AddWire { out: 0, .. }));
        assert!(Cli::try_parse_from(["ktrl", "personal:wf", "--changes", "[{\"op\": \"nope\"}]"]).is_err());
    }
}
