//! A workflow as structured data for views, and back to the YAML layout of the workflow file.
//!
//! A graph is `{name, description, nodes: [{id, type, description, pos, fields}], wires: [{from, out, to}]}`. The file is the source
//! of truth and people edit it as text: `from_text` is for viewing, and `to_text` writes the files the daemon makes itself (a new
//! workflow, a migrated one).

use serde_json::{Map, Value, json};

use crate::start::Start;
use crate::workflow::{self, NodeKind, Source, Workflow};

/// The keys of a node type in the order a workflow file writes them. `to_text` uses it, so a written file reads the same way every time.
fn field_order(kind: &str) -> &'static [&'static str] {
    match kind {
        "github" => &["query", "limit", "interval", "account"],
        "exec" => &["command", "timeout", "cwd", "env", "interval"],
        "cron" => &["schedule", "missed"],
        "script" => &["code", "outputs", "timeout"],
        "deliver" => &["inbox"],
        "notify" => &["title", "body", "level", "cooldown"],
        "chat" => &["workspace", "machine", "prompt", "max_live"],
        "session" => &["remote", "machine", "agent", "prompt", "task", "tags", "max_live"],
        "task" => &["title", "desc", "repo", "parent", "tags", "assignee", "machine"],
        _ => &[],
    }
}

/// The ports of every node of a workflow: `{<node id>: {inputs, outputs}}`.
pub fn ports(workflow: &Workflow) -> Value {
    let mut ports = Map::new();
    for node in &workflow.nodes {
        let (inputs, outputs) = match &node.kind {
            NodeKind::Source(_) => (0, 1),
            NodeKind::Script(script) => (1, script.outputs),
            NodeKind::Deliver(_) | NodeKind::Notify(_) | NodeKind::Start(_) => (1, 0),
        };
        ports.insert(node.id.clone(), json!({"inputs": inputs, "outputs": outputs}));
    }
    Value::Object(ports)
}

/// How each node of a workflow is drawn on a card: `{<node id>: {icon, label, summary}}`. `icon` is one of `pull-request`, `terminal`,
/// `clock`, `code`, `inbox`, `bell`, `chat` or `play`, so a view draws a node without knowing its type.
pub fn cards(workflow: &Workflow) -> Value {
    let mut cards = Map::new();
    for node in &workflow.nodes {
        let (icon, label, summary) = card(&node.kind);
        cards.insert(node.id.clone(), json!({"icon": icon, "label": label, "summary": summary}));
    }
    Value::Object(cards)
}

fn card(kind: &NodeKind) -> (&'static str, &'static str, String) {
    let summary = match kind {
        NodeKind::Source(Source::Github(github)) => format!("{} \u{b7} {}", github.query, short_duration(github.interval)),
        NodeKind::Source(Source::Exec(exec)) => format!("{} \u{b7} {}", exec.command, short_duration(exec.interval)),
        NodeKind::Source(Source::Cron(cron)) => cron.schedule.clone(),
        NodeKind::Script(script) => {
            let lines = script.code.lines().filter(|line| !line.trim().is_empty()).count();
            let outputs = if script.outputs == 1 { "1 output".to_owned() } else { format!("{} outputs", script.outputs) };
            format!("{outputs} \u{b7} {lines} {}", if lines == 1 { "line" } else { "lines" })
        }
        NodeKind::Deliver(deliver) => deliver.inbox.clone(),
        NodeKind::Notify(notify) => notify.title.clone(),
        NodeKind::Start(Start::Chat(chat)) => on_machine(&chat.workspace, chat.machine.as_deref()),
        NodeKind::Start(Start::Session(session)) => {
            let what = match &session.agent {
                Some(agent) => format!("{agent} \u{b7} {}", session.remote),
                None => session.remote.clone(),
            };
            on_machine(&what, session.machine.as_deref())
        }
        NodeKind::Start(Start::Task(task)) => {
            let what = match &task.parent {
                Some(parent) => format!("{} \u{b7} under {parent}", task.title),
                None => task.title.clone(),
            };
            on_machine(&what, task.machine.as_deref())
        }
    };
    let info = node_type(type_name(kind)).expect("every node kind is in NODE_TYPES");
    (info.icon, info.label, summary)
}

fn type_name(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Source(source) => source.type_name(),
        NodeKind::Script(_) => "script",
        NodeKind::Deliver(_) => "deliver",
        NodeKind::Notify(_) => "notify",
        NodeKind::Start(Start::Chat(_)) => "chat",
        NodeKind::Start(Start::Session(_)) => "session",
        NodeKind::Start(Start::Task(_)) => "task",
    }
}

/// A node type as a palette lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeType {
    /// The `type` a workflow file writes.
    pub name: &'static str,
    pub label: &'static str,
    /// The card's icon name (see `cards`).
    pub icon: &'static str,
    /// `Sources`, `Logic`, `Deliver` or `Start work`, in that order.
    pub group: &'static str,
    /// What the node does, in one sentence.
    pub about: &'static str,
    pub inputs: usize,
}

/// Every node type this version reads, grouped as a palette shows them.
pub const NODE_TYPES: &[NodeType] = &[
    NodeType { name: "github", label: "GitHub search", icon: "pull-request", group: "Sources", about: "Polls a GitHub search.", inputs: 0 },
    NodeType { name: "exec", label: "Command", icon: "terminal", group: "Sources", about: "Runs a command and reads JSON items from it.", inputs: 0 },
    NodeType { name: "cron", label: "Schedule", icon: "clock", group: "Sources", about: "Sends one message each time a cron schedule comes due.", inputs: 0 },
    NodeType { name: "script", label: "Script", icon: "code", group: "Logic", about: "Runs JavaScript over each message to drop, change or route it.", inputs: 1 },
    NodeType { name: "deliver", label: "Inbox", icon: "inbox", group: "Deliver", about: "Puts each message into an inbox.", inputs: 1 },
    NodeType { name: "notify", label: "Notification", icon: "bell", group: "Deliver", about: "Raises a notification for each new item.", inputs: 1 },
    NodeType { name: "chat", label: "Chat", icon: "chat", group: "Start work", about: "Starts an unattended chat in a workspace.", inputs: 1 },
    NodeType { name: "session", label: "Session", icon: "play", group: "Start work", about: "Clones a repo and starts a code session.", inputs: 1 },
    NodeType { name: "task", label: "Create task", icon: "list-plus", group: "Start work", about: "Files a task for each new item, for agents to pick up.", inputs: 1 },
];

