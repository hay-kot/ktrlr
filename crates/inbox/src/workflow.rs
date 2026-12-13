//! A workflow: one YAML file of nodes and the wires between them.
//!
//! ```yaml
//! name: Work
//! description: |
//!   What this workflow is for, as **Markdown**.
//! nodes:
//!   - id: my-prs
//!     description: My open pull requests.
//!     type: github
//!     query: "is:open is:pr author:@me archived:false"
//!     interval: 1m
//!     pos: [80, 120]
//!   - id: to-mine
//!     type: deliver
//!     inbox: in-3k9x0abq
//! wires:
//!   - { from: my-prs, to: to-mine }
//! ```
//!
//! `github` is one source type. `exec` is another: it runs a shell command on the machine that owns the workflow and reads a JSON array
//! of objects, or JSON lines, from its stdout, each with a unique `id`.
//!
//! ```yaml
//!   - id: builds
//!     type: exec
//!     command: ./list-builds.sh
//!     timeout: 30s
//!     cwd: ~/code/ci      # optional: absolute or ~/
//!     env: { REGION: eu } # optional: at most 32 literal values
//!     interval: 5m        # default 5m, at least 60s
//! ```
//!
//! `cron` is a third: it emits one message per due time of a cron expression, for the nodes that act on a schedule.
//!
//! ```yaml
//!   - id: morning
//!     type: cron
//!     schedule: "0 9 * * 1-5"  # five fields, in the daemon's time zone
//!     missed: run              # default; skip drops a due time the daemon slept through
//! ```
//!
//! A `deliver` node puts what reaches it into an inbox that exists on its own: `inbox` is the inbox's id, bare or `<machine>/<id>`, or
//! `$inbox.<key>`, an inbox the workflow's plugin declares in its `plugin.yaml` and each machine binds to an inbox of its own.
//!
//! A `script` node sits between a source and a deliver node: `code` is the body of `function (msg, node, state, kv) { ... }`, `outputs`
//! is how many ports it has, and a wire names the port it leaves from with `out` (default 0).
//!
//! A `notify` node raises a notification for each new message that reaches it, with no output of its own. `title` and `body` are
//! templates over the message (`{{repo}} #{{num}}`; `template.rs` has the syntax), `level` is `info` or `needs`, and `cooldown` is the least time between two
//! notifications for one item.
//!
//! ```yaml
//!   - id: ping
//!     type: notify
//!     title: "{{ title or id }}"  # default
//!     body: "{{repo}} #{{num}}"
//!     level: info         # default
//!     cooldown: 5m        # default, 0s to 24h
//! ```
//!
//! A `chat` node starts an unattended chat in an agent workspace for each new message that reaches it, with no output of its own
//! (`start.rs` has the rules: once per id, a first poll that only records, and `max_live`).
//!
//! ```yaml
//!   - id: triage
//!     type: chat
//!     workspace: homelab     # the workspace's key
//!     machine: box           # optional: default the workflow's machine
//!     prompt: "Look at {{title}}: {{url}}"
//!     max_live: 1            # default 1, at most 20
//! ```
//!
//! A `session` node starts a code session the same way, from a git remote:
//!
//! ```yaml
//!   - id: fix
//!     type: session
//!     remote: "git@github.com:{{repo}}.git"
//!     machine: box           # optional
//!     agent: claude          # optional: the agent command
//!     prompt: "Fix {{title}}"  # optional
//!     task: "{{task}}"       # optional: a task id the session is assigned
//!     tags: [workflow]       # optional
//!     max_live: 3            # default 3, at most 20
//! ```
//!
//! `description` is optional Markdown on the workflow and on every node of every type. It is for people: the daemon never reads it as
//! anything but text.
//!
//! Decoding is strict: an unknown key in a node is an error, so a typo never reads as a default.

use std::collections::BTreeMap;
use std::time::Duration;

use ktrlr_kernel::cron::Cron;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_yaml::{Mapping, Value};

pub use crate::cron::{CronSource, Missed};
use crate::start;
pub use crate::start::{Chat, SessionStart, Start, TaskStart};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 100;
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(60);
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);
pub const DEFAULT_EXEC_INTERVAL: Duration = Duration::from_secs(300);
pub const MAX_EXEC_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_EXEC_ENV: usize = 32;
pub const DEFAULT_NOTIFY_TITLE: &str = "{{ title or id }}";
pub const DEFAULT_NOTIFY_COOLDOWN: Duration = Duration::from_secs(300);
pub const MAX_NOTIFY_COOLDOWN: Duration = Duration::from_secs(24 * 3600);
pub use flows::{DEFAULT_TIMEOUT, MAX_OUTPUTS, MAX_TIMEOUT, MIN_TIMEOUT};

#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    /// The file's stem.
    pub id: String,
    /// The title people see.
    pub name: String,
    /// Markdown about the workflow, for people.
    pub description: Option<String>,
    pub nodes: Vec<Node>,
    pub wires: Vec<Wire>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    /// Markdown about the node, for people.
    pub description: Option<String>,
    pub pos: Option<[f64; 2]>,
    pub kind: NodeKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Source(Source),
    Script(Script),
    Deliver(Deliver),
    Notify(Notify),
    Start(Start),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    /// The body of `function (msg, node, state, kv) { ... }`.
    pub code: String,
    pub outputs: usize,
    pub timeout: Duration,
}

/// A node that brings items in. Every source polls on an `interval`.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Github(Github),
    Exec(Exec),
    Cron(CronSource),
}

impl Source {
    /// The node `type` in the workflow file, which is also the `key_kind` of the items the source makes.
    pub fn type_name(&self) -> &'static str {
        match self {
            Source::Github(_) => "github",
            Source::Exec(_) => "exec",
            Source::Cron(_) => "cron",
        }
    }

    pub fn interval(&self) -> Duration {
        match self {
            Source::Github(github) => github.interval,
            Source::Exec(exec) => exec.interval,
            Source::Cron(_) => crate::cron::INTERVAL,
        }
    }

    /// What makes the source bring items in, in words: `GitHub every 5m`, `Command every 1h`, `Weekdays at 9:00`.
    pub fn trigger(&self) -> String {
        match self {
            Source::Github(github) => format!("GitHub every {}", crate::graph::short_duration(github.interval)),
            Source::Exec(exec) => format!("Command every {}", crate::graph::short_duration(exec.interval)),
            Source::Cron(cron) => match cron.input() {
                Some(key) => format!("Schedule from input {key}"),
                None => ktrlr_kernel::cron::describe(&cron.schedule).unwrap_or_else(|| format!("Cron {}", cron.schedule.trim())),
            },
        }
    }

    /// The `key_scope` of the items the source makes, `address` being the source node's `<workflow>/<node>`. Two exec or cron
    /// nodes never share items, because each has its own ids.
    pub fn key_scope(&self, address: &str) -> String {
        match self {
            Source::Github(github) => github.scope().to_owned(),
            Source::Exec(_) | Source::Cron(_) => address.to_owned(),
        }
    }

    /// Whether one successful answer lists every item the source holds. An item the source held and a complete answer leaves out has
    /// ended, as a cron source's last due time has when the next one comes; a search that returns a page of the matches says nothing about the others.
    pub fn answers_completely(&self) -> bool {
        matches!(self, Source::Exec(_) | Source::Cron(_))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Exec {
    /// Run as `sh -c <command>`. It is never templated.
    pub command: String,
    pub timeout: Duration,
    /// A directory on the workflow's machine: absolute, or starting with `~/`.
    pub cwd: Option<String>,
    /// Added to the daemon's environment.
    pub env: BTreeMap<String, String>,
    pub interval: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Github {
    pub query: String,
    pub limit: usize,
    pub interval: Duration,
    /// The GitHub host `gh` is logged in to, for a GitHub Enterprise server. Default: github.com.
    pub account: Option<String>,
}

/// A node that puts its messages into an inbox that exists on its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Deliver {
    /// The inbox as written: `in-3k9x0abq`, `<machine>/in-3k9x0abq`, or `$inbox.<key>`.
    pub inbox: String,
}

/// The prefix of a deliver node's reference to an inbox its plugin declares.
pub const INBOX_REF: &str = "$inbox.";

/// A key of `plugin.yaml`: a lowercase letter, then lowercase letters, digits and `_`.
pub fn valid_binding_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z')) && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Deliver {
    /// The key of `$inbox.<key>`: an inbox the workflow's plugin binds on each machine. None for an inbox id.
    pub fn binding(&self) -> Option<&str> {
        self.inbox.strip_prefix(INBOX_REF)
    }

    /// The machine part of `inbox`, when it has one, and the inbox's id.
    pub fn target(&self) -> (Option<&str>, &str) {
        match self.inbox.split_once('/') {
            Some((machine, id)) => (Some(machine), id),
            None => (None, &self.inbox),
        }
    }
}

