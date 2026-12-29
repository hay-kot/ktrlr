//! What the agents of conversations wait on: a permission, or a question of their own. The app holds a whole conversation only while
//! a view shows it, and Needs you lists what every agent of every machine waits on, so this keeps the open requests alone.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::daemon::ConversationKey;

#[derive(Default)]
pub struct OpenRequests {
    held: HashMap<ConversationKey, Held>,
}

#[derive(Default)]
struct Held {
    /// The tool items that wait for an answer, oldest first.
    items: Vec<Value>,
    read: Read,
}

/// How far the one `conversation.show` is that brings what was asked before the app followed the events.
#[derive(Default)]
enum Read {
    #[default]
    Never,
    /// The events since it began, which the answer can predate. `lost`: a gap came, so the answer can lack some.
    Running {
        events: Vec<(String, Value)>,
        lost: bool,
    },
    Done,
    /// Not tried again until the agent waits anew or its machine comes back.
    Failed,
}

fn is_open(item: &Value) -> bool {
    item["tool"]["status"] == "asking" && item["tool"]["request"].is_string()
}

fn open_items(view: &Value) -> Option<Vec<Value>> {
    Some(view["items"].as_array()?.iter().filter(|item| is_open(item)).cloned().collect())
}

impl Held {
    fn apply(&mut self, kind: &str, data: &Value) {
        if kind != "conversation.item" {
            if let Some(items) = open_items(data) {
                self.items = items;
            }
            return;
        }
        let item = &data["item"];
        let at = self.items.iter().position(|held| held["id"] == item["id"]);
        match (at, is_open(item)) {
            (Some(at), true) => self.items[at] = item.clone(),
            (Some(at), false) => drop(self.items.remove(at)),
            (None, true) => self.items.push(item.clone()),
            (None, false) => {}
        }
    }
}

impl OpenRequests {
    /// A `conversation.item` or `conversation.changed` event.
    pub fn apply(&mut self, key: &ConversationKey, kind: &str, data: &Value) {
        let opens = is_open(&data["item"]) || data["items"].as_array().is_some_and(|items| items.iter().any(is_open));
        if !opens && !self.held.contains_key(key) {
            return;
        }
        let held = self.held.entry(key.clone()).or_default();
        if let Read::Running { events, .. } = &mut held.read {
            events.push((kind.to_owned(), data.clone()));
        }
        held.apply(kind, data);
    }

    /// Forgets the agents that wait no more, and answers those of `waiting` that need a read.
    pub fn follow(&mut self, waiting: &HashSet<ConversationKey>) -> Vec<ConversationKey> {
        self.held.retain(|key, held| waiting.contains(key) || matches!(held.read, Read::Running { .. }));
        waiting.iter().filter(|key| self.held.get(*key).is_none_or(|held| matches!(held.read, Read::Never))).cloned().collect()
    }

    pub fn begin_read(&mut self, key: ConversationKey) {
        self.held.entry(key).or_default().read = Read::Running { events: Vec::new(), lost: false };
    }

    /// Ends a read with its `conversation.show` answer, or None when it failed.
    pub fn end_read(&mut self, key: &ConversationKey, reply: Option<&Value>) {
        let Some(held) = self.held.get_mut(key) else { return };
        let Read::Running { events, lost } = std::mem::take(&mut held.read) else { return };
        let Some(items) = reply.and_then(open_items) else {
            held.read = if lost { Read::Never } else { Read::Failed };
            return;
        };
        held.items = items;
        for (kind, data) in &events {
            held.apply(kind, data);
        }
        held.read = if lost { Read::Never } else { Read::Done };
    }

    /// Events of these conversations were lost.
    pub fn lost(&mut self, of: impl Fn(&ConversationKey) -> bool) {
        for (_, held) in self.held.iter_mut().filter(|(key, _)| of(key)) {
            match &mut held.read {
                Read::Running { lost, .. } => *lost = true,
                read => *read = Read::Never,
            }
        }
    }

    pub fn of(&self, session: &str, agent: &str) -> &[Value] {
        self.held.get(&(session.to_owned(), agent.to_owned())).map_or(&[], |held| held.items.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key() -> ConversationKey {
        ("s-1".into(), "claude".into())
    }

    fn item(id: &str, status: &str) -> Value {
        json!({ "id": id, "kind": "tool", "tool": { "name": "Bash", "status": status, "request": format!("r-{id}") } })
    }

    fn event(requests: &mut OpenRequests, id: &str, status: &str) {
        requests.apply(&key(), "conversation.item", &json!({ "item": item(id, status) }));
    }

    fn ids(requests: &OpenRequests) -> Vec<&str> {
        requests.of("s-1", "claude").iter().filter_map(|item| item["id"].as_str()).collect()
    }

    fn waiting() -> HashSet<ConversationKey> {
        HashSet::from([key()])
    }

    #[test]
    fn events_open_and_settle_requests_and_other_items_are_not_kept() {
        let mut requests = OpenRequests::default();
        event(&mut requests, "a", "running");
        assert!(requests.held.is_empty(), "a tool call that asks nothing");
        event(&mut requests, "a", "asking");
        event(&mut requests, "b", "asking");
        assert_eq!(ids(&requests), ["a", "b"]);
        event(&mut requests, "a", "done");
        assert_eq!(ids(&requests), ["b"]);
        requests.apply(&key(), "conversation.changed", &json!({ "status": "blocked" }));
        assert_eq!(ids(&requests), ["b"], "a change with no items says nothing about them");
        requests.apply(&key(), "conversation.changed", &json!({ "items": [item("c", "asking"), item("d", "done")] }));
        assert_eq!(ids(&requests), ["c"]);
    }

    /// The daemon can build its answer before or after an event the app gets during the read.
    #[test]
    fn what_came_during_a_read_wins_over_its_answer() {
        let mut requests = OpenRequests::default();
        assert_eq!(requests.follow(&waiting()), [key()]);
        requests.begin_read(key());
        assert!(requests.follow(&waiting()).is_empty(), "one read at a time");
        event(&mut requests, "a", "done");
        event(&mut requests, "b", "asking");
        requests.end_read(&key(), Some(&json!({ "items": [item("a", "asking"), item("c", "asking")] })));
        assert_eq!(ids(&requests), ["c", "b"]);
        assert!(requests.follow(&waiting()).is_empty(), "read once");
    }

    #[test]
    fn a_gap_asks_for_another_read_and_a_failed_one_waits_for_news() {
        let mut requests = OpenRequests::default();
        requests.begin_read(key());
        requests.lost(|_| true);
        requests.end_read(&key(), Some(&json!({ "items": [item("a", "asking")] })));
        assert_eq!(ids(&requests), ["a"], "shown until the next read");
        assert_eq!(requests.follow(&waiting()), [key()]);

        requests.begin_read(key());
        requests.end_read(&key(), None);
        assert!(requests.follow(&waiting()).is_empty());
        requests.lost(|_| true);
        assert_eq!(requests.follow(&waiting()), [key()]);
    }

    #[test]
    fn an_agent_that_waits_no_more_is_forgotten_and_read_anew_the_next_time() {
        let mut requests = OpenRequests::default();
        requests.begin_read(key());
        requests.end_read(&key(), Some(&json!({ "items": [item("a", "asking")] })));
        assert!(requests.follow(&HashSet::new()).is_empty());
        assert!(ids(&requests).is_empty());
        assert_eq!(requests.follow(&waiting()), [key()]);
    }
}