pub fn node_type(name: &str) -> Option<&'static NodeType> {
    NODE_TYPES.iter().find(|t| t.name == name)
}

/// The fields a new node of `name` starts with: the least that passes the checks, so a node dropped on a canvas runs, or says
/// what is missing on its card. `inbox` is the inbox a new deliver node names.
pub fn default_fields(name: &str, inbox: &str) -> Map<String, Value> {
    let fields = match name {
        "github" => json!({"query": "is:open is:pr author:@me", "interval": "5m"}),
        "exec" => json!({"command": "echo '[]'", "timeout": "30s", "interval": "5m"}),
        "cron" => json!({"schedule": "0 9 * * 1-5"}),
        "script" => json!({"code": "return msg;\n"}),
        "deliver" => json!({"inbox": inbox}),
        "notify" => json!({"title": crate::workflow::DEFAULT_NOTIFY_TITLE}),
        "chat" => json!({"workspace": "personal", "prompt": "{{ title }}"}),
        "session" => json!({"remote": "git@github.com:{{ repo }}.git", "prompt": "{{ title }}"}),
        "task" => json!({"title": "{{ title }}", "repo": "{{ repo }}"}),
        _ => json!({}),
    };
    fields.as_object().cloned().unwrap_or_default()
}

/// One change to a workflow's graph (`workflow.change`).
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// A new node. `id` defaults to `<type>-<n>`, the first free one; `fields` default to `default_fields`.
    AddNode {
        kind: String,
        id: Option<String>,
        pos: Option<[f64; 2]>,
        fields: Option<Map<String, Value>>,
        description: Option<String>,
    },
    /// A node and every wire to or from it.
    RemoveNode {
        id: String,
    },
    AddWire {
        from: String,
        out: u32,
        to: String,
    },
    RemoveWire {
        from: String,
        out: u32,
        to: String,
    },
    MoveNode {
        id: String,
        pos: [f64; 2],
    },
}

/// What one change did.
#[derive(Debug, Default, PartialEq)]
pub struct Applied {
    /// The id of the node an `add_node` made.
    pub added: Option<String>,
    /// The changes that take it back, in order. A removed node comes back with its fields, place, description and wires.
    pub undo: Vec<Change>,
    /// What the change left behind that a person should know, such as another node whose settings name a removed node.
    pub warnings: Vec<String>,
}

/// Applies `change` to a graph as `from_text` answers it. `inbox` is what a new deliver node names. The caller checks the whole
/// workflow after: this only refuses what it can tell from the graph.
pub fn apply(graph: &mut Value, change: &Change, inbox: &str) -> Result<Applied, String> {
    let nodes = graph["nodes"].as_array().cloned().unwrap_or_default();
    let find = |id: &str| nodes.iter().find(|n| n["id"] == id).cloned();
    let outputs_of = |node: &Value| -> usize {
        match node_type(node["type"].as_str().unwrap_or_default()) {
            Some(t) if t.group == "Sources" => 1,
            Some(t) if t.name == "script" => node["fields"]["outputs"].as_u64().map_or(1, |n| n as usize),
            _ => 0,
        }
    };
    let wire_eq = |wire: &Value, from: &str, out: u32, to: &str| wire["from"] == from && wire["to"] == to && wire["out"].as_u64().unwrap_or(0) == u64::from(out);
    if !graph["wires"].is_array() {
        graph["wires"] = json!([]);
    }
    match change {
        Change::AddNode { kind, id, pos, fields, description } => {
            if node_type(kind).is_none() {
                return Err(format!("{kind:?} is not a node type: {}", NODE_TYPES.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")));
            }
            let id = match id {
                Some(id) if find(id).is_some() => return Err(format!("node {id:?} exists")),
                Some(id) => id.clone(),
                None => (1..).map(|n| format!("{kind}-{n}")).find(|id| find(id).is_none()).expect("a free id"),
            };
            let fields = fields.clone().unwrap_or_else(|| default_fields(kind, inbox));
            let node = json!({"id": id, "type": kind, "description": description, "pos": pos.map(|p| json!([p[0].round(), p[1].round()])), "fields": fields});
            graph["nodes"].as_array_mut().ok_or("graph.nodes is a list")?.push(node);
            Ok(Applied { added: Some(id.clone()), undo: vec![Change::RemoveNode { id }], warnings: Vec::new() })
        }
        Change::RemoveNode { id } => {
            let node = find(id).ok_or_else(|| format!("no node {id:?}"))?;
            graph["nodes"].as_array_mut().ok_or("graph.nodes is a list")?.retain(|n| n["id"] != id.as_str());
            let wires = graph["wires"].as_array_mut().expect("wires is a list");
            let (gone, kept): (Vec<Value>, Vec<Value>) = wires.drain(..).partition(|w| w["from"] == id.as_str() || w["to"] == id.as_str());
            *wires = kept;
            let mut undo = vec![Change::AddNode {
                kind: node["type"].as_str().unwrap_or_default().to_owned(),
                id: Some(id.clone()),
                pos: serde_json::from_value(node["pos"].clone()).ok(),
                fields: node["fields"].as_object().cloned(),
                description: node["description"].as_str().map(str::to_owned),
            }];
            undo.extend(gone.iter().map(|w| Change::AddWire {
                from: w["from"].as_str().unwrap_or_default().to_owned(),
                out: w["out"].as_u64().unwrap_or(0) as u32,
                to: w["to"].as_str().unwrap_or_default().to_owned(),
            }));
            let warnings = nodes.iter().filter(|n| n["id"] != id.as_str()).flat_map(|n| mentions_of(n, id)).collect();
            Ok(Applied { added: None, undo, warnings })
        }
        Change::AddWire { from, out, to } => {
            let source = find(from).ok_or_else(|| format!("no node {from:?}"))?;
            let target = find(to).ok_or_else(|| format!("no node {to:?}"))?;
            let outputs = outputs_of(&source);
            if *out as usize >= outputs {
                return Err(if outputs == 0 { format!("node {from:?} has no output") } else { format!("node {from:?} has outputs 0 to {}", outputs - 1) });
            }
            if node_type(target["type"].as_str().unwrap_or_default()).is_none_or(|t| t.inputs == 0) {
                return Err(format!("node {to:?} takes no input"));
            }
            if from == to {
                return Err("a wire joins two nodes".into());
            }
            let wires = graph["wires"].as_array_mut().expect("wires is a list");
            if wires.iter().any(|w| wire_eq(w, from, *out, to)) {
                return Err(format!("{from} already wires to {to}"));
            }
            wires.push(if *out == 0 { json!({"from": from, "to": to}) } else { json!({"from": from, "out": out, "to": to}) });
            Ok(Applied { undo: vec![Change::RemoveWire { from: from.clone(), out: *out, to: to.clone() }], ..Applied::default() })
        }
        Change::RemoveWire { from, out, to } => {
            let wires = graph["wires"].as_array_mut().expect("wires is a list");
            let before = wires.len();
            wires.retain(|w| !wire_eq(w, from, *out, to));
            if wires.len() == before {
                return Err(format!("no wire from {from} (output {out}) to {to}"));
            }
            Ok(Applied { undo: vec![Change::AddWire { from: from.clone(), out: *out, to: to.clone() }], ..Applied::default() })
        }
        Change::MoveNode { id, pos } => {
            let node = graph["nodes"].as_array_mut().ok_or("graph.nodes is a list")?.iter_mut().find(|n| n["id"] == id.as_str()).ok_or_else(|| format!("no node {id:?}"))?;
            let before: Option<[f64; 2]> = serde_json::from_value(node["pos"].clone()).ok();
            node["pos"] = json!([pos[0].round(), pos[1].round()]);
            // A node with no place had the automatic layout's, which no change can ask for again.
            let undo = before.map(|pos| Change::MoveNode { id: id.clone(), pos }).into_iter().collect();
            Ok(Applied { undo, ..Applied::default() })
        }
    }
}

/// A warning for each setting of `node` that names `id` as a whole word: a script that checks `msg.from === "prs"`, say. Only
/// wires are removed with a node, so such a setting keeps naming a node that is gone.
fn mentions_of(node: &Value, id: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (key, value) in node["fields"].as_object().into_iter().flatten() {
        let mut texts = Vec::new();
        collect_text(value, &mut texts);
        if texts.iter().any(|text| names(text, id)) {
            found.push(format!("node {:?} names {id:?} in {key}", node["id"].as_str().unwrap_or_default()));
        }
    }
    found
}

fn collect_text<'a>(value: &'a Value, into: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => into.push(text),
        Value::Array(items) => items.iter().for_each(|item| collect_text(item, into)),
        Value::Object(map) => map.values().for_each(|item| collect_text(item, into)),
        _ => {}
    }
}