/// A node that raises a notification for each new message that reaches it.
#[derive(Debug, Clone, PartialEq)]
pub struct Notify {
    /// A template over the message: see `template.rs`.
    pub title: String,
    pub body: Option<String>,
    pub level: NotifyLevel,
    /// The least time between two notifications for one item.
    pub cooldown: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyLevel {
    Info,
    Needs,
    Error,
    Success,
}

impl NotifyLevel {
    pub const NAMES: [&'static str; 4] = ["info", "needs", "error", "success"];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    pub from: String,
    /// The output port of `from` the wire leaves from.
    pub out: usize,
    pub to: String,
}

impl Github {
    /// The host the search runs against, which scopes the item keys.
    pub fn scope(&self) -> &str {
        self.account.as_deref().unwrap_or(crate::github::DEFAULT_HOST)
    }
}

impl Workflow {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The address of a node outside its workflow: `<workflow>/<node>`.
    pub fn address(&self, node: &str) -> String {
        format!("{}/{node}", self.id)
    }

    /// The nodes a source node can reach by wires, through script nodes or not.
    fn reachable_from<'a>(&'a self, source: &'a str) -> Vec<&'a str> {
        let mut seen: Vec<&str> = vec![source];
        let mut pending: Vec<&str> = vec![source];
        while let Some(from) = pending.pop() {
            for wire in self.wires.iter().filter(|wire| wire.from == from) {
                if !seen.contains(&wire.to.as_str()) {
                    seen.push(&wire.to);
                    pending.push(&wire.to);
                }
            }
        }
        seen
    }

    /// The deliver nodes a source node can reach, through script nodes or not, in the order of the nodes.
    pub fn deliveries_of(&self, source: &str) -> Vec<&Node> {
        let seen = self.reachable_from(source);
        self.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Deliver(_)) && seen.contains(&node.id.as_str())).collect()
    }

    /// The notify nodes a source node can reach, in the order of the nodes.
    pub fn notifies_of(&self, source: &str) -> Vec<(&Node, &Notify)> {
        let seen = self.reachable_from(source);
        self.nodes
            .iter()
            .filter(|node| seen.contains(&node.id.as_str()))
            .filter_map(|node| match &node.kind {
                NodeKind::Notify(notify) => Some((node, notify)),
                _ => None,
            })
            .collect()
    }

    /// The start nodes a source node can reach, in the order of the nodes.
    pub fn starts_of(&self, source: &str) -> Vec<(&Node, &Start)> {
        let seen = self.reachable_from(source);
        self.nodes
            .iter()
            .filter(|node| seen.contains(&node.id.as_str()))
            .filter_map(|node| match &node.kind {
                NodeKind::Start(start) => Some((node, start)),
                _ => None,
            })
            .collect()
    }

    /// The nodes in an order where every wire goes from an earlier node to a later one. Workflow parsing refuses cycles, so every
    /// node is in the answer.
    pub fn topological_order(&self) -> Vec<&Node> {
        let mut waiting: Vec<usize> = self.nodes.iter().map(|node| self.wires.iter().filter(|wire| wire.to == node.id).count()).collect();
        let mut order: Vec<&Node> = Vec::new();
        let mut done = vec![false; self.nodes.len()];
        while let Some(next) = (0..self.nodes.len()).find(|&i| !done[i] && waiting[i] == 0) {
            done[next] = true;
            order.push(&self.nodes[next]);
            for wire in self.wires.iter().filter(|wire| wire.from == self.nodes[next].id) {
                if let Some(target) = self.nodes.iter().position(|node| node.id == wire.to) {
                    waiting[target] -= 1;
                }
            }
        }
        order
    }

    /// The script nodes, with their code.
    pub fn scripts(&self) -> impl Iterator<Item = (&Node, &Script)> {
        self.nodes.iter().filter_map(|node| match &node.kind {
            NodeKind::Script(script) => Some((node, script)),
            _ => None,
        })
    }
}

/// A workflow file. The top-level keys are checked here; each node is read by `parse_node`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawWorkflow {
    /// The title people see. The file name when empty.
    pub(crate) name: Option<String>,
    /// Read as a raw value: serde would take the number 5 as the text "5".
    #[schemars(with = "Option<String>")]
    pub(crate) description: Option<Value>,
    /// The nodes. Each has an `id` and a `type`, plus the keys of its type.
    #[schemars(with = "Vec<String>")]
    pub(crate) nodes: Vec<Value>,
    /// The connections between nodes. A node can have several.
    #[serde(default)]
    pub(crate) wires: Vec<RawWire>,
}

/// One connection from the output of a node to the input of another.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Wire")]
pub(crate) struct RawWire {
    /// The id of the node the wire leaves. A deliver, notify, chat or session node has no output.
    pub(crate) from: String,
    /// The output port of `from` the wire leaves from. Default 0. Only a script node has more than one (`outputs`).
    #[serde(default)]
    pub(crate) out: Option<u32>,
    /// The id of the node the wire enters. A github, exec or cron node takes no input.
    pub(crate) to: String,
}

/// Polls a GitHub search with `gh` and emits one message per result.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawGithub {
    /// A GitHub search query, as typed in the search box, such as `is:open is:pr author:@me archived:false`. Not empty.
    pub(crate) query: String,
    /// The most results to read per poll, 1 to 100. Default 50.
    #[schemars(extend("minimum" = 1, "maximum" = 100))]
    pub(crate) limit: Option<usize>,
    /// How often to poll: an integer and a unit, s, m, h or d. Default 60s, and at least 60s because GitHub rate limits searches.
    #[schemars(extend("pattern" = "^[0-9]+[smhd]$"))]
    pub(crate) interval: Option<String>,
    /// The GitHub host `gh` is logged in to, for a GitHub Enterprise server. Default github.com.
    pub(crate) account: Option<String>,
}

