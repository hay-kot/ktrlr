//! An inbox sheet as the flow view reads it: the `inbox_sheet.get` answer cut down to what the
//! canvas draws. The daemon owns the shapes (`InboxSheetGetOut` in `ktrlr-ops`).

use serde_json::Value;

use super::geometry::{NodeShape, Point};

/// What a node does in the sheet. It picks the tint of the node's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Source,
    Script,
    Inbox,
}

impl Kind {
    fn parse(kind: &str) -> Option<Kind> {
        match kind {
            "source" => Some(Kind::Source),
            "script" => Some(Kind::Script),
            "inbox" => Some(Kind::Inbox),
            _ => None,
        }
    }

    /// The theme token of the node's left edge and ports.
    pub fn token(self) -> &'static str {
        match self {
            Kind::Source => "info",
            Kind::Script => "accent",
            Kind::Inbox => "git_added",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub node_type: String,
    pub kind: Kind,
    pub shape: NodeShape,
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
}

impl Graph {
    /// Each node's top-left corner: its saved place, else the automatic layout's.
    pub fn places(&self) -> Vec<Point> {
        let shapes: Vec<NodeShape> = self.nodes.iter().map(|n| n.shape.clone()).collect();
        let wires: Vec<(usize, usize)> = self.wires.iter().map(|w| (w.from, w.to)).collect();
        super::geometry::layout(&shapes, &wires)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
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

impl Sheet {
    /// What the sheet is called in the top bar: its name in the file, else its id.
    pub fn title(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.id)
    }

    pub fn from_reply(reply: &Value) -> Sheet {
        let text = |key: &str| reply[key].as_str().map(str::to_owned);
        Sheet {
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
                    let shape = NodeShape { pos, inputs: count("inputs", usize::from(kind != Kind::Source)), outputs: count("outputs", usize::from(kind != Kind::Inbox)) };
                    Node { id, node_type, kind, shape }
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
    Graph { nodes, wires }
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
                    { "id": "mine", "type": "inbox", "pos": null, "fields": {} },
                    { "id": "team", "type": "inbox", "fields": {} }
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
                { "type": "inbox", "kind": "inbox", "fields": [] }
            ]
        })
    }

    #[test]
    fn a_reply_becomes_nodes_with_kinds_ports_and_places() {
        let sheet = Sheet::from_reply(&reply());
        assert_eq!((sheet.title(), sheet.machine.as_str(), sheet.error.as_deref()), ("Work", "box", None));
        let graph = sheet.graph.unwrap();
        let kinds: Vec<Kind> = graph.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [Kind::Source, Kind::Script, Kind::Inbox, Kind::Inbox]);
        assert_eq!(graph.nodes[0].shape.pos, Some((10.0, 20.0)));
        assert_eq!(graph.nodes[1].shape.pos, None);
        assert_eq!((graph.nodes[1].shape.inputs, graph.nodes[1].shape.outputs), (1, 2));
        assert_eq!(graph.nodes[1].node_type, "script");
    }

    #[test]
    fn a_wire_to_a_missing_node_is_left_out_and_the_output_port_defaults_to_the_first() {
        let graph = Sheet::from_reply(&reply()).graph.unwrap();
        assert_eq!(graph.wires, [Wire { from: 0, out: 0, to: 1 }, Wire { from: 1, out: 0, to: 2 }, Wire { from: 1, out: 1, to: 3 }]);
    }

    #[test]
    fn a_sheet_with_no_graph_keeps_its_error_and_titles_itself_by_id() {
        let sheet = Sheet::from_reply(&json!({ "id": "work", "machine": "box", "text": "x: [", "error": "bad yaml", "graph": null, "ports": {}, "types": [] }));
        assert!(sheet.graph.is_none());
        assert_eq!((sheet.title(), sheet.error.as_deref()), ("work", Some("bad yaml")));
    }

    #[test]
    fn places_keep_saved_positions_and_lay_out_the_rest_in_columns() {
        let graph = Sheet::from_reply(&reply()).graph.unwrap();
        let places = graph.places();
        assert_eq!(places[0], (10.0, 20.0));
        assert!(places[2].0 > places[1].0 && places[1].0 > 0.0 - 1.0, "script then inboxes, left to right");
        assert_eq!(places[2].0, places[3].0, "both inboxes share a column");
    }
}