/// Whether `text` has `id` with no node-id character on either side.
fn names(text: &str, id: &str) -> bool {
    let id_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    text.match_indices(id).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + id.len()..].chars().next();
        !before.is_some_and(id_char) && !after.is_some_and(id_char)
    })
}

fn on_machine(what: &str, machine: Option<&str>) -> String {
    match machine {
        Some(machine) => format!("{what} on {machine}"),
        None => what.to_owned(),
    }
}

/// `90s`, `5m`, `2h`, `1d`: the largest unit that divides the duration, so a poll interval reads as it was written.
pub(crate) fn short_duration(duration: std::time::Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0 => format!("{}ms", duration.as_millis()),
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3_600 == 0 => format!("{}h", s / 3_600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// The graph of a workflow text that parses. `fields` holds every key of the node as written, but `id`, `type`, `description` and `pos`.
/// A `description` is Markdown and is null when the file has none.
pub fn from_text(id: &str, text: &str) -> Result<Value, String> {
    workflow::parse(id, text)?;
    let raw: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let name = raw.get("name").and_then(serde_yaml::Value::as_str).map_or(Value::Null, |name| json!(name));
    let description = raw.get("description").and_then(serde_yaml::Value::as_str).map_or(Value::Null, |text| json!(text));
    let mut nodes = Vec::new();
    for node in raw.get("nodes").and_then(serde_yaml::Value::as_sequence).into_iter().flatten() {
        let Some(Value::Object(mut fields)) = serde_json::to_value(node).ok() else { continue };
        let node_id = fields.remove("id").unwrap_or(Value::Null);
        let kind = fields.remove("type").unwrap_or(Value::Null);
        let description = fields.remove("description").unwrap_or(Value::Null);
        let pos = fields.remove("pos").unwrap_or(Value::Null);
        nodes.push(json!({"id": node_id, "type": kind, "description": description, "pos": pos, "fields": fields}));
    }
    let wires: Vec<Value> = raw
        .get("wires")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .map(|wire| json!({"from": wire.get("from"), "out": wire.get("out").and_then(serde_yaml::Value::as_u64).unwrap_or(0), "to": wire.get("to")}))
        .collect();
    Ok(json!({"name": name, "description": description, "nodes": nodes, "wires": wires}))
}

/// The YAML of a graph: `name`, `description`, then the nodes in the given order (`id`, `type`, `description`, the fields in the order of their definition, `pos`
/// inline), a script's `code` and any other text over several lines as a `|` block, then the wires as flow mappings. Only the shape is checked here; `workflow::parse` checks
/// the rest when the caller reads the text back.
pub fn to_text(graph: &Value) -> Result<String, String> {
    let graph = graph.as_object().ok_or("graph is an object: {name, nodes, wires}")?;
    if let Some(unknown) = graph.keys().find(|key| !matches!(key.as_str(), "name" | "description" | "nodes" | "wires")) {
        return Err(format!("graph has no {unknown:?}: it is {{name, description, nodes, wires}}"));
    }
    let mut out = String::new();
    match graph.get("name") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => out.push_str(&format!("name: {}\n", scalar(name))),
        Some(_) => return Err("graph.name is text".into()),
    }
    write_description(&mut out, "", graph.get("description")).map_err(|e| format!("graph.{e}"))?;
    let nodes = graph.get("nodes").and_then(Value::as_array).ok_or("graph.nodes is a list")?;
    out.push_str(if nodes.is_empty() { "nodes: []\n" } else { "nodes:\n" });
    for (index, node) in nodes.iter().enumerate() {
        write_node(&mut out, node).map_err(|e| format!("nodes[{index}]: {e}"))?;
    }
    let wires = match graph.get("wires") {
        None | Some(Value::Null) => &Vec::new(),
        Some(wires) => wires.as_array().ok_or("graph.wires is a list")?,
    };
    if !wires.is_empty() {
        out.push_str("wires:\n");
    }
    for (index, wire) in wires.iter().enumerate() {
        let wire = wire.as_object().ok_or_else(|| format!("wires[{index}] is {{from, out, to}}"))?;
        if let Some(unknown) = wire.keys().find(|key| !matches!(key.as_str(), "from" | "out" | "to")) {
            return Err(format!("wires[{index}] has no {unknown:?}: it is {{from, out, to}}"));
        }
        let end = |key: &str| wire.get(key).and_then(Value::as_str).map(scalar).ok_or_else(|| format!("wires[{index}].{key} is a node id"));
        let (from, to) = (end("from")?, end("to")?);
        match wire.get("out") {
            None | Some(Value::Null) => out.push_str(&format!("  - {{ from: {from}, to: {to} }}\n")),
            Some(port) => match port.as_u64() {
                Some(0) => out.push_str(&format!("  - {{ from: {from}, to: {to} }}\n")),
                Some(port) => out.push_str(&format!("  - {{ from: {from}, out: {port}, to: {to} }}\n")),
                None => return Err(format!("wires[{index}].out is a whole number")),
            },
        }
    }
    Ok(out)
}

/// A description at `indent` (a number of spaces): a `|` block for text with lines, a scalar for one line.
fn write_description(out: &mut String, indent: &str, value: Option<&Value>) -> Result<(), String> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(text)) if text.is_empty() => Ok(()),
        Some(Value::String(text)) if text.contains('\n') && block_safe(text) => {
            write_block(out, indent, "description", text);
            Ok(())
        }
        Some(Value::String(text)) => {
            out.push_str(&format!("{indent}description: {}\n", scalar(text)));
            Ok(())
        }
        Some(_) => Err("description is text".into()),
    }
}