/// Runs a shell command on the machine that owns the workflow and reads a JSON array of objects, or JSON lines, from its stdout. Each object needs a unique `id`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawExec {
    /// Run as `sh -c <command>`. It is never templated. Not empty.
    pub(crate) command: String,
    /// How long one run may take: an integer and a unit, ms, s or m. Required, more than 0 and at most 120s.
    #[schemars(extend("pattern" = "^[0-9]+(ms|s|m)$"))]
    pub(crate) timeout: String,
    /// The directory to run in, on the workflow's machine: an absolute path, or one that starts with `~/`.
    pub(crate) cwd: Option<String>,
    /// Added to the daemon's environment. Literal values, at most 32 entries.
    #[schemars(extend("maxProperties" = 32))]
    pub(crate) env: Option<BTreeMap<String, String>>,
    /// How often to run: an integer and a unit, s, m, h or d. Default 300s, and at least 60s.
    #[schemars(extend("pattern" = "^[0-9]+[smhd]$"))]
    pub(crate) interval: Option<String>,
}

/// Emits one message per due time of a cron expression, for the nodes that act on a schedule.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawCron {
    /// A five-field cron expression in the daemon's time zone, or `$inputs.<key>`, an input of the plugin's `plugin.yaml` that each machine can set.
    pub(crate) schedule: String,
    /// What to do with a due time the daemon slept through: `run` (default) or `skip`.
    #[schemars(extend("enum" = ["run", "skip", null]))]
    pub(crate) missed: Option<String>,
}

/// Runs JavaScript on each message that reaches it. The code returns null to drop the message, an object to send it out of port 0, or an array whose element i goes out of port i.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawScript {
    /// The body of `function (msg, node, state, kv) { ... }`. Not empty.
    pub(crate) code: String,
    /// How many output ports the node has, 1 to 16. Default 1. A wire names the port it leaves from with `out`.
    #[schemars(extend("minimum" = 1, "maximum" = 16))]
    pub(crate) outputs: Option<usize>,
    /// How long one run may take: an integer and a unit, ms, s or m, from 100ms to 60s. Default 5s.
    #[schemars(extend("pattern" = "^[0-9]+(ms|s|m)$"))]
    pub(crate) timeout: Option<String>,
}

/// Puts what reaches it into an inbox that exists on its own. It has no output.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawDeliver {
    /// The inbox: its id, `<machine>/<id>`, or `$inbox.<key>`, an inbox the workflow's plugin declares under `inboxes` in `plugin.yaml` and each machine binds to an inbox of its own.
    pub(crate) inbox: String,
}

/// Starts an unattended chat in an agent workspace for each new message that reaches it. It has no output.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawChat {
    /// The workspace's key: the last part of its id. In a plugin, `$workspace.<name>` names one of the plugin's own workspaces.
    pub(crate) workspace: String,
    /// The machine to start it on. Default the workflow's machine. A name as `machine.list` shows it, with no `/`.
    pub(crate) machine: Option<String>,
    /// The first prompt, a template over the message such as `Look at {{title}}: {{url}}`. Not empty.
    pub(crate) prompt: String,
    /// The most chats from this node that run at once, 1 to 20. Default 1.
    #[schemars(extend("minimum" = 1, "maximum" = 20))]
    pub(crate) max_live: Option<usize>,
}

/// Starts a code session from a git remote for each new message that reaches it. It has no output.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSession {
    /// The git remote to clone, a template over the message such as `git@github.com:{{repo}}.git`. Not empty.
    pub(crate) remote: String,
    /// The machine to start it on. Default the workflow's machine. A name as `machine.list` shows it, with no `/`.
    pub(crate) machine: Option<String>,
    /// The agent command to run.
    pub(crate) agent: Option<String>,
    /// The first prompt, a template over the message.
    pub(crate) prompt: Option<String>,
    /// A task id to assign to the session, a template over the message.
    pub(crate) task: Option<String>,
    /// Tags for the session. Each is at most 40 characters with no comma.
    #[schemars(extend("items" = {"type": "string", "maxLength": 40, "pattern": "^[^,]*$"}))]
    pub(crate) tags: Option<Vec<String>>,
    /// The most sessions from this node that run at once, 1 to 20. Default 3.
    #[schemars(extend("minimum" = 1, "maximum" = 20))]
    pub(crate) max_live: Option<usize>,
}

/// Files a task for each new message that reaches it, for agents to pick up. It has no output.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawTask {
    /// The task's title, a template over the message such as `Fix {{title}}`. Not blank.
    pub(crate) title: String,
    /// The task's description, a template over the message. Named `desc` because a node's own `description` is its notes for people.
    pub(crate) desc: Option<String>,
    /// The repository as owner/repo, a template over the message such as `{{repo}}`. An empty result files the task with no repo.
    pub(crate) repo: Option<String>,
    /// The id of the epic or task to file it under, such as `t-1a2b` or `box/t-1a2b`. Not a template. Without one the task is filed as an epic.
    pub(crate) parent: Option<String>,
    /// Tags for the task. Not templates. Each is at most 40 characters with no comma.
    #[schemars(extend("items" = {"type": "string", "maxLength": 40, "pattern": "^[^,]*$"}))]
    pub(crate) tags: Option<Vec<String>>,
    /// The id of a session to assign the task to, a template over the message. An empty result assigns none.
    pub(crate) assignee: Option<String>,
    /// The machine to file it on. Default the parent's, else the workflow's. A name as `machine.list` shows it, with no `/`.
    pub(crate) machine: Option<String>,
}

/// Raises a notification for each new message that reaches it. It has no output.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawNotify {
    /// A template over the message, such as `{{repo}} #{{num}}`. Default `{{title}}`. Not blank.
    pub(crate) title: Option<String>,
    /// A template over the message, for the notification's body.
    pub(crate) body: Option<String>,
    /// `info` (default), `needs`, which asks for attention, `error`, something failed, or `success`, something worked.
    #[schemars(extend("enum" = ["info", "needs", "error", "success", null]))]
    pub(crate) level: Option<String>,
    /// The least time between two notifications for one item: an integer and a unit, s, m, h or d, from 0s to 24h. Default 5m.
    #[schemars(extend("pattern" = "^[0-9]+[smhd]$"))]
    pub(crate) cooldown: Option<String>,
}

/// A workflow's id is its file's stem (letters, digits, `-`, `_` and `.`), and `<plugin>:<stem>` for a workflow of a plugin other than
/// the default one.
pub fn valid_id(id: &str) -> bool {
    match id.split_once(':') {
        Some((plugin, stem)) => valid_stem(plugin) && valid_stem(stem),
        None => valid_stem(id),
    }
}

