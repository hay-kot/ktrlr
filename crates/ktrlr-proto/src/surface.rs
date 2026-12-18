//! What a daemon accepts: its surface (t-duqvynoj, `.hive/design-docs/2026-12-09-daemon-compatibility.html`). A hub
//! compares a remote's surface with a call before it forwards it, so an older remote that lacks an op or an input field
//! is found before the call, not after it ran without the field.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Behavior a client may need to know about that no op or input field shows: an events topic, a new event type, a
/// change in what an existing field does. `hello` sends them as `features`. The list only grows within a generation,
/// and `api/ktrl-ops.json` records it, so removing one fails the catalog lock.
pub const CAPABILITIES: &[&str] = &["events", "inbox", "kv", "memories", "plugins", "reviews", "runs", "sessions", "shares", "tags", "tasks", "terminals"];

/// Every op a daemon serves with the dotted paths of its input fields (`size`, `size.cols`), and its capabilities.
/// Built from the op catalog the daemon was compiled with (`ktrlr_ops::Catalog::surface`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Surface {
    pub ops: BTreeMap<String, Vec<String>>,
    pub capabilities: Vec<String>,
}

impl Surface {
    /// A hash of the surface, sent in `hello`: two builds with one version number but other ops differ in it. Paths and
    /// capabilities hash in sorted order, so their order in the lists does not matter.
    pub fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        for (op, fields) in &self.ops {
            let mut fields: Vec<&String> = fields.iter().collect();
            fields.sort();
            hasher.update(op.as_bytes());
            for field in fields {
                hasher.update(b"\x1f");
                hasher.update(field.as_bytes());
            }
            hasher.update(b"\x1e");
        }
        let mut capabilities: Vec<&String> = self.capabilities.iter().collect();
        capabilities.sort();
        for capability in capabilities {
            hasher.update(b"\x1d");
            hasher.update(capability.as_bytes());
        }
        hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn has_op(&self, op: &str) -> bool {
        self.ops.contains_key(op)
    }

    /// Whether `op` takes the input field at dotted `path`.
    pub fn has_field(&self, op: &str, path: &str) -> bool {
        self.ops.get(op).is_some_and(|fields| fields.iter().any(|f| f == path))
    }

    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// What `params` of a call to `op` sets that this surface lacks: the op itself, or the first input field (sorted)
    /// it does not take. A field under one that names no fields of its own (a free-form map such as `props`) is the
    /// map's content, not a field, so it is never missing. A top-level `op_id` is the call's idempotency key, which
    /// every daemon takes outside the op's schema.
    pub fn missing(&self, op: &str, params: &serde_json::Value) -> Option<Missing> {
        let Some(fields) = self.ops.get(op) else { return Some(Missing::Op) };
        let mut set = Vec::new();
        set_paths(params, "", fields, &mut set);
        set.sort();
        set.into_iter().find(|path| !fields.contains(path)).map(Missing::Field)
    }

    /// The surface without what `spec` names, comma-separated: an op (`session.open`), every op under a prefix
    /// (`memory.*`), or an input field and everything under it (`session.open.resume`). Tests use it to make a daemon
    /// answer as an older one would (`KTRLR_TEST_SURFACE_DROP`).
    pub fn without(mut self, spec: &str) -> Surface {
        for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            if let Some(prefix) = entry.strip_suffix(".*") {
                self.ops.retain(|op, _| !(op == prefix || op.starts_with(&format!("{prefix}."))));
            } else if self.ops.remove(entry).is_none() {
                self.capabilities.retain(|c| c != entry);
                if let Some((op, field)) = split_field(&self.ops, entry) {
                    let nested = format!("{field}.");
                    if let Some(fields) = self.ops.get_mut(&op) {
                        fields.retain(|f| f != &field && !f.starts_with(&nested));
                    }
                }
            }
        }
        self
    }
}

/// What a surface lacks for a call (`Surface::missing`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    Op,
    /// The dotted path of the input field.
    Field(String),
}

/// The dotted paths `value` sets, descending only into objects whose path has listed fields of its own.
fn set_paths(value: &serde_json::Value, prefix: &str, fields: &[String], out: &mut Vec<String>) {
    let Some(object) = value.as_object() else { return };
    for (key, child) in object {
        if prefix.is_empty() && key == OP_ID {
            continue;
        }
        let path = format!("{prefix}{key}");
        let nested = format!("{path}.");
        if fields.iter().any(|f| f.starts_with(&nested)) {
            set_paths(child, &nested, fields, out);
        }
        out.push(path);
    }
}

const OP_ID: &str = "op_id";

/// `session.open.resume` as the op `session.open` and the field `resume`: the longest op name that starts the entry.
fn split_field(ops: &BTreeMap<String, Vec<String>>, entry: &str) -> Option<(String, String)> {
    ops.keys().filter_map(|op| entry.strip_prefix(op.as_str())?.strip_prefix('.').map(|field| (op.clone(), field.to_owned()))).max_by_key(|(op, _)| op.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface() -> Surface {
        Surface {
            ops: BTreeMap::from([("session.open".into(), vec!["session".into(), "resume".into(), "size".into(), "size.cols".into()]), ("memory.add".into(), vec![]), ("memory.list".into(), vec![])]),
            capabilities: vec!["memories".into(), "events".into()],
        }
    }

    #[test]
    fn the_hash_follows_the_content_not_the_order() {
        let mut shuffled = surface();
        shuffled.capabilities.reverse();
        shuffled.ops.get_mut("session.open").unwrap().reverse();
        assert_eq!(surface().hash(), shuffled.hash());
        assert_ne!(surface().hash(), surface().without("session.open.resume").hash());
        assert_eq!(surface().hash().len(), 64);
    }

    #[test]
    fn without_drops_ops_prefixes_fields_and_capabilities() {
        let dropped = surface().without("memory.*, session.open.size, events");
        assert!(!dropped.has_op("memory.add") && !dropped.has_op("memory.list"));
        assert!(dropped.has_field("session.open", "resume") && !dropped.has_field("session.open", "size") && !dropped.has_field("session.open", "size.cols"));
        assert!(!dropped.has_capability("events") && dropped.has_capability("memories"));
        assert!(!surface().without("session.open").has_op("session.open"));
    }

    #[test]
    fn missing_names_the_op_or_the_first_field_the_surface_lacks() {
        let old = surface().without("session.open.resume, memory.add");
        let call = serde_json::json!({"session": "s-1", "resume": "c-1", "size": {"cols": 80}});
        assert_eq!(old.missing("session.open", &call), Some(Missing::Field("resume".into())));
        assert_eq!(surface().missing("session.open", &call), None);
        assert_eq!(old.missing("memory.add", &serde_json::json!({})), Some(Missing::Op));
        assert_eq!(surface().missing("session.open", &serde_json::json!({"size": {"cols": 1, "depth": 2}})), Some(Missing::Field("size.depth".into())));
        assert_eq!(surface().missing("session.open", &serde_json::json!({"session": {"free": 1}})), None, "a field with no fields of its own holds any content");
        assert_eq!(surface().missing("session.open", &serde_json::json!({"op_id": "k"})), None, "the idempotency key is no field");
    }
}
