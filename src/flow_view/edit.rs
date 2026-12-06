//! The edits the flow view makes to a workflow's graph, with no GPUI types: where each node sits,
//! which wires there are, and the graph object `workflow.put` takes. Node fields and anything
//! else of the workflow come through from the graph the daemon last answered.

use serde_json::{Map, Number, Value, json};

use super::geometry::Point;
use super::graph::{FieldKind, FieldSpec, Graph, Kind, Wire};

/// The most outputs a script may have. The daemon refuses more (`flows::MAX_OUTPUTS`).
const MAX_SCRIPT_OUTPUTS: u64 = 16;

/// What the person has made of the workflow on the canvas. It starts as the workflow reads: saved
/// places, and the automatic layout's for a node that has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub places: Vec<Point>,
    pub wires: Vec<Wire>,
    /// Each node's fields, by node index.
    pub fields: Vec<Map<String, Value>>,
}

/// Why a wire cannot be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    OwnNode,
    NoSuchPort,
    Duplicate,
}

impl Draft {
    pub fn new(graph: &Graph) -> Draft {
        Draft { places: graph.places(), wires: graph.wires.clone(), fields: graph.nodes.iter().map(|n| n.fields.clone()).collect() }
    }

    pub fn move_node(&mut self, index: usize, to: Point) {
        if let Some(place) = self.places.get_mut(index) {
            *place = to;
        }
    }

    /// What a field shows in its input: the value as text, empty when the node has none.
    pub fn field_text(&self, node: usize, name: &str) -> String {
        match self.fields.get(node).and_then(|f| f.get(name)) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        }
    }

    /// Sets a field from what was typed. Empty text takes the key out, so the file keeps its default.
    /// A number field keeps text that is no number as a string: the daemon refuses it at Save and says so.
    pub fn set_field(&mut self, node: usize, field: &FieldSpec, text: &str) {
        let Some(fields) = self.fields.get_mut(node) else { return };
        if text.trim().is_empty() && field.kind != FieldKind::Code || text.is_empty() {
            fields.remove(&field.name);
            return;
        }
        let value = match field.kind {
            FieldKind::Number => number(text.trim()).unwrap_or_else(|| Value::String(text.to_owned())),
            FieldKind::Text => Value::String(text.trim().to_owned()),
            FieldKind::Code => Value::String(text.to_owned()),
            // Shown and edited as JSON. Text that is no object stays text: the daemon refuses it at Save and says so.
            FieldKind::Map => serde_json::from_str::<Value>(text).ok().filter(Value::is_object).unwrap_or_else(|| Value::String(text.trim().to_owned())),
        };
        fields.insert(field.name.clone(), value);
    }

    /// Whether `from`'s output `out` may be wired to the input of `to`.
    pub fn can_wire(&self, graph: &Graph, from: usize, out: usize, to: usize) -> Result<(), Refused> {
        if from == to {
            return Err(Refused::OwnNode);
        }
        let (Some(source), Some(target)) = (graph.nodes.get(from), graph.nodes.get(to)) else { return Err(Refused::NoSuchPort) };
        if out >= source.shape.outputs || target.shape.inputs == 0 {
            return Err(Refused::NoSuchPort);
        }
        if self.wires.contains(&Wire { from, out, to }) {
            return Err(Refused::Duplicate);
        }
        Ok(())
    }

    pub fn add_wire(&mut self, graph: &Graph, from: usize, out: usize, to: usize) -> Result<(), Refused> {
        self.can_wire(graph, from, out, to)?;
        self.wires.push(Wire { from, out, to });
        Ok(())
    }

    pub fn remove_wire(&mut self, index: usize) -> bool {
        if index < self.wires.len() {
            self.wires.remove(index);
            return true;
        }
        false
    }

    /// `graph` with each script's output ports as its `outputs` field reads in the draft, so the
    /// card follows the field before Save. A count the daemon would refuse keeps the ports it last
    /// answered, and Save says what is wrong.
    pub fn shaped(&self, graph: &Graph) -> Graph {
        let mut graph = graph.clone();
        for (node, fields) in graph.nodes.iter_mut().zip(&self.fields) {
            if node.kind != Kind::Script {
                continue;
            }
            let outputs = match fields.get("outputs") {
                None => Some(1),
                Some(value) => value.as_u64().filter(|n| (1..=MAX_SCRIPT_OUTPUTS).contains(n)).map(|n| n as usize),
            };
            if let Some(outputs) = outputs {
                node.shape.outputs = outputs;
            }
        }
        graph
    }

    /// The wires that leave an output `graph` no longer has. They stay in the draft, so typing a
    /// count back brings them back; Save refuses them until then.
    pub fn dangling(&self, graph: &Graph) -> Vec<usize> {
        self.wires.iter().enumerate().filter(|(_, w)| graph.nodes.get(w.from).is_none_or(|n| w.out >= n.shape.outputs)).map(|(i, _)| i).collect()
    }

    /// The graph `workflow.put` takes: `raw` (the graph as `workflow.get` answered) with
    /// every node's `pos` and the wires of the draft. Places are written in whole graph units.
    pub fn to_graph(&self, raw: &Value, graph: &Graph) -> Value {
        let mut out = raw.clone();
        if let Some(nodes) = out["nodes"].as_array_mut() {
            for (node, place) in nodes.iter_mut().zip(&self.places) {
                node["pos"] = json!([place.0.round(), place.1.round()]);
            }
            for (node, fields) in nodes.iter_mut().zip(&self.fields) {
                node["fields"] = Value::Object(fields.clone());
            }
        }
        let wires: Vec<Value> = self
            .wires
            .iter()
            .map(|wire| {
                let mut value = json!({ "from": graph.nodes[wire.from].id, "to": graph.nodes[wire.to].id });
                if wire.out > 0 {
                    value["out"] = json!(wire.out);
                }
                value
            })
            .collect();
        out["wires"] = Value::Array(wires);
        out
    }
}

