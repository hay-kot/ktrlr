//! A workflow as structured data for the graph editor, and back to the YAML layout of the workflow file.
//!
//! The editor sends and reads JSON and never writes YAML, so the file format stays here. A graph is
//! `{name, nodes: [{id, type, pos, fields}], wires: [{from, out, to}]}`. `put` turns a graph into text and the text goes through
//! `workflow::parse` like any file, so a graph is checked by the same code as a file.

use serde_json::{Map, Value, json};

use crate::workflow::{
    self, DEFAULT_EXEC_INTERVAL, DEFAULT_INTERVAL, DEFAULT_LIMIT, DEFAULT_TIMEOUT, NodeKind,
    Workflow,
};

struct Field {
    name: &'static str,
    kind: &'static str,
    required: bool,
    default: Option<Value>,
}

struct NodeType {
    name: &'static str,
    kind: &'static str,
    inputs: usize,
    /// For a script, the default: the node's `outputs` field decides.
    outputs: usize,
    fields: Vec<Field>,
}

fn field(name: &'static str, kind: &'static str, required: bool, default: Option<Value>) -> Field {
    Field { name, kind, required, default }
}

/// The node types, with their fields in the order a workflow file writes them. The field names are those the parser reads
/// (`deny_unknown_fields` makes a test of that exact), and the defaults are the parser's constants.
fn catalog() -> Vec<NodeType> {
    vec![
        NodeType {
            name: "github",
            kind: "source",
            inputs: 0,
            outputs: 1,
            fields: vec![
                field("query", "string", true, None),
                field("limit", "number", false, Some(json!(DEFAULT_LIMIT))),
                field("interval", "duration", false, Some(json!(format!("{}s", DEFAULT_INTERVAL.as_secs())))),
                field("account", "string", false, None),
            ],
        },
        NodeType {
            name: "exec",
            kind: "source",
            inputs: 0,
            outputs: 1,
            fields: vec![
                field("command", "string", true, None),
                field("timeout", "duration", true, None),
                field("cwd", "string", false, None),
                field("env", "map", false, None),
                field("interval", "duration", false, Some(json!(format!("{}m", DEFAULT_EXEC_INTERVAL.as_secs() / 60)))),
            ],
        },
        NodeType {
            name: "script",
            kind: "script",
            inputs: 1,
            outputs: 1,
            fields: vec![
                field("code", "code", true, None),
                field("outputs", "number", false, Some(json!(1))),
                field(
                    "timeout",
                    "duration",
                    false,
                    Some(json!(format!("{}s", DEFAULT_TIMEOUT.as_secs()))),
                ),
            ],
        },
        NodeType {
            name: "deliver",
            kind: "deliver",
            inputs: 1,
            outputs: 0,
            fields: vec![field("inbox", "string", true, None)],
        },
        NodeType { name: "inbox", kind: "inbox", inputs: 1, outputs: 0, fields: vec![field("title", "string", true, None), field("folder", "string", false, None)] },
    ]
}

/// The node catalog the editor's palette shows: `[{type, kind, inputs, outputs, fields: [{name, kind, required, default, options?}]}]`.
/// `kind` of a node is `source`, `script` or `deliver`. A field's `kind` is `string`, `text`, `number`, `duration`, `code`, `map` (an object of text values) or `enum`.
/// `default` is null when the field has none. `outputs` of a script is its default: the node's `outputs` field sets it.
pub fn node_types() -> Value {
    Value::Array(
        catalog()
            .into_iter()
            .map(|node| {
                let fields: Vec<Value> = node.fields.iter().map(|f| json!({"name": f.name, "kind": f.kind, "required": f.required, "default": f.default})).collect();
                json!({"type": node.name, "kind": node.kind, "inputs": node.inputs, "outputs": node.outputs, "fields": fields})
            })
            .collect(),
    )
}