/// A workflow file's stem: letters, digits, `-`, `_` and `.`, not starting with a dot.
pub fn valid_stem(stem: &str) -> bool {
    !stem.is_empty() && stem.len() <= 64 && !stem.starts_with('.') && stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Reads `text` as the workflow `id`. The error names the first problem, with the node it is in.
pub fn parse(id: &str, text: &str) -> Result<Workflow, String> {
    if !valid_id(id) {
        return Err(format!("{id:?} is not a workflow id: use letters, digits, '-', '_' and '.' in the file name"));
    }
    let raw: RawWorkflow = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let description = match raw.description {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text),
        Some(_) => return Err("description is text".into()),
    };
    let mut nodes: Vec<Node> = Vec::new();
    for (index, value) in raw.nodes.into_iter().enumerate() {
        let node = parse_node(value).map_err(|e| format!("nodes[{index}]: {e}"))?;
        if nodes.iter().any(|known| known.id == node.id) {
            return Err(format!("nodes[{index}]: two nodes are named {:?}", node.id));
        }
        nodes.push(node);
    }
    let mut wires = Vec::new();
    for (index, wire) in raw.wires.into_iter().enumerate() {
        let find = |name: &str| nodes.iter().find(|node| node.id == name).ok_or_else(|| format!("wires[{index}]: no node {name:?}"));
        let (from, to) = (find(&wire.from)?, find(&wire.to)?);
        let out = wire.out.unwrap_or(0) as usize;
        let outputs = match &from.kind {
            NodeKind::Source(_) => 1,
            NodeKind::Script(script) => script.outputs,
            NodeKind::Deliver(_) => {
                return Err(format!("wires[{index}]: {} -> {}: a deliver node has no output", wire.from, wire.to));
            }
            NodeKind::Notify(_) => {
                return Err(format!("wires[{index}]: {} -> {}: a notify node has no output", wire.from, wire.to));
            }
            NodeKind::Start(start) => {
                return Err(format!("wires[{index}]: {} -> {}: a {} node has no output", wire.from, wire.to, start.type_name()));
            }
        };
        if let NodeKind::Source(source) = &to.kind {
            return Err(format!("wires[{index}]: {} -> {}: a {} node takes no input", wire.from, wire.to, source.type_name()));
        }
        if out >= outputs {
            return Err(format!("wires[{index}]: {} has {outputs} {}, so out {out} does not exist", wire.from, if outputs == 1 { "output" } else { "outputs" }));
        }
        wires.push(Wire { from: wire.from, out, to: wire.to });
    }
    let workflow = Workflow { id: id.to_owned(), name: raw.name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| id.to_owned()), description, nodes, wires };
    if workflow.topological_order().len() != workflow.nodes.len() {
        let stuck: Vec<&str> = workflow.nodes.iter().filter(|node| !workflow.topological_order().iter().any(|done| done.id == node.id)).map(|node| node.id.as_str()).collect();
        return Err(format!("the wires make a cycle through {}", stuck.join(", ")));
    }
    Ok(workflow)
}