fn number(text: &str) -> Option<Value> {
    if let Ok(whole) = text.parse::<i64>() {
        return Some(Value::from(whole));
    }
    text.parse::<f64>().ok().and_then(Number::from_f64).map(Value::Number)
}

#[cfg(test)]
mod tests {
    use super::super::graph::Workflow;
    use super::*;

    fn reply() -> Value {
        json!({
            "id": "work", "machine": "box", "text": "", "error": null,
            "graph": {
                "name": "Work",
                "nodes": [
                    { "id": "prs", "type": "github", "pos": [10, 20], "fields": { "query": "is:open" } },
                    { "id": "split", "type": "script", "pos": null, "fields": { "outputs": 2 } },
                    { "id": "mine", "type": "deliver", "pos": null, "fields": {} },
                    { "id": "team", "type": "deliver", "pos": null, "fields": {} }
                ],
                "wires": [ { "from": "prs", "to": "split" }, { "from": "split", "to": "mine" } ]
            },
            "ports": { "prs": { "inputs": 0, "outputs": 1 }, "split": { "inputs": 1, "outputs": 2 }, "mine": { "inputs": 1, "outputs": 0 }, "team": { "inputs": 1, "outputs": 0 } },
            "types": [ { "type": "github", "kind": "source" }, { "type": "script", "kind": "script" }, { "type": "deliver", "kind": "deliver" } ]
        })
    }

    fn workflow() -> (Graph, Value) {
        let workflow = Workflow::from_reply(&reply());
        (workflow.graph.clone().unwrap(), workflow.raw_graph)
    }

    #[test]
    fn a_new_draft_matches_the_workflow_and_a_move_changes_only_that_node() {
        let (graph, _) = workflow();
        let mut draft = Draft::new(&graph);
        let saved = draft.clone();
        assert_eq!(draft.places[0], (10.0, 20.0));
        draft.move_node(2, (500.0, 40.0));
        assert_ne!(draft, saved);
        assert_eq!(draft.places[2], (500.0, 40.0));
        assert_eq!(draft.places[0], saved.places[0]);
        draft.move_node(2, saved.places[2]);
        assert_eq!(draft, saved, "moving back is clean again");
        draft.move_node(99, (1.0, 1.0));
        assert_eq!(draft, saved);
    }

    #[test]
    fn a_wire_is_refused_into_its_own_node_twice_over_or_to_a_port_that_is_not_there() {
        let (graph, _) = workflow();
        let mut draft = Draft::new(&graph);
        assert_eq!(draft.add_wire(&graph, 1, 0, 1), Err(Refused::OwnNode));
        assert_eq!(draft.add_wire(&graph, 1, 0, 2), Err(Refused::Duplicate));
        assert_eq!(draft.add_wire(&graph, 1, 2, 3), Err(Refused::NoSuchPort), "split has two outputs");
        assert_eq!(draft.add_wire(&graph, 2, 0, 3), Err(Refused::NoSuchPort), "an inbox has no output");
        assert_eq!(draft.add_wire(&graph, 1, 0, 0), Err(Refused::NoSuchPort), "a source has no input");
        assert_eq!(draft.wires.len(), 2);
        assert_eq!(draft.add_wire(&graph, 1, 1, 3), Ok(()));
        assert_eq!(draft.wires.last(), Some(&Wire { from: 1, out: 1, to: 3 }));
    }

    fn spec(name: &str, kind: FieldKind) -> FieldSpec {
        FieldSpec { name: name.into(), kind, required: false, default: None }
    }

    #[test]
    fn a_field_edit_makes_the_draft_differ_and_typing_the_old_text_back_makes_it_clean() {
        let (graph, _) = workflow();
        let mut draft = Draft::new(&graph);
        let saved = draft.clone();
        let query = spec("query", FieldKind::Text);
        assert_eq!(draft.field_text(0, "query"), "is:open");
        draft.set_field(0, &query, "is:closed");
        assert_ne!(draft, saved);
        draft.set_field(0, &query, "is:open");
        assert_eq!(draft, saved);
    }