/// `key` at `indent` with `text` as a `|` block: `|-` when the text has no final newline.
fn write_block(out: &mut String, indent: &str, key: &str, text: &str) {
    out.push_str(&format!("{indent}{key}: {}\n", if text.ends_with('\n') { "|" } else { "|-" }));
    for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str(&format!("{indent}  {line}\n"));
        }
    }
}

fn write_node(out: &mut String, node: &Value) -> Result<(), String> {
    let node = node.as_object().ok_or("a node is {id, type, description, pos, fields}")?;
    if let Some(unknown) = node.keys().find(|key| !matches!(key.as_str(), "id" | "type" | "description" | "pos" | "fields")) {
        return Err(format!("a node has no {unknown:?}: it is {{id, type, description, pos, fields}}"));
    }
    let id = node.get("id").and_then(Value::as_str).ok_or("a node needs an id")?;
    let kind = node.get("type").and_then(Value::as_str).ok_or_else(|| format!("node {id:?} needs a type"))?;
    let fields = match node.get("fields") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(fields)) => fields.clone(),
        Some(_) => return Err(format!("node {id:?}: fields is an object")),
    };
    out.push_str(&format!("  - id: {}\n    type: {}\n", scalar(id), scalar(kind)));
    write_description(out, "    ", node.get("description")).map_err(|e| format!("node {id:?}: {e}"))?;
    let known = field_order(kind);
    let mut order: Vec<&str> = known.to_vec();
    order.extend(fields.keys().map(String::as_str).filter(|key| !known.contains(key)));
    for key in order {
        let Some(value) = fields.get(key).filter(|value| !value.is_null()) else { continue };
        let is_code = kind == "script" && key == "code";
        match value {
            Value::String(text) if (is_code || text.contains('\n')) && block_safe(text) => write_block(out, "    ", key, text),
            Value::String(text) => out.push_str(&format!("    {key}: {}\n", scalar(text))),
            other => out.push_str(&format!("    {key}: {other}\n")),
        }
    }
    match node.get("pos") {
        None | Some(Value::Null) => {}
        Some(Value::Array(pos)) if pos.len() == 2 && pos.iter().all(Value::is_number) => out.push_str(&format!("    pos: [{}, {}]\n", number(&pos[0]), number(&pos[1]))),
        Some(_) => return Err(format!("node {id:?}: pos is [x, y]")),
    }
    Ok(())
}

