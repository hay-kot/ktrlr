//! The layout document each demo machine keeps, where people's names for agents and terminals live. It holds a tab for
//! everything there is, as a desktop app that had opened all of it would.

use super::world::World;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Document {
    version: u64,
    tabs: Vec<Value>,
    /// The fields of a written document besides its tabs.
    value: Value,
}

/// An id without its machine, as the machine's own document has it.
fn bare(id: &str) -> &str {
    id.split_once('/').map_or(id, |(_, rest)| rest)
}

fn tabs_of(value: &Value) -> Vec<Value> {
    value["spaces"].as_array().into_iter().flatten().flat_map(|space| space["tabs"].as_array().into_iter().flatten()).cloned().collect()
}

impl World {
    /// The name and content of every tab the document of `machine` owes.
    fn panes(&self, machine: &str) -> Vec<(&'static str, Value)> {
        let terminal = |address: &str| ("shell", json!({"terminal": bare(address)}));
        let sessions = self.sessions.iter().filter(|s| s.machine == machine);
        let parts = sessions.flat_map(|session| {
            let agents = session.agents.iter().filter(|a| !a.closed);
            let conversations = agents.map(|agent| ("Conversation", json!({"view": "conversation", "props": {"session": bare(&session.id), "agent": agent.name}})));
            conversations.chain(session.shells.iter().map(|address| terminal(address)))
        });
        let loose = self.terminals.iter().filter(|row| row["machine"] == machine).filter_map(|row| row["address"].as_str()).map(terminal);
        parts.chain(loose).collect()
    }

    /// Drops the tabs of what is gone and adds tabs for what is new.
    fn adopt(&mut self, machine: &str) -> &mut Document {
        let panes = self.panes(machine);
        let mut document = self.documents.remove(machine).unwrap_or_default();
        let before = document.tabs.len();
        document.tabs.retain(|tab| panes.iter().any(|(_, content)| tab["root"]["content"] == *content));
        let mut changed = document.tabs.len() != before;
        for (name, content) in panes {
            if !document.tabs.iter().any(|tab| tab["root"]["content"] == content) {
                let id = self.next_id();
                document.tabs.push(json!({"id": format!("tab-{id}"), "name": name, "root": {"id": format!("pane-{id}"), "type": "block", "content": content}}));
                changed = true;
            }
        }
        document.version += u64::from(changed);
        self.documents.entry(machine.to_owned()).or_insert(document)
    }

    /// The `doc.get` answer.
    pub(super) fn document(&mut self, machine: &str) -> Value {
        let document = self.adopt(machine);
        let mut value = if document.value.is_object() { document.value.clone() } else { json!({}) };
        value["spaces"] = json!([{"id": "terminals", "name": "Terminals", "tabs": document.tabs}]);
        json!({"version": document.version, "value": value})
    }

    /// `doc.set`: the new version, or None when `version` is no longer the document's.
    pub(super) fn set_document(&mut self, machine: &str, version: u64, value: Value) -> Option<u64> {
        let document = self.adopt(machine);
        if document.version != version {
            return None;
        }
        document.tabs = tabs_of(&value);
        document.value = value;
        document.version += 1;
        Some(document.version)
    }
}