/// The ports of every node of a workflow: `{<node id>: {inputs, outputs}}`.
pub fn ports(workflow: &Workflow) -> Value {
    let mut ports = Map::new();
    for node in &workflow.nodes {
        let (inputs, outputs) = match &node.kind {
            NodeKind::Source(_) => (0, 1),
            NodeKind::Script(script) => (1, script.outputs),
            NodeKind::Deliver(_) => (1, 0),
        };
        ports.insert(node.id.clone(), json!({"inputs": inputs, "outputs": outputs}));
    }
    Value::Object(ports)
}

/// The graph of a workflow text that parses. `fields` holds every key of the node as written, but `id`, `type` and `pos`.
pub fn from_text(id: &str, text: &str) -> Result<Value, String> {
    workflow::parse(id, text)?;
    let raw: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let name = raw.get("name").and_then(serde_yaml::Value::as_str).map_or(Value::Null, |name| json!(name));
    let mut nodes = Vec::new();
    for node in raw.get("nodes").and_then(serde_yaml::Value::as_sequence).into_iter().flatten() {
        let Some(Value::Object(mut fields)) = serde_json::to_value(node).ok() else { continue };
        let node_id = fields.remove("id").unwrap_or(Value::Null);
        let kind = fields.remove("type").unwrap_or(Value::Null);
        let pos = fields.remove("pos").unwrap_or(Value::Null);
        nodes.push(json!({"id": node_id, "type": kind, "pos": pos, "fields": fields}));
    }
    let wires: Vec<Value> = raw
        .get("wires")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .map(|wire| json!({"from": wire.get("from"), "out": wire.get("out").and_then(serde_yaml::Value::as_u64).unwrap_or(0), "to": wire.get("to")}))
        .collect();
    Ok(json!({"name": name, "nodes": nodes, "wires": wires}))
}

/// The YAML of a graph: `name`, then the nodes in the given order (`id`, `type`, the fields in the order of their definition, `pos`
/// inline), a script's `code` as a `|` block, then the wires as flow mappings. Only the shape is checked here; `workflow::parse` checks
/// the rest when the caller reads the text back.
pub fn to_text(graph: &Value) -> Result<String, String> {
    let graph = graph.as_object().ok_or("graph is an object: {name, nodes, wires}")?;
    if let Some(unknown) = graph.keys().find(|key| !matches!(key.as_str(), "name" | "nodes" | "wires")) {
        return Err(format!("graph has no {unknown:?}: it is {{name, nodes, wires}}"));
    }
    let mut out = String::new();
    match graph.get("name") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => out.push_str(&format!("name: {}\n", scalar(name))),
        Some(_) => return Err("graph.name is text".into()),
    }
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or("graph.nodes is a list")?;
    out.push_str(if nodes.is_empty() {
        "nodes: []\n"
    } else {
        "nodes:\n"
    });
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

