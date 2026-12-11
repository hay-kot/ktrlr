//! What `workflow.preview` answers, cut down to what the canvas and the drawer show.

use serde_json::Value;

use crate::status::RunStatus;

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
        let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect::<Vec<_>>();
        let count = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let nodes = reply["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|node| NodeRun {
                id: node["id"].as_str().unwrap_or_default().to_owned(),
                kind: node["kind"].as_str().unwrap_or_default().to_owned(),
                received: count(&node["received"]),
                emitted: node["emitted"].as_array().into_iter().flatten().map(|port| (count(&port["count"]), port["sample"].as_array().cloned().unwrap_or_default())).collect(),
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
    /// The count line on the node's card. A node with no output (an inbox, a notification) counts the items that reached it.
    pub fn summary(&self) -> String {
        match self.kind.as_str() {
            _ if self.emitted.is_empty() => format!("{} {}", self.items.len(), if self.items.len() == 1 { "item" } else { "items" }),
            "script" => {
                let out: Vec<String> = self.emitted.iter().map(|(count, _)| count.to_string()).collect();
                format!("{} in \u{b7} {} out \u{b7} {} dropped", self.received, out.join("/"), self.dropped)
            }
            _ => format!("{} out", self.emitted.iter().map(|(count, _)| count).sum::<usize>()),
        }
    }
}

/// Where a node stands in the preview, as its card draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeState {
    /// No preview has run.
    Idle,
    Running,
    Done,
    Failed,
    /// The preview ran without reaching the node: nothing came in.
    Skipped,
}

impl NodeState {
    /// A node's state from the last preview. A node with an input that took nothing in was skipped; so was one the run left out.
    pub fn of(preview: Option<&Preview>, previewing: bool, id: &str, has_input: bool) -> NodeState {
        if previewing {
            return NodeState::Running;
        }
        let Some(preview) = preview else { return NodeState::Idle };
        match preview.of(id) {
            None => NodeState::Skipped,
            Some(run) if run.error.is_some() => NodeState::Failed,
            Some(run) if has_input && run.received == 0 => NodeState::Skipped,
            Some(_) => NodeState::Done,
        }
    }

    /// The run status whose token and mark the card takes. A skipped node reads as a cancelled run.
    pub fn run_status(self) -> Option<RunStatus> {
        match self {
            NodeState::Idle => None,
            NodeState::Running => Some(RunStatus::Running),
            NodeState::Done => Some(RunStatus::Succeeded),
            NodeState::Failed => Some(RunStatus::Failed),
            NodeState::Skipped => Some(RunStatus::Cancelled),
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
        assert_eq!(preview.of("split").unwrap().summary(), "3 in \u{b7} 2/1 out \u{b7} 0 dropped");
        assert_eq!(preview.of("mine").unwrap().summary(), "2 items");
        let split = preview.of("split").unwrap();
        assert_eq!((split.logs.as_slice(), split.error.as_deref()), (&["hi".to_owned()][..], Some("boom")));
        assert_eq!(preview.of("prs").unwrap().emitted[0].1, [json!({ "id": "a#1" })]);
        assert!(preview.of("ghost").is_none());
    }

    #[test]
    fn every_run_state_comes_from_the_preview_and_takes_its_run_status() {
        let mut reply = reply();
        reply["nodes"].as_array_mut().unwrap().push(json!({ "id": "idle", "kind": "deliver", "received": 0, "emitted": [], "dropped": 0, "logs": [], "error": null, "items": [] }));
        let preview = Preview::from_reply(&reply);
        let state = |id: &str, has_input: bool| NodeState::of(Some(&preview), false, id, has_input);
        assert_eq!(NodeState::of(None, false, "prs", false), NodeState::Idle, "no preview yet");
        assert_eq!(NodeState::of(Some(&preview), true, "prs", false), NodeState::Running, "a preview runs");
        assert_eq!(state("prs", false), NodeState::Done, "a source takes nothing in and still ran");
        assert_eq!(state("mine", true), NodeState::Done);
        assert_eq!(state("split", true), NodeState::Failed, "a script error fails the node");
        assert_eq!(state("idle", true), NodeState::Skipped, "nothing reached it");
        assert_eq!(state("ghost", true), NodeState::Skipped, "the run left it out");
        let statuses: Vec<Option<RunStatus>> = [NodeState::Idle, NodeState::Running, NodeState::Done, NodeState::Failed, NodeState::Skipped].iter().map(|s| s.run_status()).collect();
        assert_eq!(statuses, [None, Some(RunStatus::Running), Some(RunStatus::Succeeded), Some(RunStatus::Failed), Some(RunStatus::Cancelled)]);
    }
}
