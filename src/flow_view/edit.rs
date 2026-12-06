//! The edits the flow view makes to a sheet's graph, with no GPUI types: where each node sits,
//! which wires there are, and the graph object `inbox_sheet.put` takes. Node fields and anything
//! else of the sheet come through from the graph the daemon last answered.

use serde_json::{Value, json};

use super::geometry::Point;
use super::sheet::{Graph, Wire};

/// What the person has made of the sheet on the canvas. It starts as the sheet reads: saved
/// places, and the automatic layout's for a node that has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub places: Vec<Point>,
    pub wires: Vec<Wire>,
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
        Draft { places: graph.places(), wires: graph.wires.clone() }
    }

    pub fn move_node(&mut self, index: usize, to: Point) {
        if let Some(place) = self.places.get_mut(index) {
            *place = to;
        }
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

    /// The graph `inbox_sheet.put` takes: `raw` (the graph as `inbox_sheet.get` answered) with
    /// every node's `pos` and the wires of the draft. Places are written in whole graph units.
    pub fn to_graph(&self, raw: &Value, graph: &Graph) -> Value {
        let mut out = raw.clone();
        if let Some(nodes) = out["nodes"].as_array_mut() {
            for (node, place) in nodes.iter_mut().zip(&self.places) {
                node["pos"] = json!([place.0.round(), place.1.round()]);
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

#[cfg(test)]
mod tests {
    use super::super::sheet::Sheet;
    use super::*;

    fn reply() -> Value {
        json!({
            "id": "work", "machine": "box", "text": "", "error": null,
            "graph": {
                "name": "Work",
                "nodes": [
                    { "id": "prs", "type": "github", "pos": [10, 20], "fields": { "query": "is:open" } },
                    { "id": "split", "type": "script", "pos": null, "fields": { "outputs": 2 } },
                    { "id": "mine", "type": "inbox", "pos": null, "fields": {} },
                    { "id": "team", "type": "inbox", "pos": null, "fields": {} }
                ],
                "wires": [ { "from": "prs", "to": "split" }, { "from": "split", "to": "mine" } ]
            },
            "ports": { "prs": { "inputs": 0, "outputs": 1 }, "split": { "inputs": 1, "outputs": 2 }, "mine": { "inputs": 1, "outputs": 0 }, "team": { "inputs": 1, "outputs": 0 } },
            "types": [ { "type": "github", "kind": "source" }, { "type": "script", "kind": "script" }, { "type": "inbox", "kind": "inbox" } ]
        })
    }

    fn sheet() -> (Graph, Value) {
        let sheet = Sheet::from_reply(&reply());
        (sheet.graph.clone().unwrap(), sheet.raw_graph)
    }

    #[test]
    fn a_new_draft_matches_the_sheet_and_a_move_changes_only_that_node() {
        let (graph, _) = sheet();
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
        let (graph, _) = sheet();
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

    #[test]
    fn a_wire_goes_away_by_index() {
        let (graph, _) = sheet();
        let mut draft = Draft::new(&graph);
        assert!(draft.remove_wire(0));
        assert_eq!(draft.wires, [Wire { from: 1, out: 0, to: 2 }]);
        assert!(!draft.remove_wire(5));
    }

    #[test]
    fn the_put_graph_keeps_fields_writes_every_place_and_the_edited_wires() {
        let (graph, raw) = sheet();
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