fn write_node(out: &mut String, node: &Value) -> Result<(), String> {
    let node = node.as_object().ok_or("a node is {id, type, pos, fields}")?;
    if let Some(unknown) = node.keys().find(|key| !matches!(key.as_str(), "id" | "type" | "pos" | "fields")) {
        return Err(format!("a node has no {unknown:?}: it is {{id, type, pos, fields}}"));
    }
    let id = node.get("id").and_then(Value::as_str).ok_or("a node needs an id")?;
    let kind = node.get("type").and_then(Value::as_str).ok_or_else(|| format!("node {id:?} needs a type"))?;
    let fields = match node.get("fields") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(fields)) => fields.clone(),
        Some(_) => return Err(format!("node {id:?}: fields is an object")),
    };
    out.push_str(&format!("  - id: {}\n    type: {}\n", scalar(id), scalar(kind)));
    let known: Vec<&'static str> = catalog().into_iter().find(|t| t.name == kind).map(|t| t.fields.iter().map(|f| f.name).collect()).unwrap_or_default();
    let mut order: Vec<&str> = known.clone();
    order.extend(fields.keys().map(String::as_str).filter(|key| !known.contains(key)));
    for key in order {
        let Some(value) = fields.get(key).filter(|value| !value.is_null()) else { continue };
        let is_code = catalog().iter().any(|t| t.name == kind && t.fields.iter().any(|f| f.name == key && f.kind == "code"));
        match value {
            Value::String(code) if is_code && block_safe(code) => {
                out.push_str(&format!("    {key}: {}\n", if code.ends_with('\n') { "|" } else { "|-" }));
                for line in code.strip_suffix('\n').unwrap_or(code).split('\n') {
                    if line.is_empty() {
                        out.push('\n');
                    } else {
                        out.push_str(&format!("      {line}\n"));
                    }
                }
            }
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

/// Whether a workflow text has comments a rewrite from a graph would lose: a `#` that starts a comment, outside the body of a block scalar
/// and outside quotes. A line it cannot tell apart counts as a comment, so the answer errs towards warning.
pub fn has_comments(text: &str) -> bool {
    let mut block: Option<usize> = None;
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        if let Some(parent) = block {
            if line.trim().is_empty() || indent > parent {
                continue;
            }
            block = None;
        }
        if line.trim_start().starts_with('#') {
            return true;
        }
        let (mut single, mut double) = (false, false);
        let mut previous = ' ';
        for c in line.chars() {
            match c {
                '\'' if !double => single = !single,
                '"' if !single && previous != '\\' => double = !double,
                '#' if !single && !double && previous.is_whitespace() => return true,
                _ => {}
            }
            previous = c;
        }
        let trimmed = line.trim_end();
        if trimmed.ends_with(['|', '>']) || trimmed.ends_with("|-") || trimmed.ends_with("|+") || trimmed.ends_with(">-") {
            block = Some(indent);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::{MAX_LIMIT, MAX_OUTPUTS};

    const SHEET: &str = "name: Work\nnodes:\n  - id: prs\n    type: github\n    query: \"is:open is:pr\"\n    limit: 30\n    interval: 2m\n    pos: [80, 120]\n  - id: split\n    type: script\n    code: |\n      if (msg.draft) return null;\n\n      return [msg, null];\n    outputs: 2\n    timeout: 500ms\n  - id: mine\n    type: deliver\n    inbox: in-3k9x0abq\nwires:\n  - { from: prs, to: split }\n  - { from: split, out: 1, to: mine }\n";

    #[test]
    fn a_workflow_text_is_a_graph_and_the_graph_writes_the_same_text_back() {
        let graph = from_text("work", SHEET).unwrap();
        assert_eq!(graph["name"], "Work");
        assert_eq!(graph["nodes"][0], json!({"id": "prs", "type": "github", "pos": [80, 120], "fields": {"query": "is:open is:pr", "limit": 30, "interval": "2m"}}));
        assert_eq!(graph["nodes"][1]["pos"], Value::Null);
        assert_eq!(graph["wires"][1], json!({"from": "split", "out": 1, "to": "mine"}));
        let text = to_text(&graph).unwrap();
        assert_eq!(text, SHEET);
        assert_eq!(from_text("work", &text).unwrap(), graph, "{text}");
        assert_eq!(
            workflow::parse("work", &text).unwrap(),
            workflow::parse("work", SHEET).unwrap()
        );
        assert_eq!(
            to_text(&from_text("work", &text).unwrap()).unwrap(),
            text,
            "the layout is stable"
        );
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
        assert_eq!(
            workflow::parse("w", &written).unwrap(),
            workflow::parse("w", text).unwrap()
        );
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
            (
                json!({"nodes": [{"id": "a", "type": "deliver", "pos": [1]}]}),
                "pos",
            ),
            (
                json!({"nodes": [{"id": "a", "type": "deliver", "color": "red"}]}),
                "color",
            ),
            (
                json!({"nodes": [], "wires": [{"from": "a"}]}),
                "wires[0].to",
            ),
            (
                json!({"nodes": [], "wires": [{"from": "a", "to": "b", "out": -1}]}),
                "out",
            ),
        ] {
            let error = to_text(&graph).unwrap_err();
            assert!(error.contains(expect), "{graph} gave {error:?}");
        }
        let unknown_field = to_text(&json!({"nodes": [{"id": "a", "type": "deliver", "fields": {"inbox": "in-t", "color": "red"}}]})).unwrap();
        assert!(
            workflow::parse("w", &unknown_field)
                .unwrap_err()
                .contains("color"),
            "an unknown field is the parser's to refuse"
        );
    }

    #[test]
    fn the_catalog_names_what_the_parser_reads() {
        for node in catalog() {
            let mut every = String::new();
            for f in &node.fields {
                let value = match (node.name, f.name) {
                    (_, "query" | "inbox" | "account" | "command") => json!("x"),
                    (_, "cwd") => json!("/tmp"),
                    (_, "env") => json!({"A": "b"}),
                    (_, "code") => json!("return msg;"),
                    ("github", "limit") => json!(MAX_LIMIT),
                    ("script", "outputs") => json!(MAX_OUTPUTS),
                    (_, "interval") => json!("5m"),
                    (_, "timeout") => json!("1s"),
                    other => panic!("a field the test does not know: {other:?}"),
                };
                every.push_str(&format!("    {}: {}\n", f.name, value));
            }
            parse_one(&format!("nodes:\n  - id: a\n    type: {}\n{every}", node.name)).unwrap_or_else(|e| panic!("{}: {e}", node.name));
            let extra = format!("nodes:\n  - id: a\n    type: {}\n{every}    not_a_field: 1\n", node.name);
            assert!(parse_one(&extra).unwrap_err().contains("not_a_field"), "{} reads a field the catalog does not list", node.name);
            for required in node.fields.iter().filter(|f| f.required) {
                let without: String = every.lines().filter(|line| !line.trim_start().starts_with(&format!("{}:", required.name))).map(|l| format!("{l}\n")).collect();
                assert!(parse_one(&format!("nodes:\n  - id: a\n    type: {}\n{without}", node.name)).is_err(), "{} {} is required", node.name, required.name);
            }
            for optional in node.fields.iter().filter(|f| !f.required) {
                let without: String = every.lines().filter(|line| !line.trim_start().starts_with(&format!("{}:", optional.name))).map(|l| format!("{l}\n")).collect();
                parse_one(&format!("nodes:\n  - id: a\n    type: {}\n{without}", node.name)).unwrap_or_else(|e| panic!("{} {} is optional: {e}", node.name, optional.name));
            }
        }
        let types = node_types();
        assert_eq!(
            types
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["github", "exec", "script", "deliver"]
        );
        assert_eq!(
            types[0]["fields"][1],
            json!({"name": "limit", "kind": "number", "required": false, "default": 50})
        );
        assert_eq!(types[0]["fields"][2]["default"], "60s");
        assert_eq!(types[1]["fields"][4], json!({"name": "interval", "kind": "duration", "required": false, "default": "5m"}));
        assert_eq!(types[2]["fields"][2]["default"], "5s");
    }

    fn parse_one(text: &str) -> Result<Workflow, String> {
        workflow::parse("w", text)
    }

    #[test]
    fn ports_follow_the_node_kind_and_the_scripts_outputs() {
        let workflow = workflow::parse("work", SHEET).unwrap();
        assert_eq!(
            ports(&workflow),
            json!({"prs": {"inputs": 0, "outputs": 1}, "split": {"inputs": 1, "outputs": 2}, "mine": {"inputs": 1, "outputs": 0}})
        );
    }

    #[test]
    fn comments_are_told_from_hashes_in_text() {
        assert!(has_comments("# top\nnodes: []\n"));
        assert!(has_comments("nodes: [] # trailing\n"));
        assert!(!has_comments(SHEET));
        assert!(!has_comments("nodes:\n  - id: a\n    type: github\n    query: \"label:#x\"\n"));
        assert!(!has_comments("nodes:\n  - id: a\n    type: script\n    code: |\n      // # not a comment\n      return msg;\n"));
        assert!(has_comments("nodes:\n  - id: a\n    type: script\n    code: |\n      return msg;\n    # after the block\n"));
    }
}
