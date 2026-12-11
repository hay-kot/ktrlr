//! A workflow as the flow view reads it: the `workflow.get` answer cut down to what the
//! canvas draws. The daemon owns the shapes (`WorkflowGetOut` in `ktrlr-ops`).

use serde_json::{Map, Value};

use super::geometry::{NodeShape, Point};
use crate::ui::Icon;

/// What a node does in the workflow, from its ports. It picks the tint of the node's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// No input: it brings messages in.
    Source,
    Script,
    /// No output: messages end there (an inbox, a notification).
    Sink,
}

impl Kind {
    fn of(inputs: usize, outputs: usize) -> Kind {
        match (inputs, outputs) {
            (0, _) => Kind::Source,
            (_, 0) => Kind::Sink,
            _ => Kind::Script,
        }
    }

    /// The theme token of the node's left edge and ports.
    pub fn token(self) -> &'static str {
        match self {
            Kind::Source => "info",
            Kind::Script => "accent",
            Kind::Sink => "git_added",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub node_type: String,
    pub kind: Kind,
    pub shape: NodeShape,
    /// Markdown: why the node is there.
    pub description: Option<String>,
    /// The fields as the file wrote them: defaults are not filled in.
    pub fields: Map<String, Value>,
    pub card: Card,
}

/// How the daemon says to draw a node (`cards` in `workflow.get`), so the view keeps no table of node types.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// A name from the daemon's short list: `pull-request`, `terminal`, ...
    pub icon: String,
    /// The node type in words. The raw type when the daemon sent no card.
    pub label: String,
    pub summary: String,
}

impl Card {
    pub fn icon(&self) -> Icon {
        match self.icon.as_str() {
            "pull-request" => Icon::PullRequest,
            "terminal" => Icon::Terminal,
            "clock" => Icon::Clock,
            "code" => Icon::Code,
            "inbox" => Icon::Inbox,
            "bell" => Icon::Bell,
            "list-plus" => Icon::ListPlus,
            "chat" => Icon::Chat,
            "play" => Icon::Play,
            _ => Icon::Layers,
        }
    }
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
    /// The index of the wire with these ends.
    pub fn wire_index(&self, wire: &super::WireRef) -> Option<usize> {
        self.wires.iter().position(|w| self.nodes[w.from].id == wire.from && w.out == wire.out && self.nodes[w.to].id == wire.to)
    }

    pub fn wire_ref(&self, index: usize) -> super::WireRef {
        let wire = &self.wires[index];
        super::WireRef { from: self.nodes[wire.from].id.clone(), out: wire.out, to: self.nodes[wire.to].id.clone() }
    }

    /// Each node's top-left corner: its place in the file, else the automatic layout's.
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
    /// Markdown: what the workflow is for.
    pub description: Option<String>,
    /// The file on the workflow's machine.
    pub path: String,
    /// Why the newest text of the file was refused; the last good version runs meanwhile.
    pub error: Option<String>,
    /// Null when the text does not parse.
    pub graph: Option<Graph>,
    /// What is wrong with a node of the running workflow, by node id.
    pub node_errors: Map<String, Value>,
}

impl Workflow {
    /// What the workflow is called in the top bar: its name in the file, else its id.
    pub fn title(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.id)
    }

    pub fn from_reply(reply: &Value) -> Workflow {
        let text = |value: &Value| value.as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned);
        Workflow {
            id: text(&reply["id"]).unwrap_or_default(),
            machine: text(&reply["machine"]).unwrap_or_default(),
            name: text(&reply["graph"]["name"]),
            description: text(&reply["graph"]["description"]),
            path: text(&reply["path"]).unwrap_or_default(),
            error: text(&reply["error"]),
            graph: reply["graph"].is_object().then(|| graph(reply)),
            node_errors: reply["node_errors"].as_object().cloned().unwrap_or_default(),
        }
    }

    pub fn node_error(&self, id: &str) -> Option<&str> {
        self.node_errors.get(id).and_then(Value::as_str)
    }
}

