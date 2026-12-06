//! An inbox workflow as the flow view reads it: the `workflow.get` answer cut down to what the
//! canvas draws. The daemon owns the shapes (`WorkflowGetOut` in `ktrlr-ops`).

use serde_json::{Map, Value};

use super::geometry::{NodeShape, Point};

/// What a node does in the workflow. It picks the tint of the node's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Source,
    Script,
    Deliver,
}

impl Kind {
    fn parse(kind: &str) -> Option<Kind> {
        match kind {
            "source" => Some(Kind::Source),
            "script" => Some(Kind::Script),
            "deliver" => Some(Kind::Deliver),
            _ => None,
        }
    }

    /// The theme token of the node's left edge and ports.
    pub fn token(self) -> &'static str {
        match self {
            Kind::Source => "info",
            Kind::Script => "accent",
            Kind::Deliver => "git_added",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub node_type: String,
    pub kind: Kind,
    pub shape: NodeShape,
    /// The fields as the file wrote them: defaults are not filled in.
    pub fields: Map<String, Value>,
}

/// How a field is typed into the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// One line of text. Durations (`30s`) are text too: the daemon reads them.
    Text,
    Number,
    /// A script's source: several lines, monospace.
    Code,
    /// An object of text values (an exec node's `env`), typed as one line of JSON.
    Map,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldSpec {
    pub name: String,
    pub kind: FieldKind,
    pub required: bool,
    pub default: Option<Value>,
}

/// One entry of the daemon's node catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeType {
    pub name: String,
    pub fields: Vec<FieldSpec>,
}

/// A wire between two nodes, by their index in `Graph::nodes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wire {
    pub from: usize,
    pub out: usize,
    pub to: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub wires: Vec<Wire>,
    pub types: Vec<NodeType>,
}

impl Graph {
    /// The catalog's fields of a node's type, in the catalog's order.
    pub fn field_specs(&self, node: usize) -> &[FieldSpec] {
        let Some(node) = self.nodes.get(node) else { return &[] };
        self.types.iter().find(|t| t.name == node.node_type).map_or(&[], |t| t.fields.as_slice())
    }

    /// Each node's top-left corner: its saved place, else the automatic layout's.
    pub fn places(&self) -> Vec<Point> {
        let shapes: Vec<NodeShape> = self.nodes.iter().map(|n| n.shape.clone()).collect();
        let wires: Vec<(usize, usize)> = self.wires.iter().map(|w| (w.from, w.to)).collect();
        super::geometry::layout(&shapes, &wires)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workflow {
    pub id: String,
    pub machine: String,
    pub name: Option<String>,
    /// Why the newest text of the file was refused; the last good version runs meanwhile.
    pub error: Option<String>,
    /// Null when the text does not parse.
    pub graph: Option<Graph>,
    /// The graph as the daemon answered it, with the node fields the canvas does not draw: a save
    /// writes it back with the edited places and wires.
    pub raw_graph: Value,
}

impl Workflow {
    /// What the workflow is called in the top bar: its name in the file, else its id.
    pub fn title(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.id)
    }

    pub fn from_reply(reply: &Value) -> Workflow {
        let text = |key: &str| reply[key].as_str().map(str::to_owned);
        Workflow {
            id: text("id").unwrap_or_default(),
            machine: text("machine").unwrap_or_default(),
            name: reply["graph"]["name"].as_str().map(str::to_owned),
            error: text("error").filter(|e| !e.is_empty()),
            graph: reply["graph"].is_object().then(|| graph(reply)),
            raw_graph: reply["graph"].clone(),
        }
    }
}

fn graph(reply: &Value) -> Graph {
    let kind_of = |node_type: &str| {
        reply["types"].as_array().and_then(|types| types.iter().find(|t| t["type"] == node_type)).and_then(|t| t["kind"].as_str()).and_then(Kind::parse)
    };
    let nodes: Vec<Node> = reply["graph"]["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .map(|node| {
                    let id = node["id"].as_str().unwrap_or_default().to_owned();
                    let node_type = node["type"].as_str().unwrap_or_default().to_owned();
                    let kind = kind_of(&node_type).unwrap_or(Kind::Script);
                    let ports = &reply["ports"][id.as_str()];
                    let count = |key: &str, default: usize| ports[key].as_u64().map_or(default, |n| n as usize);
                    let pos = node["pos"].as_array().and_then(|p| Some((p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32)));
                    let shape = NodeShape { pos, inputs: count("inputs", usize::from(kind != Kind::Source)), outputs: count("outputs", usize::from(kind != Kind::Deliver)) };
                    let fields = node["fields"].as_object().cloned().unwrap_or_default();
                    Node { id, node_type, kind, shape, fields }
                })
                .collect()
        })
        .unwrap_or_default();
    let index = |id: &Value| id.as_str().and_then(|id| nodes.iter().position(|n| n.id == id));
    let wires = reply["graph"]["wires"]
        .as_array()
        .map(|wires| {
            wires
                .iter()
                .filter_map(|wire| {
                    let (from, to) = (index(&wire["from"])?, index(&wire["to"])?);
                    let out = (wire["out"].as_u64().unwrap_or(0) as usize).min(nodes[from].shape.outputs.saturating_sub(1));
                    Some(Wire { from, out, to })
                })
                .collect()
        })
        .unwrap_or_default();
    Graph { nodes, wires, types: types(reply) }
}