fn parse_node(value: Value) -> Result<Node, String> {
    let Value::Mapping(mut fields) = value else { return Err("a node is a mapping with an id and a type".into()) };
    let id = take_string(&mut fields, "id")?.ok_or("a node needs an id")?;
    if !valid_node_id(&id) {
        return Err(format!("{id:?} is not a node id: use letters, digits, '-', '_' and '.'"));
    }
    let kind = take_string(&mut fields, "type")?.ok_or_else(|| format!("node {id:?} needs a type"))?;
    let description = take_string(&mut fields, "description").map_err(|_| format!("node {id:?}: description is text"))?;
    let pos = take(&mut fields, "pos").map(|pos| serde_yaml::from_value::<[f64; 2]>(pos).map_err(|_| format!("node {id:?}: pos is [x, y]"))).transpose()?;
    let rest = Value::Mapping(fields);
    let kind = match kind.as_str() {
        "github" => NodeKind::Source(Source::Github(github(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        "exec" => NodeKind::Source(Source::Exec(exec(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        "cron" => NodeKind::Source(Source::Cron(cron(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        "script" => NodeKind::Script(script(rest).map_err(|e| format!("node {id:?}: {e}"))?),
        "deliver" => NodeKind::Deliver(deliver(rest).map_err(|e| format!("node {id:?}: {e}"))?),
        "notify" => NodeKind::Notify(notify(rest).map_err(|e| format!("node {id:?}: {e}"))?),
        "chat" => NodeKind::Start(Start::Chat(chat(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        "session" => NodeKind::Start(Start::Session(session(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        "task" => NodeKind::Start(Start::Task(task(rest).map_err(|e| format!("node {id:?}: {e}"))?)),
        other => {
            return Err(format!("node {id:?}: {other:?} is not a node type this version reads (github, exec, cron, script, deliver, notify, chat, session, task)"));
        }
    };
    Ok(Node { id, description, pos, kind })
}

fn valid_node_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn take(fields: &mut Mapping, key: &str) -> Option<Value> {
    fields.remove(key)
}

fn take_string(fields: &mut Mapping, key: &str) -> Result<Option<String>, String> {
    match take(fields, key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("{key} is text")),
    }
}

fn github(rest: Value) -> Result<Github, String> {
    let raw: RawGithub = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    if raw.query.trim().is_empty() {
        return Err("query is empty".into());
    }
    let limit = raw.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(format!("limit is between 1 and {MAX_LIMIT}"));
    }
    let interval = match raw.interval {
        None => DEFAULT_INTERVAL,
        Some(text) => parse_interval(&text)?,
    };
    if interval < MIN_INTERVAL {
        return Err(format!("interval is at least {} s: GitHub rate limits searches", MIN_INTERVAL.as_secs()));
    }
    let account = raw.account.map(|account| account.trim().to_owned()).filter(|account| !account.is_empty());
    Ok(Github { query: raw.query.trim().to_owned(), limit, interval, account })
}

fn exec(rest: Value) -> Result<Exec, String> {
    let raw: RawExec = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    if raw.command.trim().is_empty() {
        return Err("command is empty".into());
    }
    let timeout = parse_timeout(&raw.timeout)?;
    if timeout.is_zero() || timeout > MAX_EXEC_TIMEOUT {
        return Err(format!("timeout is more than 0 and at most {} s", MAX_EXEC_TIMEOUT.as_secs()));
    }
    let cwd = raw.cwd.map(|cwd| cwd.trim().to_owned()).filter(|cwd| !cwd.is_empty());
    if let Some(cwd) = &cwd
        && !(cwd.starts_with("~/") || std::path::Path::new(cwd).is_absolute())
    {
        return Err(format!("cwd {cwd:?} is an absolute path or starts with ~/"));
    }
    let env = raw.env.unwrap_or_default();
    if env.len() > MAX_EXEC_ENV {
        return Err(format!("env has at most {MAX_EXEC_ENV} entries"));
    }
    if env.iter().any(|(name, value)| name.contains('\0') || value.contains('\0')) {
        return Err("env holds a NUL character, which a process environment cannot carry".into());
    }
    if let Some(name) = env.keys().find(|name| name.is_empty() || name.contains('=')) {
        return Err(format!("env name {name:?} is not a variable name"));
    }
    let interval = match raw.interval {
        None => DEFAULT_EXEC_INTERVAL,
        Some(text) => parse_interval(&text)?,
    };
    if interval < MIN_INTERVAL {
        return Err(format!("interval is at least {} s", MIN_INTERVAL.as_secs()));
    }
    Ok(Exec { command: raw.command, timeout, cwd, env, interval })
}

fn cron(rest: Value) -> Result<CronSource, String> {
    let raw: RawCron = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let schedule = raw.schedule.trim().to_owned();
    let cron = match schedule.strip_prefix(crate::cron::INPUT_REF) {
        Some(key) if valid_binding_key(key) => None,
        Some(_) => return Err(format!("schedule {schedule:?}: $inputs.<key> names an input of plugin.yaml, a lowercase letter, then lowercase letters, digits and _")),
        None => Some(Cron::parse(&schedule)?),
    };
    let missed = match raw.missed.as_deref() {
        None | Some("run") => Missed::Run,
        Some("skip") => Missed::Skip,
        Some(other) => return Err(format!("missed {other:?} is run or skip")),
    };
    Ok(CronSource { schedule, cron, missed })
}

fn script(rest: Value) -> Result<Script, String> {
    let raw: RawScript = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    if raw.code.trim().is_empty() {
        return Err("code is empty".into());
    }
    let outputs = raw.outputs.unwrap_or(1);
    if outputs == 0 || outputs > MAX_OUTPUTS {
        return Err(format!("outputs is between 1 and {MAX_OUTPUTS}"));
    }
    let timeout = match raw.timeout {
        None => DEFAULT_TIMEOUT,
        Some(text) => parse_timeout(&text)?,
    };
    if !(MIN_TIMEOUT..=MAX_TIMEOUT).contains(&timeout) {
        return Err(format!("timeout is between {} ms and {} s", MIN_TIMEOUT.as_millis(), MAX_TIMEOUT.as_secs()));
    }
    Ok(Script { code: raw.code, outputs, timeout })
}

/// `500ms`, `5s` or `1m`.
pub fn parse_timeout(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let count: u64 = digits.parse().map_err(|_| format!("timeout {text:?} is a number and a unit: 500ms, 5s or 1m"))?;
    let millis = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        _ => return Err(format!("timeout {text:?} is a number and a unit: 500ms, 5s or 1m")),
    };
    count.checked_mul(millis).map(Duration::from_millis).ok_or_else(|| format!("timeout {text:?} is too long"))
}

fn deliver(rest: Value) -> Result<Deliver, String> {
    let raw: RawDeliver = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let inbox = raw.inbox.trim().to_owned();
    if let Some(key) = inbox.strip_prefix(INBOX_REF) {
        if !valid_binding_key(key) {
            return Err(format!("inbox {inbox:?}: $inbox.<key> names a key of plugin.yaml inboxes, a lowercase letter, then lowercase letters, digits and _"));
        }
        return Ok(Deliver { inbox });
    }
    let parts: Vec<&str> = inbox.split('/').collect();
    if parts.len() > 2 || parts.iter().any(|part| part.is_empty()) {
        return Err(format!("inbox {inbox:?} is an inbox id, or <machine>/<id>"));
    }
    Ok(Deliver { inbox })
}

fn checked(field: &str, template: &str) -> Result<(), String> {
    crate::template::check(template).map_err(|error| format!("{field} is not a valid template: {error}"))
}

fn notify(rest: Value) -> Result<Notify, String> {
    let raw: RawNotify = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let title = raw.title.unwrap_or_else(|| DEFAULT_NOTIFY_TITLE.to_owned());
    if title.trim().is_empty() {
        return Err("title is empty".into());
    }
    let body = raw.body.filter(|body| !body.trim().is_empty());
    checked("title", &title)?;
    if let Some(body) = &body {
        checked("body", body)?;
    }
    let level = match raw.level.as_deref() {
        None | Some("info") => NotifyLevel::Info,
        Some("needs") => NotifyLevel::Needs,
        Some("error") => NotifyLevel::Error,
        Some("success") => NotifyLevel::Success,
        Some(other) => return Err(format!("level {other:?} is info, needs, error or success")),
    };
    let cooldown = match raw.cooldown {
        None => DEFAULT_NOTIFY_COOLDOWN,
        Some(text) => parse_interval(&text).map_err(|e| e.replace("interval", "cooldown"))?,
    };
    if cooldown > MAX_NOTIFY_COOLDOWN {
        return Err("cooldown is between 0s and 24h".into());
    }
    Ok(Notify { title, body, level, cooldown })
}

fn chat(rest: Value) -> Result<Chat, String> {
    let raw: RawChat = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let workspace = raw.workspace.trim().to_owned();
    if workspace.is_empty() || workspace.contains('/') {
        return Err(format!("workspace {workspace:?} is a workspace's key: the last part of its id"));
    }
    if raw.prompt.trim().is_empty() {
        return Err("prompt is empty".into());
    }
    checked("prompt", &raw.prompt)?;
    let machine = start::machine(raw.machine)?;
    let max_live = start::max_live(raw.max_live, start::DEFAULT_CHAT_MAX_LIVE)?;
    Ok(Chat { workspace, machine, prompt: raw.prompt, max_live })
}

fn session(rest: Value) -> Result<SessionStart, String> {
    let raw: RawSession = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let remote = raw.remote.trim().to_owned();
    if remote.is_empty() {
        return Err("remote is empty".into());
    }
    checked("remote", &remote)?;
    let text = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
    let tags: Vec<String> = raw.tags.unwrap_or_default().into_iter().map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).collect();
    if let Some(tag) = tags.iter().find(|tag| tag.contains(',') || tag.chars().count() > 40) {
        return Err(format!("tag {tag:?} is at most 40 characters and has no comma"));
    }
    let (prompt, task) = (text(raw.prompt), text(raw.task).map(|task| task.trim().to_owned()));
    for (field, template) in [("prompt", &prompt), ("task", &task)] {
        if let Some(template) = template {
            checked(field, template)?;
        }
    }
    Ok(SessionStart {
        remote,
        machine: start::machine(raw.machine)?,
        agent: text(raw.agent).map(|agent| agent.trim().to_owned()),
        prompt,
        task,
        tags,
        max_live: start::max_live(raw.max_live, start::DEFAULT_SESSION_MAX_LIVE)?,
    })
}

fn task(rest: Value) -> Result<TaskStart, String> {
    let raw: RawTask = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    let text = |value: Option<String>| value.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let title = raw.title.trim().to_owned();
    if title.is_empty() {
        return Err("title is empty".into());
    }
    let (desc, repo, assignee) = (text(raw.desc), text(raw.repo), text(raw.assignee));
    for (field, template) in [("title", Some(&title)), ("desc", desc.as_ref()), ("repo", repo.as_ref()), ("assignee", assignee.as_ref())] {
        if let Some(template) = template {
            checked(field, template)?;
        }
    }
    let parent = text(raw.parent);
    if let Some(parent) = parent.as_deref().filter(|parent| parent.contains("{{") || parent.contains(char::is_whitespace)) {
        return Err(format!("parent {parent:?} is a task id, such as t-1a2b, not a template"));
    }
    let tags: Vec<String> = raw.tags.unwrap_or_default().into_iter().map(|tag| tag.trim().to_owned()).filter(|tag| !tag.is_empty()).collect();
    if let Some(tag) = tags.iter().find(|tag| tag.contains(',') || tag.contains("{{") || tag.chars().count() > 40) {
        return Err(format!("tag {tag:?} is at most 40 characters, has no comma and is not a template"));
    }
    Ok(TaskStart { title, desc, repo, parent, tags, assignee, machine: start::machine(raw.machine)? })
}

/// `90s`, `1m`, `2h` or `1d`.
pub fn parse_interval(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let count: u64 = digits.parse().map_err(|_| format!("interval {text:?} is a number and a unit: 90s, 1m, 2h or 1d"))?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("interval {text:?} is a number and a unit: 90s, 1m, 2h or 1d")),
    };
    count.checked_mul(seconds).map(Duration::from_secs).ok_or_else(|| format!("interval {text:?} is too long"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "name: Work\nnodes:\n  - id: my-prs\n    type: github\n    query: \"is:open is:pr author:@me\"\n    interval: 2m\n    limit: 30\n    pos: [80, 120]\n  - id: mine\n    type: deliver\n    inbox: in-3k9x0abq\nwires:\n  - { from: my-prs, to: mine }\n";

    #[test]
    fn a_task_node_reads_its_templates_and_refuses_a_templated_parent_or_tag() {
        let text = |node: &str| format!("name: T\nnodes:\n  - {{ id: src, type: cron, schedule: \"0 9 * * *\" }}\n{node}wires:\n  - {{ from: src, to: file }}\n");
        let full = "  - id: file\n    type: task\n    title: \"Fix {{title}}\"\n    desc: \"{{url}}\"\n    repo: \"{{repo}}\"\n    parent: box/t-1a2b\n    tags: [ci, ' ']\n    assignee: \"{{session}}\"\n    machine: box\n";
        let workflow = parse("t", &text(full)).unwrap();
        let NodeKind::Start(start) = &workflow.nodes[1].kind else { panic!("a start node") };
        assert_eq!((start.type_name(), start.max_live(), start.machine()), ("task", None, Some("box")));
        let Start::Task(task) = start else { panic!("a task node") };
        assert_eq!(
            task,
            &TaskStart {
                title: "Fix {{title}}".into(),
                desc: Some("{{url}}".into()),
                repo: Some("{{repo}}".into()),
                parent: Some("box/t-1a2b".into()),
                tags: vec!["ci".into()],
                assignee: Some("{{session}}".into()),
                machine: Some("box".into()),
            }
        );
        let bare = parse("t", &text("  - { id: file, type: task, title: \"{{title}}\" }\n")).unwrap();
        let NodeKind::Start(Start::Task(task)) = &bare.nodes[1].kind else { panic!("a task node") };
        assert_eq!(task.parent, None);
        for (node, word) in [
            ("  - { id: file, type: task, title: ' ' }\n", "title is empty"),
            ("  - { id: file, type: task, title: x, parent: \"{{epic}}\" }\n", "parent"),
            ("  - { id: file, type: task, title: x, tags: [\"{{repo}}\"] }\n", "tag"),
            ("  - { id: file, type: task, title: x, assigne: s }\n", "assigne"),
        ] {
            let error = parse("t", &text(node)).unwrap_err();
            assert!(error.contains(word), "{node}: {error}");
        }
    }

    #[test]
    fn a_workflow_reads_its_nodes_wires_and_defaults() {
        let workflow = parse("work", GOOD).unwrap();
        assert_eq!((workflow.id.as_str(), workflow.name.as_str()), ("work", "Work"));
        let NodeKind::Source(Source::Github(github)) = &workflow.nodes[0].kind else { panic!("a github node") };
        assert_eq!((github.limit, github.interval, github.account.as_deref()), (30, Duration::from_secs(120), None));
        assert_eq!(workflow.nodes[0].pos, Some([80.0, 120.0]));
        let NodeKind::Deliver(deliver) = &workflow.nodes[1].kind else { panic!("a deliver node") };
        assert_eq!(deliver.target(), (None, "in-3k9x0abq"));
        assert_eq!(workflow.deliveries_of("my-prs").len(), 1);

        let remote = parse("w", "nodes:\n  - {id: d, type: deliver, inbox: \"box/in-1\"}\n").unwrap();
        let NodeKind::Deliver(deliver) = &remote.nodes[0].kind else { panic!() };
        assert_eq!(deliver.target(), (Some("box"), "in-1"));
        assert_eq!(deliver.binding(), None);
        let bound = parse("w", "nodes:\n  - {id: d, type: deliver, inbox: $inbox.infra_prs}\n").unwrap();
        let NodeKind::Deliver(deliver) = &bound.nodes[0].kind else { panic!() };
        assert_eq!(deliver.binding(), Some("infra_prs"));
        for bad in ["a/b/c", "/x", "x/", " ", "$inbox.", "$inbox.Alerts", "$inbox.a-b"] {
            assert!(parse("w", &format!("nodes:\n  - {{id: d, type: deliver, inbox: \"{bad}\"}}\n")).unwrap_err().contains("inbox"), "{bad}");
        }

        let bare = parse("w", "nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: deliver, inbox: in-b}\nwires: [{from: a, to: b}]\n").unwrap();
        assert_eq!(bare.name, "w", "a workflow without a name takes its file's");
        let NodeKind::Source(Source::Github(github)) = &bare.nodes[0].kind else { panic!() };
        assert_eq!((github.limit, github.interval), (DEFAULT_LIMIT, DEFAULT_INTERVAL));
    }

    #[test]
    fn what_this_version_does_not_read_is_refused_with_the_place() {
        let cases = [
            ("nodes:\n  - {id: a, type: script}\n", "code"),
            ("nodes:\n  - {id: a, type: script, code: x, outputs: 0}\n", "outputs"),
            ("nodes:\n  - {id: a, type: script, code: x, outputs: 17}\n", "outputs"),
            ("nodes:\n  - {id: a, type: script, code: x, timeout: 10ms}\n", "timeout"),
            ("nodes:\n  - {id: a, type: script, code: x, timeout: 2m}\n", "timeout"),
            ("nodes:\n  - {id: a, type: script, code: x, timeout: soon}\n", "timeout"),
            ("nodes:\n  - {id: a, type: script, code: \" \"}\n", "empty"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: script, code: x}\nwires: [{from: b, to: a}]\n", "takes no input"),
            (
                "nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: script, code: x, outputs: 2}\n  - {id: c, type: deliver, inbox: in-t}\nwires: [{from: a, to: b}, {from: b, out: 2, to: c}]\n",
                "does not exist",
            ),
            ("nodes:\n  - {id: a, type: script, code: x}\n  - {id: b, type: script, code: x}\nwires: [{from: a, to: b}, {from: b, to: a}]\n", "cycle"),
            ("nodes:\n  - {id: a, type: script, code: x}\nwires: [{from: a, to: a}]\n", "cycle"),
            ("nodes:\n  - {id: a, type: github, query: x, extra: 1}\n", "extra"),
            ("nodes:\n  - {id: a, type: deliver, inbox: in-t, query: x}\n", "query"),
            ("nodes:\n  - {id: a, type: github}\n", "query"),
            ("nodes:\n  - {id: a, type: github, query: x, limit: 101}\n", "limit"),
            ("nodes:\n  - {id: a, type: github, query: x, limit: 0}\n", "limit"),
            ("nodes:\n  - {id: a, type: github, query: x, interval: 30s}\n", "interval"),
            ("nodes:\n  - {id: a, type: github, query: x, interval: soon}\n", "interval"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: a, type: deliver, inbox: in-t}\n", "two nodes"),
            ("nodes:\n  - {id: a/b, type: deliver, inbox: in-t}\n", "node id"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: deliver, inbox: in-t}\nwires: [{from: a, to: c}]\n", "no node \"c\""),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: deliver, inbox: in-t}\nwires: [{from: b, to: a}]\n", "no output"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: deliver, inbox: in-t}\nwires: [{from: a, out: 1, to: b}]\n", "does not exist"),
            ("nodes:\n  - {id: a, type: exec, timeout: 5s}\n", "command"),
            ("nodes:\n  - {id: a, type: exec, command: x}\n", "timeout"),
            ("nodes:\n  - {id: a, type: exec, command: \" \", timeout: 5s}\n", "command is empty"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 0s}\n", "timeout"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 121s}\n", "timeout"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 3m}\n", "timeout"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: soon}\n", "timeout"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, cwd: work}\n", "cwd"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, cwd: ~other/x}\n", "cwd"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, interval: 30s}\n", "interval"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, interval: soon}\n", "interval"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, env: {A: 1}}\n", "expected a string"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, env: [A]}\n", "invalid type"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, env: {\"A=B\": c}}\n", "env name"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, env: {\"\": c}}\n", "env name"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s, extra: 1}\n", "extra"),
            ("nodes:\n  - {id: a, type: exec, command: x, timeout: 5s}\n  - {id: b, type: script, code: x}\nwires: [{from: b, to: a}]\n", "exec node takes no input"),
            ("nodes: []\nextra: 1\n", "extra"),
            ("nodes: [", "line"),
        ];
        for (text, expect) in cases {
            let error = parse("w", text).unwrap_err();
            assert!(error.contains(expect), "{text:?} gave {error:?}, wanted {expect:?}");
        }
        assert!(parse("a/b", GOOD).is_err() && parse(".x", GOOD).is_err());
    }

    #[test]
    fn descriptions_on_the_workflow_and_every_node_type_are_read() {
        let text = "name: W\ndescription: |\n  # Title\n  Body\nnodes:\n  - { id: a, type: github, query: x, description: A }\n  - { id: b, type: exec, command: c, timeout: 5s, description: B }\n  - { id: c, type: script, code: return msg;, description: C }\n  - { id: d, type: deliver, inbox: in-1, description: D }\n  - { id: e, type: notify, description: E }\nwires: []\n";
        let parsed = parse("w", text).unwrap();
        assert_eq!(parsed.description.as_deref(), Some("# Title\nBody\n"));
        let nodes: Vec<_> = parsed.nodes.iter().map(|n| n.description.as_deref()).collect();
        assert_eq!(nodes, [Some("A"), Some("B"), Some("C"), Some("D"), Some("E")]);
        let plain = parse("w", "nodes: []\n").unwrap();
        assert_eq!(plain.description, None);
    }

    #[test]
    fn a_description_that_is_not_text_is_refused() {
        assert!(parse("w", "description: [a]\nnodes: []\n").is_err());
        assert!(parse("w", "description: 5\nnodes: []\n").is_err());
        let error = parse("w", "nodes:\n  - { id: a, type: deliver, inbox: in-1, description: 5 }\n").unwrap_err();
        assert!(error.contains("nodes[0]") && error.contains("description"), "{error}");
    }

    #[test]
    fn start_nodes_read_their_defaults_take_no_wire_out_and_refuse_bad_fields() {
        let workflow = parse("w", "nodes:\n  - {id: src, type: cron, schedule: \"@daily\"}\n  - {id: c, type: chat, workspace: home, prompt: go}\n  - {id: s, type: session, remote: \"git@github.com:{{repo}}.git\", tags: [\" a \", \"\"], task: \" \"}\nwires: [{from: src, to: c}, {from: src, to: s}]\n").unwrap();
        let starts: Vec<(&str, &str, usize)> = workflow.starts_of("src").into_iter().map(|(node, start)| (node.id.as_str(), start.type_name(), start.max_live().unwrap_or_default())).collect();
        assert_eq!(starts, [("c", "chat", 1), ("s", "session", 3)]);
        let NodeKind::Start(Start::Session(session)) = &workflow.nodes[2].kind else { panic!("a session node") };
        assert_eq!((session.tags.as_slice(), session.task.as_deref(), session.machine.as_deref()), (&["a".to_owned()][..], None, None));
        let plugin =
            parse("w", "nodes:\n  - {id: src, type: cron, schedule: \"@daily\"}\n  - {id: c, type: chat, workspace: \"orchestration:orchestration\", prompt: go}\nwires: [{from: src, to: c}]\n")
                .unwrap();
        let NodeKind::Start(Start::Chat(chat)) = &plugin.nodes[1].kind else { panic!("a chat node") };
        assert_eq!(chat.workspace, "orchestration:orchestration", "a plugin workspace's key names it");
        let out = parse("w", "nodes:\n  - {id: c, type: chat, workspace: home, prompt: go}\n  - {id: d, type: deliver, inbox: in-1}\nwires: [{from: c, to: d}]\n").unwrap_err();
        assert!(out.contains("a chat node has no output"), "{out}");
        for (text, wanted) in [
            ("{id: n, type: chat, workspace: box/workspace/home, prompt: go}", "workspace's key"),
            ("{id: n, type: chat, workspace: home, prompt: \" \"}", "prompt is empty"),
            ("{id: n, type: chat, workspace: home, prompt: go, max_live: 0}", "max_live is between 1 and 20"),
            ("{id: n, type: chat, workspace: home, prompt: go, machine: a/b}", "machine"),
            ("{id: n, type: session, remote: \" \"}", "remote is empty"),
            ("{id: n, type: session, remote: r, tags: [\"a,b\"]}", "no comma"),
            ("{id: n, type: session, remote: r, branch: main}", "branch"),
            ("{id: n, type: chat, workspace: home, prompt: \"{{ title\"}", "prompt is not a valid template"),
            ("{id: n, type: session, remote: \"{{repo}\"}", "remote is not a valid template"),
            ("{id: n, type: session, remote: r, task: \"{% if %}\"}", "task is not a valid template"),
        ] {
            let error = parse("w", &format!("nodes:\n  - {text}\n")).unwrap_err();
            assert!(error.contains("node \"n\"") && error.contains(wanted), "{text}: {error}");
        }
    }

    #[test]
    fn a_cron_node_reads_its_schedule_and_refuses_a_bad_one() {
        let workflow = parse("w", "nodes:\n  - {id: c, type: cron, schedule: \" 0 9 * * 1-5 \", missed: skip}\n  - {id: d, type: cron, schedule: \"@daily\"}\n").unwrap();
        let NodeKind::Source(source @ Source::Cron(cron)) = &workflow.nodes[0].kind else { panic!("a cron node") };
        assert_eq!((cron.schedule.as_str(), cron.missed), ("0 9 * * 1-5", Missed::Skip));
        assert_eq!((source.type_name(), source.key_scope("w/c"), source.answers_completely(), source.interval()), ("cron", "w/c".to_owned(), true, Duration::from_secs(60)));
        let NodeKind::Source(Source::Cron(daily)) = &workflow.nodes[1].kind else { panic!("a cron node") };
        assert_eq!(daily.missed, Missed::Run, "run is the default");
        let from_input = parse("w", "nodes:\n  - {id: c, type: cron, schedule: $inputs.when}\n").unwrap();
        let NodeKind::Source(Source::Cron(when)) = &from_input.nodes[0].kind else { panic!("a cron node") };
        assert_eq!((when.input(), when.cron.is_none()), (Some("when"), true), "the daemon fills in an input's schedule");
        for (text, wanted) in [
            ("{id: c, type: cron, schedule: $inputs.When}", "$inputs.<key>"),
            ("{id: c, type: cron, schedule: \"0 9 * *\"}", "expected exactly 5 fields"),
            ("{id: c, type: cron, schedule: \"0 9 * * *\", missed: later}", "missed \"later\" is run or skip"),
            ("{id: c, type: cron}", "schedule"),
            ("{id: c, type: cron, schedule: \"0 9 * * *\", interval: 1m}", "interval"),
        ] {
            let error = parse("w", &format!("nodes:\n  - {text}\n")).unwrap_err();
            assert!(error.contains("node \"c\"") && error.contains(wanted), "{text}: {error}");
        }
    }

    #[test]
    fn an_exec_node_reads_its_fields_and_defaults() {
        // Single quotes keep the backslashes of a Windows path literal.
        let absolute = format!("'{}'", std::env::temp_dir().display());
        let text = "nodes:\n  - id: e\n    type: exec\n    command: ./list.sh --all\n    timeout: 90s\n    cwd: ~/code\n    env: {A: b, C: d}\n    interval: 2m\n  - {id: d, type: exec, command: x, timeout: 500ms, cwd: ABSOLUTE}\n  - {id: m, type: deliver, inbox: in-m}\nwires: [{from: e, to: m}]\n";
        let workflow = parse("w", &text.replace("ABSOLUTE", &absolute)).unwrap();
        let NodeKind::Source(source @ Source::Exec(exec)) = &workflow.nodes[0].kind else { panic!("an exec node") };
        assert_eq!((exec.command.as_str(), exec.timeout, exec.cwd.as_deref(), exec.interval), ("./list.sh --all", Duration::from_secs(90), Some("~/code"), Duration::from_secs(120)));
        assert_eq!(exec.env, BTreeMap::from([("A".to_owned(), "b".to_owned()), ("C".to_owned(), "d".to_owned())]));
        assert_eq!((source.type_name(), source.key_scope("w/e"), source.answers_completely()), ("exec", "w/e".to_owned(), true));
        let NodeKind::Source(Source::Exec(defaults)) = &workflow.nodes[1].kind else { panic!() };
        assert_eq!((defaults.interval, defaults.env.len(), defaults.timeout), (DEFAULT_EXEC_INTERVAL, 0, Duration::from_millis(500)));
        let many: String = (0..=MAX_EXEC_ENV).map(|n| format!("V{n}: x, ")).collect();
        assert!(parse("w", &format!("nodes:\n  - {{id: a, type: exec, command: x, timeout: 5s, env: {{{many}}}}}\n")).unwrap_err().contains("at most 32"));
        let github = Source::Github(Github { query: "q".into(), limit: 1, interval: DEFAULT_INTERVAL, account: Some("ghe.example".into()) });
        assert_eq!((github.type_name(), github.key_scope("w/g"), github.answers_completely()), ("github", "ghe.example".to_owned(), false));
    }

    const ROUTED: &str = "nodes:\n  - {id: src, type: github, query: x}\n  - {id: split, type: script, outputs: 2, timeout: 500ms, code: \"return [msg, null];\"}\n  - {id: a, type: deliver, inbox: in-a}\n  - {id: b, type: deliver, inbox: in-b}\nwires:\n  - {from: src, to: split}\n  - {from: split, out: 0, to: a}\n  - {from: split, out: 1, to: b}\n";

    #[test]
    fn a_script_node_sits_between_a_source_and_inboxes() {
        let workflow = parse("w", ROUTED).unwrap();
        let NodeKind::Script(script) = &workflow.nodes[1].kind else { panic!("a script node") };
        assert_eq!((script.outputs, script.timeout, script.code.as_str()), (2, Duration::from_millis(500), "return [msg, null];"));
        assert_eq!(workflow.wires[2], Wire { from: "split".into(), out: 1, to: "b".into() });
        assert_eq!(workflow.deliveries_of("src").iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(workflow.topological_order().iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["src", "split", "a", "b"]);
        let defaults = parse("w", "nodes:\n  - {id: s, type: script, code: x}\n").unwrap();
        let NodeKind::Script(script) = &defaults.nodes[0].kind else { panic!() };
        assert_eq!((script.outputs, script.timeout), (1, DEFAULT_TIMEOUT));
    }

    #[test]
    fn intervals_read_a_number_and_a_unit() {
        assert_eq!(parse_interval("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_interval(" 2h "), Ok(Duration::from_secs(7200)));
        assert!(parse_interval("m").is_err() && parse_interval("5").is_err() && parse_interval("1w").is_err());
    }

    #[test]
    fn a_notify_node_reads_its_fields_and_defaults() {
        let good = parse("w", "nodes:\n  - {id: n, type: notify, title: \"{{repo}}\", body: \"#{{num}}\", level: needs, cooldown: 1h}\n").unwrap();
        let NodeKind::Notify(notify) = &good.nodes[0].kind else { panic!("a notify node") };
        assert_eq!((notify.title.as_str(), notify.body.as_deref(), notify.level, notify.cooldown), ("{{repo}}", Some("#{{num}}"), NotifyLevel::Needs, Duration::from_secs(3600)));
        let bare = parse("w", "nodes:\n  - {id: n, type: notify}\n").unwrap();
        let NodeKind::Notify(notify) = &bare.nodes[0].kind else { panic!() };
        assert_eq!((notify.title.as_str(), notify.body.as_deref(), notify.level, notify.cooldown), ("{{ title or id }}", None, NotifyLevel::Info, Duration::from_secs(300)));
        let zero = parse("w", "nodes:\n  - {id: n, type: notify, cooldown: 0s}\n").unwrap();
        let NodeKind::Notify(notify) = &zero.nodes[0].kind else { panic!() };
        assert!(notify.cooldown.is_zero());
        assert!(parse("w", "nodes:\n  - {id: n, type: notify, cooldown: 24h}\n").is_ok());
        for (name, level) in [("error", NotifyLevel::Error), ("success", NotifyLevel::Success)] {
            let parsed = parse("w", &format!("nodes:\n  - {{id: n, type: notify, level: {name}}}\n")).unwrap();
            let NodeKind::Notify(notify) = &parsed.nodes[0].kind else { panic!() };
            assert_eq!(notify.level, level, "{name}");
        }
    }

    #[test]
    fn a_notify_node_refuses_bad_fields_and_an_output_wire() {
        for (field, expect) in [
            ("level: loud", "level"),
            ("cooldown: 25h", "cooldown"),
            ("cooldown: 2d", "cooldown"),
            ("cooldown: soon", "cooldown"),
            ("title: \" \"", "title"),
            ("title: \"{{x}\"", "title is not a valid template"),
            ("body: \"{{x\"", "body is not a valid template"),
            ("color: red", "color"),
        ] {
            let error = parse("w", &format!("nodes:\n  - {{id: n, type: notify, {field}}}\n")).unwrap_err();
            assert!(error.contains(expect), "{field}: {error}");
        }
        let wired = "nodes:\n  - {id: n, type: notify}\n  - {id: d, type: deliver, inbox: in-1}\nwires:\n  - {from: n, to: d}\n";
        assert!(parse("w", wired).unwrap_err().contains("a notify node has no output"));
    }

    #[test]
    fn a_workflow_id_is_a_stem_or_one_plugin_and_a_stem() {
        for good in ["wf-1a2b", "sweep.v2", "lab:sweep", "team_x:a-b"] {
            assert!(valid_id(good), "{good}");
        }
        for bad in ["", ".hidden", "lab:", ":sweep", "a:b:c", "lab/sweep", "lab:.x"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_notify_node_sits_beside_a_deliver_node_on_one_port() {
        let text = "nodes:\n  - {id: s, type: exec, command: x, timeout: 5s}\n  - {id: d, type: deliver, inbox: in-1}\n  - {id: n, type: notify}\nwires:\n  - {from: s, to: d}\n  - {from: s, to: n}\n";
        let workflow = parse("w", text).unwrap();
        assert_eq!(workflow.deliveries_of("s").len(), 1);
        assert_eq!(workflow.notifies_of("s").iter().map(|(node, _)| node.id.as_str()).collect::<Vec<_>>(), ["n"]);
    }
}