/// A number as a person writes it: `80`, not `80.0`.
fn number(value: &Value) -> String {
    match value.as_f64() {
        Some(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", n as i64),
        _ => value.to_string(),
    }
}

/// Whether `code` reads back unchanged from a `|` (or `|-`) block: no first-line indent that YAML would take for the block's
/// indent, no lines of only spaces, no carriage returns or other control characters, and at most one newline at the end.
fn block_safe(code: &str) -> bool {
    let body = code.strip_suffix('\n').unwrap_or(code);
    !body.is_empty()
        && !body.ends_with('\n')
        && !body.starts_with(' ')
        && !body.starts_with('\n')
        && !body.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
        && body.split('\n').all(|line| line.is_empty() || !line.trim().is_empty())
}

/// `text` with its top-level `name:` set to `title`, and every other byte kept. Without a `name:` line, one goes before the first line
/// that is not a leading comment, blank line or `---`. It works on text that fails the workflow checks, so a broken file can be
/// renamed; only the name has to read back as `title`.
pub fn rename_text(text: &str, title: &str) -> Result<String, String> {
    let title = title.trim();
    if title.contains(['\n', '\r']) {
        return Err("a title is one line".to_owned());
    }
    let scalar = serde_yaml::to_string(title).map_err(|e| e.to_string())?;
    let scalar = scalar.trim_end_matches('\n');
    let name_line = format!("name: {scalar}");
    let reads_back = |text: &str| serde_yaml::from_str::<serde_yaml::Value>(text).ok().and_then(|doc| doc.get("name").and_then(serde_yaml::Value::as_str).map(|name| name == title));
    if reads_back(&name_line) != Some(true) {
        return Err(format!("the title {title:?} does not read back as the same text"));
    }

    let mut offset = 0;
    let mut insert_at = None;
    let mut replace: Option<(usize, usize)> = None;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        if let Some(rest) = content.strip_prefix("name:").filter(|rest| rest.is_empty() || rest.starts_with([' ', '\t'])) {
            let value_start = offset + "name:".len() + (rest.len() - rest.trim_start().len());
            let value = &content["name:".len() + (rest.len() - rest.trim_start().len())..];
            let length = value_length(value).ok_or("the name: line is not one line of text this can rewrite")?;
            replace = Some((value_start, value_start + length));
            break;
        }
        if insert_at.is_none() && !(content.trim().is_empty() || content.starts_with('#') || content == "---") {
            insert_at = Some(offset);
        }
        offset += line.len();
    }

    let renamed = match replace {
        Some((start, end)) => {
            let (before, after) = (&text[..start], &text[end..]);
            let lead = if before.ends_with(':') { " " } else { "" };
            let trail = if after.starts_with('#') { " " } else { "" };
            format!("{before}{lead}{scalar}{trail}{after}")
        }
        None => {
            let at = insert_at.unwrap_or(text.len());
            let separator = if at == text.len() && !text.is_empty() && !text.ends_with('\n') { "\n" } else { "" };
            format!("{}{separator}{name_line}\n{}", &text[..at], &text[at..])
        }
    };
    if reads_back(&renamed).is_some_and(|ok| !ok) {
        return Err(format!("the title {title:?} does not read back from the renamed file"));
    }
    Ok(renamed)
}

/// The length of the value at the start of `value`, up to a trailing comment or the end of the line. `None` for a block scalar, a
/// quoted value that does not close on the line and anything else that spans lines.
fn value_length(value: &str) -> Option<usize> {
    let trimmed_end = value.trim_end().len();
    match value.chars().next() {
        None => Some(0),
        Some('#') => Some(0),
        Some('|' | '>') => None,
        Some(quote @ ('"' | '\'')) => {
            let mut chars = value.char_indices().skip(1).peekable();
            while let Some((index, c)) = chars.next() {
                match c {
                    '\\' if quote == '"' => {
                        chars.next();
                    }
                    '\'' if quote == '\'' && matches!(chars.peek(), Some((_, '\''))) => {
                        chars.next();
                    }
                    c if c == quote => return Some(index + 1),
                    _ => {}
                }
            }
            None
        }
        Some(_) => {
            let comment = value.match_indices('#').find(|(index, _)| value[..*index].ends_with([' ', '\t'])).map(|(index, _)| index);
            Some(comment.map_or(trimmed_end, |index| value[..index].trim_end().len()))
        }
    }
}

