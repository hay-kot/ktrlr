//! Ids a client got from a reply come back as inputs. Replies name this
//! daemon's own records `local/<id>`, and a bare id also means this machine
//! (Hayden, approval #15), so both forms reach the handlers as the bare id
//! their store holds.

use serde_json::Value;

/// Input fields of session, run and task ops that hold a record id or a session reference.
const ID_FIELDS: &[&str] = &[
    "id",
    "session",
    "run",
    "parent_id",
    "epic_id",
    "session_id",
    "task_id",
    "run_id",
    "batch_id",
    "retry_of",
    "add_blocker",
    "remove_blocker",
    "assign_session",
    "item_id",
    "review",
    "comment",
    "parent",
    "item",
    "inbox",
    "folder",
    "workflow",
];
/// Input fields that hold a list of them.
const ID_LISTS: &[&str] = &["sessions", "ids"];

/// Only a plain id loses its `local/`. A rest with a slash is a session name (`local/fix/menu`), which the router's `split` reads
/// as this machine's, and must stay that way: stripping `local/cee/s-1` would let a hub's forward reach on to machine `cee` (#165).
pub(super) fn own(id: &str) -> Option<&str> {
    id.strip_prefix("local/").filter(|rest| !rest.is_empty() && !rest.contains('/'))
}

fn strip(value: &mut Value) {
    if let Some(rest) = value.as_str().and_then(own).map(str::to_owned) {
        *value = Value::String(rest);
    }
}

/// Makes `params` name this machine's records by their bare id. Ids of another machine (`box/s-1a2b`) stay for the router.
pub(crate) fn normalize(method: &str, params: &mut Value) {
    let Some(object) = params.as_object_mut() else {
        return;
    };
    if [
        "session.",
        "run.",
        "task.",
        "review.",
        "inbox.",
        "inbox_item.",
        "inbox_folder.",
        "workflow.",
        "action.",
        "drive.",
    ]
    .iter()
    .any(|family| method.starts_with(family))
    {
        for field in ID_FIELDS {
            if let Some(value) = object.get_mut(*field) {
                strip(value);
            }
        }
        for field in ID_LISTS {
            for value in object.get_mut(*field).and_then(Value::as_array_mut).into_iter().flatten() {
                strip(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::normalize;

    fn normalized(method: &str, params: serde_json::Value) -> serde_json::Value {
        let mut params = params;
        normalize(method, &mut params);
        params
    }

    #[test]
    fn local_ids_reach_the_handlers_bare_and_other_machines_ids_stay() {
        let params = json!({"id": "local/t-1", "parent_id": "local/t-2", "add_blocker": "box/t-3", "sessions": ["local/s-1", "s-2"], "title": "local/not-an-id"});
        assert_eq!(
            normalized("task.update", params),
            json!({"id": "t-1", "parent_id": "t-2", "add_blocker": "box/t-3", "sessions": ["s-1", "s-2"], "title": "local/not-an-id"})
        );
        assert_eq!(
            normalized("session.show", json!({"session": "local/fix/menu"})),
            json!({"session": "local/fix/menu"}),
            "a name with a slash is the router's"
        );
        assert_eq!(
            normalized("session.show", json!({"session": "local/cee/s-1"})),
            json!({"session": "local/cee/s-1"}),
            "never a way on to another machine"
        );
        assert_eq!(
            normalized("workspace.show", json!({"id": "local/workspace/same"})),
            json!({"id": "local/workspace/same"}),
            "workspace ids keep their form"
        );
        assert_eq!(
            normalized("session.show", json!({"session": "local/"})),
            json!({"session": "local/"})
        );
        assert_eq!(
            normalized(
                "inbox.update",
                json!({"inbox": "local/in-1", "folder": "box/fo-2"})
            ),
            json!({"inbox": "in-1", "folder": "box/fo-2"}),
            "inbox and folder ids are records too"
        );
        assert_eq!(
            normalized("workflow.get", json!({"workflow": "local/wf-1"})),
            json!({"workflow": "wf-1"})
        );
    }
}