fn types(reply: &Value) -> Vec<NodeType> {
    let field = |field: &Value| {
        let kind = match field["kind"].as_str() {
            Some("number") => FieldKind::Number,
            Some("code") => FieldKind::Code,
            Some("map") => FieldKind::Map,
            _ => FieldKind::Text,
        };
        Some(FieldSpec {
            name: field["name"].as_str()?.to_owned(),
            kind,
            required: field["required"].as_bool().unwrap_or(false),
            default: Some(field["default"].clone()).filter(|d| !d.is_null()),
        })
    };
    reply["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| Some(NodeType { name: t["type"].as_str()?.to_owned(), fields: t["fields"].as_array().into_iter().flatten().filter_map(field).collect() }))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn reply() -> Value {
        json!({
            "id": "work", "machine": "box", "text": "", "error": null,
            "graph": {
                "name": "Work",
                "nodes": [
                    { "id": "prs", "type": "github", "pos": [10.0, 20.0], "fields": {} },
                    { "id": "split", "type": "script", "pos": null, "fields": { "outputs": 2 } },
                    { "id": "mine", "type": "deliver", "pos": null, "fields": {} },
                    { "id": "team", "type": "deliver", "fields": {} }
                ],
                "wires": [
                    { "from": "prs", "to": "split" },
                    { "from": "split", "out": 0, "to": "mine" },
                    { "from": "split", "out": 1, "to": "team" },
                    { "from": "ghost", "to": "mine" }
                ]
            },
            "ports": { "prs": { "inputs": 0, "outputs": 1 }, "split": { "inputs": 1, "outputs": 2 }, "mine": { "inputs": 1, "outputs": 0 }, "team": { "inputs": 1, "outputs": 0 } },
            "types": [
                { "type": "github", "kind": "source", "fields": [] },
                { "type": "script", "kind": "script", "fields": [] },
                { "type": "deliver", "kind": "deliver", "fields": [] }
            ]
        })
    }

    #[test]
    fn a_reply_becomes_nodes_with_kinds_ports_and_places() {
        let workflow = Workflow::from_reply(&reply());
        assert_eq!((workflow.title(), workflow.machine.as_str(), workflow.error.as_deref()), ("Work", "box", None));
        let graph = workflow.graph.unwrap();
        let kinds: Vec<Kind> = graph.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [Kind::Source, Kind::Script, Kind::Deliver, Kind::Deliver]);
        assert_eq!(graph.nodes[0].shape.pos, Some((10.0, 20.0)));
        assert_eq!(graph.nodes[1].shape.pos, None);
        assert_eq!((graph.nodes[1].shape.inputs, graph.nodes[1].shape.outputs), (1, 2));
        assert_eq!(graph.nodes[1].node_type, "script");
    }

    #[test]
    fn the_catalog_gives_each_type_its_fields_and_a_node_keeps_the_fields_it_has() {
        let mut reply = reply();
        reply["types"][0]["fields"] = json!([
            { "name": "query", "kind": "string", "required": true, "default": null },
            { "name": "limit", "kind": "number", "required": false, "default": 50 },
            { "name": "interval", "kind": "duration", "required": false, "default": "60s" }
        ]);
        reply["types"][1]["fields"] = json!([{ "name": "code", "kind": "code", "required": true, "default": null }]);
        let graph = Workflow::from_reply(&reply).graph.unwrap();
        let kinds: Vec<(&str, FieldKind, bool)> = graph.field_specs(0).iter().map(|f| (f.name.as_str(), f.kind, f.required)).collect();
        assert_eq!(kinds, [("query", FieldKind::Text, true), ("limit", FieldKind::Number, false), ("interval", FieldKind::Text, false)]);
        assert_eq!(graph.field_specs(0)[1].default, Some(json!(50)));
        assert_eq!(graph.field_specs(0)[0].default, None);
        assert_eq!(graph.field_specs(1)[0].kind, FieldKind::Code);
        assert_eq!(graph.nodes[1].fields["outputs"], json!(2));
        assert!(graph.field_specs(9).is_empty());
    }

    #[test]
    fn a_wire_to_a_missing_node_is_left_out_and_the_output_port_defaults_to_the_first() {
        let graph = Workflow::from_reply(&reply()).graph.unwrap();
        assert_eq!(graph.wires, [Wire { from: 0, out: 0, to: 1 }, Wire { from: 1, out: 0, to: 2 }, Wire { from: 1, out: 1, to: 3 }]);
    }

    #[test]
    fn a_workflow_with_no_graph_keeps_its_error_and_titles_itself_by_id() {
        let workflow = Workflow::from_reply(&json!({ "id": "work", "machine": "box", "text": "x: [", "error": "bad yaml", "graph": null, "ports": {}, "types": [] }));
        assert!(workflow.graph.is_none());
        assert_eq!((workflow.title(), workflow.error.as_deref()), ("work", Some("bad yaml")));
    }

    #[test]
    fn places_keep_saved_positions_and_lay_out_the_rest_in_columns() {
        let graph = Workflow::from_reply(&reply()).graph.unwrap();
        let places = graph.places();
        assert_eq!(places[0], (10.0, 20.0));
        assert!(places[2].0 > places[1].0 && places[1].0 > 0.0 - 1.0, "script then inboxes, left to right");
        assert_eq!(places[2].0, places[3].0, "both inboxes share a column");
    }
}