/// A YAML scalar for text: plain when that reads back as the same text, a JSON string (which is a YAML double-quoted scalar) when not.
fn scalar(text: &str) -> String {
    const WORDS: [&str; 11] = ["true", "false", "null", "yes", "no", "on", "off", "y", "n", "~", ""];
    let plain = text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
        && !text.ends_with(' ')
        && text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && text.parse::<f64>().is_err()
        && !WORDS.contains(&text.to_ascii_lowercase().as_str());
    if plain { text.to_owned() } else { serde_json::to_string(text).expect("a string is JSON") }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKFLOW: &str = "name: Work\nnodes:\n  - id: prs\n    type: github\n    query: \"is:open is:pr\"\n    limit: 30\n    interval: 2m\n    pos: [80, 120]\n  - id: split\n    type: script\n    code: |\n      if (msg.draft) return null;\n\n      return [msg, null];\n    outputs: 2\n    timeout: 500ms\n  - id: mine\n    type: deliver\n    inbox: in-3k9x0abq\nwires:\n  - { from: prs, to: split }\n  - { from: split, out: 1, to: mine }\n";

    #[test]
    fn rename_text_changes_only_the_name_value() {
        let text = "# keep me\nname: Work  # trailing\nnodes: []\n# tail\n";
        assert_eq!(rename_text(text, "  New  ").unwrap(), "# keep me\nname: New  # trailing\nnodes: []\n# tail\n");
        assert_eq!(rename_text("name: 'Old'\nwires: []", "N").unwrap(), "name: N\nwires: []");
        assert_eq!(rename_text("name: \"a \\\" b\" # c\n", "N").unwrap(), "name: N # c\n");
        assert_eq!(rename_text("name:\nnodes: []\n", "N").unwrap(), "name: N\nnodes: []\n");
        assert_eq!(rename_text("name: # c\n", "N").unwrap(), "name: N # c\n");
        assert_eq!(rename_text("name: Work\r\nnodes: []\r\n", "N").unwrap(), "name: N\r\nnodes: []\r\n");
    }

    #[test]
    fn rename_text_quotes_a_title_that_needs_it_and_reads_it_back() {
        for title in ["a: b", "#x", "yes", "123", "- dash", "naïve \u{1F600} 名前", "it's \"q\""] {
            let renamed = rename_text("name: Old\nnodes: []\n", title).unwrap();
            let doc: serde_yaml::Value = serde_yaml::from_str(&renamed).unwrap();
            assert_eq!(doc["name"].as_str(), Some(title), "{renamed}");
            assert!(renamed.ends_with("\nnodes: []\n"));
        }
        assert!(rename_text("name: Old\n", "a\nb").is_err());
    }

    #[test]
    fn rename_text_adds_a_name_after_the_leading_comments() {
        assert_eq!(rename_text("# top\n\n# more\nnodes: []\n", "N").unwrap(), "# top\n\n# more\nname: N\nnodes: []\n");
        assert_eq!(rename_text("---\nnodes: []\n", "N").unwrap(), "---\nname: N\nnodes: []\n");
        assert_eq!(rename_text("", "N").unwrap(), "name: N\n");
        assert_eq!(rename_text("# only", "N").unwrap(), "# only\nname: N\n");
    }

    #[test]
    fn rename_text_leaves_an_indented_name_alone() {
        let text = "nodes:\n  - id: a\n    name: inner\n    type: github\n";
        assert_eq!(rename_text(text, "N").unwrap(), format!("name: N\n{text}"));
    }

    #[test]
    fn rename_text_works_on_a_file_that_fails_the_workflow_checks() {
        let text = "name: Broken\nnodes:\n  - id: a\n    type: nope\n";
        assert_eq!(rename_text(text, "Fixed").unwrap(), "name: Fixed\nnodes:\n  - id: a\n    type: nope\n");
    }

    #[test]
    fn a_workflow_text_is_a_graph_and_the_graph_writes_the_same_text_back() {
        let graph = from_text("work", WORKFLOW).unwrap();
        assert_eq!(graph["name"], "Work");
        assert_eq!(graph["nodes"][0], json!({"id": "prs", "type": "github", "description": null, "pos": [80, 120], "fields": {"query": "is:open is:pr", "limit": 30, "interval": "2m"}}));
        assert_eq!(graph["nodes"][1]["pos"], Value::Null);
        assert_eq!(graph["wires"][1], json!({"from": "split", "out": 1, "to": "mine"}));
        let text = to_text(&graph).unwrap();
        assert_eq!(text, WORKFLOW);
        assert_eq!(from_text("work", &text).unwrap(), graph, "{text}");
        assert_eq!(workflow::parse("work", &text).unwrap(), workflow::parse("work", WORKFLOW).unwrap());
        assert_eq!(to_text(&from_text("work", &text).unwrap()).unwrap(), text, "the layout is stable");
    }

    #[test]
    fn descriptions_ride_beside_the_fields_and_write_back() {
        let text = "name: W\ndescription: |\n  # Title\n\n  Body\nnodes:\n  - id: a\n    type: deliver\n    description: One line.\n    inbox: in-1\n  - id: b\n    type: notify\n    description: |-\n      two\n      lines\n";
        let graph = from_text("w", text).unwrap();
        assert_eq!(graph["description"], "# Title\n\nBody\n");
        assert_eq!(graph["nodes"][0]["description"], "One line.");
        assert_eq!(graph["nodes"][0]["fields"], json!({"inbox": "in-1"}));
        assert_eq!(graph["nodes"][1]["description"], "two\nlines");
        let written = to_text(&graph).unwrap();
        assert_eq!(from_text("w", &written).unwrap(), graph, "{written}");
        assert!(written.contains("description: |\n  # Title\n\n  Body\n"), "{written}");
        assert!(written.contains("    description: |-\n      two\n      lines\n"), "{written}");
    }

    #[test]
    fn rename_text_keeps_a_description() {
        let text = "description: |\n  name: not this\n  more\nnodes: []\n";
        let renamed = rename_text(text, "N").unwrap();
        assert_eq!(renamed, format!("name: N\n{text}"));
        let doc: serde_yaml::Value = serde_yaml::from_str(&renamed).unwrap();
        assert_eq!(doc["description"].as_str(), Some("name: not this\nmore\n"));
        let named = "name: Old\ndescription: D\nnodes: []\n";
        assert_eq!(rename_text(named, "N").unwrap(), "name: N\ndescription: D\nnodes: []\n");
    }

    #[test]
    fn a_graph_without_nodes_writes_a_list_that_reads_back() {
        let text = to_text(&json!({"name": "Empty", "nodes": []})).unwrap();
        assert_eq!(text, "name: Empty\nnodes: []\n");
        assert_eq!(from_text("w", &text).unwrap()["nodes"], json!([]));
    }

    #[test]
    fn an_exec_node_with_an_env_map_writes_and_reads_back() {
        let text = "nodes:\n  - id: e\n    type: exec\n    command: \"./list.sh --all\"\n    timeout: 30s\n    cwd: \"~/code\"\n    env: {\"A\":\"b\",\"C\":\"d e\"}\n    interval: 2m\n";
        let graph = from_text("w", text).unwrap();
        assert_eq!(graph["nodes"][0]["fields"]["env"], json!({"A": "b", "C": "d e"}));
        let written = to_text(&graph).unwrap();
        assert_eq!(from_text("w", &written).unwrap(), graph, "{written}");
        assert_eq!(workflow::parse("w", &written).unwrap(), workflow::parse("w", text).unwrap());
    }

    #[test]
    fn code_that_a_block_cannot_hold_is_quoted_and_still_reads_back() {
        for code in ["  indented first line", "a\n   \nb", "tab\tinside", "one\n\n", "no newline", "x\r\ny", "return [msg];\n"] {
            let graph = json!({"nodes": [{"id": "s", "type": "script", "fields": {"code": code}}]});
            let text = to_text(&graph).unwrap();
            let back = from_text("w", &text).unwrap();
            assert_eq!(back["nodes"][0]["fields"]["code"], code, "{text}");
        }
    }

    #[test]
    fn a_graph_of_the_wrong_shape_is_refused_with_the_place() {
        for (graph, expect) in [
            (json!([]), "object"),
            (json!({"nodes": [], "extra": 1}), "extra"),
            (json!({"nodes": [{"type": "deliver"}]}), "id"),
            (json!({"nodes": [{"id": "a"}]}), "type"),
            (json!({"nodes": [{"id": "a", "type": "deliver", "pos": [1]}]}), "pos"),
            (json!({"nodes": [{"id": "a", "type": "deliver", "color": "red"}]}), "color"),
            (json!({"nodes": [], "wires": [{"from": "a"}]}), "wires[0].to"),
            (json!({"nodes": [], "wires": [{"from": "a", "to": "b", "out": -1}]}), "out"),
        ] {
            let error = to_text(&graph).unwrap_err();
            assert!(error.contains(expect), "{graph} gave {error:?}");
        }
        let unknown_field = to_text(&json!({"nodes": [{"id": "a", "type": "deliver", "fields": {"inbox": "in-t", "color": "red"}}]})).unwrap();
        assert!(workflow::parse("w", &unknown_field).unwrap_err().contains("color"), "an unknown field is the parser's to refuse");
    }

    #[test]
    fn the_field_order_names_what_the_parser_reads() {
        for (kind, example) in [
            ("github", "query: x\n    limit: 100\n    interval: 5m\n    account: h"),
            ("exec", "command: x\n    timeout: 1s\n    cwd: ~/tmp\n    env: {A: b}\n    interval: 5m"),
            ("cron", "schedule: \"0 9 * * *\"\n    missed: skip"),
            ("script", "code: return msg;\n    outputs: 2\n    timeout: 1s"),
            ("deliver", "inbox: in-1"),
            ("notify", "title: t\n    body: b\n    level: needs\n    cooldown: 1h"),
            ("chat", "workspace: homelab\n    machine: box\n    prompt: p\n    max_live: 2"),
            ("session", "remote: r\n    machine: box\n    agent: claude\n    prompt: p\n    task: t-1\n    tags: [a]\n    max_live: 2"),
        ] {
            let text = format!("nodes:\n  - id: a\n    type: {kind}\n    {example}\n");
            parse_one(&text).unwrap_or_else(|e| panic!("{kind}: {e}"));
            let keys: Vec<&str> = example.lines().map(|line| line.trim().split(':').next().unwrap()).collect();
            assert_eq!(keys, field_order(kind), "{kind} lists the keys the parser reads, in file order");
        }
    }

    fn parse_one(text: &str) -> Result<Workflow, String> {
        workflow::parse("w", text)
    }

    #[test]
    fn ports_follow_the_node_kind_and_the_scripts_outputs() {
        let workflow = workflow::parse("work", WORKFLOW).unwrap();
        assert_eq!(ports(&workflow), json!({"prs": {"inputs": 0, "outputs": 1}, "split": {"inputs": 1, "outputs": 2}, "mine": {"inputs": 1, "outputs": 0}}));
    }

    #[test]
    fn each_node_gets_an_icon_a_label_and_a_summary_of_its_settings() {
        let workflow = workflow::parse("work", WORKFLOW).unwrap();
        let drawn = cards(&workflow);
        assert_eq!(drawn["prs"], json!({"icon": "pull-request", "label": "GitHub search", "summary": "is:open is:pr \u{b7} 2m"}));
        assert_eq!(drawn["split"], json!({"icon": "code", "label": "Script", "summary": "2 outputs \u{b7} 2 lines"}), "blank lines do not count");
        assert_eq!(drawn["mine"]["icon"], "inbox");

        let more = "nodes:\n  - id: builds\n    type: exec\n    command: ./list.sh\n    timeout: 30s\n    interval: 90s\n  - id: morning\n    type: cron\n    schedule: \"0 9 * * 1-5\"\n  - id: ping\n    type: notify\n    title: \"{{ title }}\"\nwires:\n  - from: builds\n    to: ping\n  - from: morning\n    to: ping\n";
        let drawn = cards(&workflow::parse("more", more).unwrap());
        assert_eq!(drawn["builds"]["summary"], "./list.sh \u{b7} 90s");
        assert_eq!((drawn["morning"]["icon"].as_str(), drawn["morning"]["summary"].as_str()), (Some("clock"), Some("0 9 * * 1-5")));
        assert_eq!((drawn["ping"]["icon"].as_str(), drawn["ping"]["summary"].as_str()), (Some("bell"), Some("{{ title }}")));
    }
    fn graph_of(text: &str) -> Value {
        from_text("work", text).unwrap()
    }

    /// The graph's text after the changes, checked as a workflow.
    fn changed(changes: &[Change]) -> (String, Vec<Option<String>>) {
        let mut graph = graph_of(WORKFLOW);
        let added = changes.iter().map(|c| apply(&mut graph, c, "in-new").unwrap().added).collect();
        let text = to_text(&graph).unwrap();
        workflow::parse("work", &text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        (text, added)
    }

    #[test]
    fn a_new_node_gets_a_free_id_its_type_defaults_and_its_place() {
        let add = |kind: &str| Change::AddNode { kind: kind.into(), id: None, pos: Some([240.4, 96.0]), fields: None, description: None };
        let (text, added) = changed(&[add("deliver"), add("deliver"), add("script")]);
        assert_eq!(added, [Some("deliver-1".into()), Some("deliver-2".into()), Some("script-1".into())]);
        assert!(text.contains("  - id: deliver-2\n    type: deliver\n    inbox: in-new\n    pos: [240, 96]\n"), "{text}");
        assert!(text.contains("  - id: script-1\n    type: script\n    code: |\n      return msg;\n"), "{text}");
    }

    #[test]
    fn every_node_type_starts_with_fields_that_pass_the_checks() {
        for t in NODE_TYPES {
            let mut graph = json!({"name": "New", "nodes": [], "wires": []});
            apply(&mut graph, &Change::AddNode { kind: t.name.into(), id: None, pos: None, fields: None, description: None }, "in-new").unwrap();
            let text = to_text(&graph).unwrap();
            workflow::parse("new", &text).unwrap_or_else(|e| panic!("{}: {e}\n{text}", t.name));
            assert_eq!(cards(&workflow::parse("new", &text).unwrap())[format!("{}-1", t.name)]["icon"], t.icon);
        }
    }

    #[test]
    fn wires_join_an_output_to_an_input_once_and_go_with_their_node() {
        let wire = |from: &str, out: u32, to: &str| Change::AddWire { from: from.into(), out, to: to.into() };
        let add = Change::AddNode { kind: "notify".into(), id: Some("ping".into()), pos: None, fields: None, description: None };
        let (text, _) = changed(&[add.clone(), wire("split", 1, "ping")]);
        assert!(text.contains("  - { from: split, out: 1, to: ping }\n"), "{text}");

        let mut graph = graph_of(WORKFLOW);
        apply(&mut graph, &add, "in-new").unwrap();
        for (change, error) in [
            (wire("split", 2, "ping"), "node \"split\" has outputs 0 to 1"),
            (wire("mine", 0, "ping"), "node \"mine\" has no output"),
            (wire("split", 0, "prs"), "node \"prs\" takes no input"),
            (wire("prs", 0, "split"), "prs already wires to split"),
            (wire("prs", 0, "ghost"), "no node \"ghost\""),
        ] {
            assert_eq!(apply(&mut graph, &change, "in-new").unwrap_err(), error);
        }
        apply(&mut graph, &wire("split", 1, "ping"), "in-new").unwrap();
        apply(&mut graph, &Change::RemoveNode { id: "ping".into() }, "in-new").unwrap();
        assert!(graph["wires"].as_array().unwrap().iter().all(|w| w["to"] != "ping"), "a node's wires go with it");
        apply(&mut graph, &Change::RemoveWire { from: "prs".into(), out: 0, to: "split".into() }, "in-new").unwrap();
        assert!(apply(&mut graph, &Change::RemoveWire { from: "prs".into(), out: 0, to: "split".into() }, "in-new").is_err());
    }

    #[test]
    fn undo_brings_a_removed_node_back_with_its_settings_and_wires_and_a_removed_wire_back() {
        let mut graph = graph_of(WORKFLOW);
        let before = to_text(&graph).unwrap();
        let undo_all = |graph: &mut Value, undo: Vec<Change>| {
            for change in undo {
                apply(graph, &change, "in-new").unwrap();
            }
        };
        let removed = apply(&mut graph, &Change::RemoveNode { id: "split".into() }, "in-new").unwrap();
        assert!(graph["wires"].as_array().unwrap().iter().all(|w| w["from"] != "split" && w["to"] != "split"));
        assert!(matches!(&removed.undo[0], Change::AddNode { id: Some(id), fields: Some(_), .. } if id == "split"), "{:?}", removed.undo);
        undo_all(&mut graph, removed.undo);
        let restored = workflow::parse("work", &to_text(&graph).unwrap()).unwrap();
        let original = workflow::parse("work", &before).unwrap();
        assert_eq!(restored.node("split"), original.node("split"), "the node comes back as it was");
        let sorted = |w: &workflow::Workflow| {
            let mut wires = w.wires.clone();
            wires.sort_by(|a, b| (&a.from, a.out, &a.to).cmp(&(&b.from, b.out, &b.to)));
            wires
        };
        assert_eq!(sorted(&restored), sorted(&original), "and so do its wires");

        let wire = Change::RemoveWire { from: "prs".into(), out: 0, to: "split".into() };
        let removed = apply(&mut graph, &wire, "in-new").unwrap();
        assert_eq!(removed.undo, [Change::AddWire { from: "prs".into(), out: 0, to: "split".into() }]);
        let added = apply(&mut graph, &Change::AddNode { kind: "notify".into(), id: None, pos: None, fields: None, description: None }, "in-new").unwrap();
        assert_eq!(added.undo, [Change::RemoveNode { id: "notify-1".into() }]);
        apply(&mut graph, &Change::RemoveNode { id: "notify-1".into() }, "in-new").unwrap();
        let again = apply(&mut graph, &Change::AddNode { kind: "notify".into(), id: None, pos: None, fields: None, description: None }, "in-new").unwrap();
        assert_eq!(again.added.as_deref(), Some("notify-1"), "a removed node's id is free again");
    }

    #[test]
    fn removing_a_node_that_another_node_names_in_its_settings_warns() {
        let mut graph = graph_of(WORKFLOW);
        let code = json!({"code": "if (msg.via === 'mine') return msg;\nreturn null;\n"}).as_object().cloned();
        apply(&mut graph, &Change::AddNode { kind: "script".into(), id: Some("check".into()), pos: None, fields: code, description: None }, "in-new").unwrap();
        let removed = apply(&mut graph, &Change::RemoveNode { id: "mine".into() }, "in-new").unwrap();
        assert_eq!(removed.warnings, ["node \"check\" names \"mine\" in code"]);
        assert!(!names("my-mine-2", "mine") && names("x(mine)", "mine") && !names("minefield", "mine"));
    }

    #[test]
    fn a_change_round_trips_the_rest_of_the_file_and_keeps_scripts_as_blocks() {
        let (text, _) = changed(&[Change::MoveNode { id: "split".into(), pos: [300.0, 48.0] }]);
        let before = workflow::parse("work", WORKFLOW).unwrap();
        let after = workflow::parse("work", &text).unwrap();
        assert_eq!(after.wires, before.wires);
        assert_eq!(after.nodes.len(), before.nodes.len());
        assert_eq!(after.node("split").unwrap().pos, Some([300.0, 48.0]));
        assert!(text.contains("    code: |\n      if (msg.draft) return null;\n\n      return [msg, null];\n"), "{text}");
        assert_eq!(to_text(&graph_of(&text)).unwrap(), text, "a second write changes nothing");
    }

    #[test]
    fn text_over_several_lines_is_a_block_in_any_field() {
        let mut graph = json!({"name": "New", "nodes": [], "wires": []});
        let fields = json!({"workspace": "personal", "prompt": "Look at {{ title }}.\nThen fix it.\n"}).as_object().cloned();
        apply(&mut graph, &Change::AddNode { kind: "chat".into(), id: None, pos: None, fields, description: None }, "").unwrap();
        let text = to_text(&graph).unwrap();
        assert!(text.contains("    prompt: |\n      Look at {{ title }}.\n      Then fix it.\n"), "{text}");
    }
}