fn graph(reply: &Value) -> Graph {
    let nodes: Vec<Node> = reply["graph"]["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .map(|node| {
                    let id = node["id"].as_str().unwrap_or_default().to_owned();
                    let node_type = node["type"].as_str().unwrap_or_default().to_owned();
                    let ports = &reply["ports"][id.as_str()];
                    let count = |key: &str| ports[key].as_u64().map_or(1, |n| n as usize);
                    let (inputs, outputs) = (count("inputs"), count("outputs"));
                    let pos = node["pos"].as_array().and_then(|p| Some((p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32)));
                    let description = node["description"].as_str().filter(|d| !d.trim().is_empty()).map(str::to_owned);
                    let fields = node["fields"].as_object().cloned().unwrap_or_default();
                    let card = &reply["cards"][id.as_str()];
                    let text = |key: &str| card[key].as_str().unwrap_or_default().to_owned();
                    let label = Some(text("label")).filter(|l| !l.is_empty()).unwrap_or_else(|| node_type.clone());
                    let card = Card { icon: text("icon"), label, summary: text("summary") };
                    Node { id, node_type, kind: Kind::of(inputs, outputs), shape: NodeShape { pos, inputs, outputs }, description, fields, card }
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
            "ports": { "prs": { "inputs": 0, "outputs": 1 }, "split": { "inputs": 1, "outputs": 2 }, "mine": { "inputs": 1, "outputs": 0 }, "team": { "inputs": 1, "outputs": 0 } }
        })
    }

    #[test]
    fn a_reply_becomes_nodes_with_kinds_ports_and_places() {
        let workflow = Workflow::from_reply(&reply());
        assert_eq!((workflow.title(), workflow.machine.as_str(), workflow.error.as_deref()), ("Work", "box", None));
        let graph = workflow.graph.unwrap();
        let kinds: Vec<Kind> = graph.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [Kind::Source, Kind::Script, Kind::Sink, Kind::Sink], "kinds follow the ports");
        assert_eq!(graph.nodes[0].shape.pos, Some((10.0, 20.0)));
        assert_eq!(graph.nodes[1].shape.pos, None);
        assert_eq!((graph.nodes[1].shape.inputs, graph.nodes[1].shape.outputs), (1, 2));
        assert_eq!(graph.nodes[1].node_type, "script");
    }

    #[test]
    fn a_card_comes_from_the_daemon_and_a_missing_one_falls_back_to_the_type() {
        let mut reply = reply();
        reply["cards"] = json!({ "prs": { "icon": "pull-request", "label": "GitHub search", "summary": "is:open \u{b7} 1m" }, "split": { "icon": "sparkles", "label": "Script", "summary": "" } });
        let graph = Workflow::from_reply(&reply).graph.unwrap();
        assert_eq!((graph.nodes[0].card.icon(), graph.nodes[0].card.label.as_str(), graph.nodes[0].card.summary.as_str()), (Icon::PullRequest, "GitHub search", "is:open \u{b7} 1m"));
        assert_eq!(graph.nodes[1].card.icon(), Icon::Layers, "an icon the app does not know draws a generic one");
        assert_eq!((graph.nodes[2].card.label.as_str(), graph.nodes[2].card.summary.as_str()), ("deliver", ""), "an older daemon sends no cards");
    }

    #[test]
    fn descriptions_and_the_file_path_come_through_and_blank_ones_are_none() {
        let mut reply = reply();
        reply["path"] = json!("/home/me/.config/ktrlr/workflows/work.yaml");
        reply["graph"]["description"] = json!("Triage **my** pull requests.");
        reply["graph"]["nodes"][1]["description"] = json!("Drafts go nowhere.");
        reply["graph"]["nodes"][2]["description"] = json!("  ");
        reply["node_errors"] = json!({ "mine": "no inbox in-gone" });
        let workflow = Workflow::from_reply(&reply);
        assert_eq!(workflow.description.as_deref(), Some("Triage **my** pull requests."));
        assert_eq!(workflow.path, "/home/me/.config/ktrlr/workflows/work.yaml");
        assert_eq!(workflow.node_error("mine"), Some("no inbox in-gone"));
        let graph = workflow.graph.unwrap();
        assert_eq!(graph.nodes[1].description.as_deref(), Some("Drafts go nowhere."));
        assert_eq!(graph.nodes[2].description, None);
        assert_eq!(graph.nodes[1].fields["outputs"], json!(2));
    }

    #[test]
    fn a_wire_to_a_missing_node_is_left_out_and_the_output_port_defaults_to_the_first() {
        let graph = Workflow::from_reply(&reply()).graph.unwrap();
        assert_eq!(graph.wires, [Wire { from: 0, out: 0, to: 1 }, Wire { from: 1, out: 0, to: 2 }, Wire { from: 1, out: 1, to: 3 }]);
    }

    #[test]
    fn a_workflow_with_no_graph_keeps_its_error_and_titles_itself_by_id() {
        let workflow = Workflow::from_reply(&json!({ "id": "work", "machine": "box", "text": "x: [", "error": "bad yaml", "graph": null, "ports": {} }));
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