    #[test]
    fn a_number_field_is_a_number_and_text_that_is_no_number_stays_text() {
        let (graph, raw) = workflow();
        let mut draft = Draft::new(&graph);
        let saved = draft.clone();
        let outputs = spec("outputs", FieldKind::Number);
        draft.set_field(1, &outputs, "3");
        assert_eq!(draft.fields[1]["outputs"], json!(3));
        draft.set_field(1, &outputs, "2");
        assert_eq!(draft, saved, "2 typed back is the saved 2");
        draft.set_field(1, &outputs, "2.5");
        assert_eq!(draft.fields[1]["outputs"], json!(2.5));
        draft.set_field(1, &outputs, "two");
        assert_eq!(draft.to_graph(&raw, &graph)["nodes"][1]["fields"]["outputs"], json!("two"));
    }

    #[test]
    fn empty_text_takes_the_key_out_and_code_keeps_its_whitespace() {
        let (graph, raw) = workflow();
        let mut draft = Draft::new(&graph);
        draft.set_field(0, &spec("query", FieldKind::Text), "  ");
        assert!(draft.fields[0].is_empty());
        draft.set_field(1, &spec("code", FieldKind::Code), "  return msg;\n");
        assert_eq!(draft.fields[1]["code"], json!("  return msg;\n"));
        draft.set_field(1, &spec("code", FieldKind::Code), "");
        assert!(!draft.fields[1].contains_key("code"));
        assert_eq!(draft.field_text(1, "outputs"), "2");
        draft.set_field(1, &spec("env", FieldKind::Map), r#"{"A": "b"}"#);
        assert_eq!(draft.fields[1]["env"], json!({"A": "b"}));
        draft.set_field(1, &spec("env", FieldKind::Map), "{oops");
        assert_eq!(draft.fields[1]["env"], json!("{oops"));
        draft.set_field(99, &spec("x", FieldKind::Text), "y");
        assert_eq!(draft.to_graph(&raw, &graph)["nodes"][0]["fields"], json!({}));
    }

    #[test]
    fn a_scripts_ports_follow_its_outputs_field_and_wires_past_the_last_one_dangle() {
        let (graph, _) = workflow();
        let mut draft = Draft::new(&graph);
        draft.add_wire(&graph, 1, 1, 3).unwrap();
        let outputs = spec("outputs", FieldKind::Number);
        draft.set_field(1, &outputs, "3");
        assert_eq!(draft.shaped(&graph).nodes[1].shape.outputs, 3);
        assert!(draft.dangling(&draft.shaped(&graph)).is_empty());
        draft.set_field(1, &outputs, "");
        assert_eq!(draft.shaped(&graph).nodes[1].shape.outputs, 1, "no outputs field is one output");
        assert_eq!(draft.dangling(&draft.shaped(&graph)), [2], "the wire from out 1 dangles and stays");
        for refused in ["0", "17", "two", "1.5"] {
            draft.set_field(1, &outputs, refused);
            assert_eq!(draft.shaped(&graph).nodes[1].shape.outputs, 2, "{refused} keeps the daemon's count");
        }
        draft.set_field(1, &outputs, "2");
        assert!(draft.dangling(&draft.shaped(&graph)).is_empty());
        draft.fields[0].insert("outputs".into(), json!(5));
        assert_eq!(draft.shaped(&graph).nodes[0].shape.outputs, 1, "only a script's ports follow the field");
    }

    #[test]
    fn a_wire_goes_away_by_index() {
        let (graph, _) = workflow();
        let mut draft = Draft::new(&graph);
        assert!(draft.remove_wire(0));
        assert_eq!(draft.wires, [Wire { from: 1, out: 0, to: 2 }]);
        assert!(!draft.remove_wire(5));
    }

    #[test]
    fn the_put_graph_keeps_fields_writes_every_place_and_the_edited_wires() {
        let (graph, raw) = workflow();
        let mut draft = Draft::new(&graph);
        draft.move_node(0, (11.4, 20.6));
        draft.add_wire(&graph, 1, 1, 3).unwrap();
        draft.remove_wire(0);
        let put = draft.to_graph(&raw, &graph);
        assert_eq!(put["name"], "Work");
        assert_eq!(put["nodes"][0], json!({ "id": "prs", "type": "github", "pos": [11.0, 21.0], "fields": { "query": "is:open" } }));
        assert_eq!(put["nodes"][1]["fields"], json!({ "outputs": 2 }));
        assert!(put["nodes"].as_array().unwrap().iter().all(|n| n["pos"].is_array()), "the laid-out nodes get their place too");
        assert_eq!(put["wires"], json!([{ "from": "split", "to": "mine" }, { "from": "split", "out": 1, "to": "team" }]));
    }
}
