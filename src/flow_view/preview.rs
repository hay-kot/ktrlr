//! What `workflow.preview` answers, cut down to what the canvas and the drawer show.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct NodeRun {
    pub id: String,
    pub kind: String,
    pub received: usize,
    /// Per output port: how many messages left and the first few of them.
    pub emitted: Vec<(usize, Vec<Value>)>,
    pub dropped: usize,
    pub logs: Vec<String>,
    pub error: Option<String>,
    pub items: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preview {
    pub nodes: Vec<NodeRun>,
}

impl Preview {
    pub fn from_reply(reply: &Value) -> Preview {
        let strings = |v: &Value| {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let count = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let nodes = reply["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|node| NodeRun {
                id: node["id"].as_str().unwrap_or_default().to_owned(),
                kind: node["kind"].as_str().unwrap_or_default().to_owned(),
                received: count(&node["received"]),
                emitted: node["emitted"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|port| {
                        (
                            count(&port["count"]),
                            port["sample"].as_array().cloned().unwrap_or_default(),
                        )
                    })
                    .collect(),
                dropped: count(&node["dropped"]),
                logs: strings(&node["logs"]),
                error: node["error"].as_str().map(str::to_owned),
                items: strings(&node["items"]),
            })
            .collect();
        Preview { nodes }
    }

    pub fn of(&self, id: &str) -> Option<&NodeRun> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

impl NodeRun {
    /// The count line on the node's card.
    pub fn summary(&self) -> String {
        match self.kind.as_str() {
            "deliver" => format!(
                "{} {}",
                self.items.len(),
                if self.items.len() == 1 {
                    "item"
                } else {
                    "items"
                }
            ),
            "script" => {
                let out: Vec<String> = self
                    .emitted
                    .iter()
                    .map(|(count, _)| count.to_string())
                    .collect();
                format!(
                    "{} in \u{b7} {} out \u{b7} {} dropped",
                    self.received,
                    out.join("/"),
                    self.dropped
                )
            }
            _ => format!(
                "{} out",
                self.emitted.iter().map(|(count, _)| count).sum::<usize>()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn reply() -> Value {
        json!({ "machine": "local", "workflow": "work", "nodes": [
            { "id": "prs", "kind": "github", "received": 0, "emitted": [{ "count": 3, "sample": [{ "id": "a#1" }] }], "dropped": 0, "logs": [], "error": null, "items": [] },
            { "id": "split", "kind": "script", "received": 3, "emitted": [{ "count": 2, "sample": [] }, { "count": 1, "sample": [] }], "dropped": 0, "logs": ["hi"], "error": "boom", "items": [] },
            { "id": "mine", "kind": "deliver", "received": 2, "emitted": [], "dropped": 0, "logs": [], "error": null, "items": ["a#1", "a#2"] }
        ] })
    }

    #[test]
    fn a_reply_reads_per_node_and_the_card_line_depends_on_the_kind() {
        let preview = Preview::from_reply(&reply());
        assert_eq!(preview.of("prs").unwrap().summary(), "3 out");
        assert_eq!(
            preview.of("split").unwrap().summary(),
            "3 in \u{b7} 2/1 out \u{b7} 0 dropped"
        );
        assert_eq!(preview.of("mine").unwrap().summary(), "2 items");
        let split = preview.of("split").unwrap();
        assert_eq!(
            (split.logs.as_slice(), split.error.as_deref()),
            (&["hi".to_owned()][..], Some("boom"))
        );
        assert_eq!(
            preview.of("prs").unwrap().emitted[0].1,
            [json!({ "id": "a#1" })]
        );
        assert!(preview.of("ghost").is_none());
    }
}
