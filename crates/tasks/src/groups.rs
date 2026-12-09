//! Declared tag namespaces: the order and labels of the values a namespace takes, so a list or a board of
//! `stage/*` tags shows its lanes in the order the person or the orchestrator set.

use ktrlr_kernel::tags::MAX_LENGTH;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::TaskError;

/// One value of a declared namespace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupValue {
    /// The part of the tag after the namespace and the slash, in lowercase: `doing` for `stage/doing`.
    pub value: String,
    /// What a list shows for it. Absent: the value as a task spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A namespace with its values in the order to show them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskGroup {
    /// The part of a tag before its first slash, in lowercase.
    pub namespace: String,
    pub values: Vec<GroupValue>,
}

fn invalid(message: String) -> TaskError {
    TaskError::Invalid(message)
}

fn clean_part(what: &str, part: &str) -> Result<String, TaskError> {
    let part = part.trim();
    if part.is_empty() {
        return Err(invalid(format!("a {what} is empty")));
    }
    if part.contains(['/', ',']) || part.chars().any(char::is_control) {
        return Err(invalid(format!("{what} {part:?} contains a slash, a comma or a control character")));
    }
    Ok(part.to_lowercase())
}

/// The namespace as the store keys it: trimmed and lowercase. A namespace never holds a slash, because a tag's namespace ends at its first one.
pub fn clean_namespace(namespace: &str) -> Result<String, TaskError> {
    clean_part("namespace", namespace)
}

/// Checks a namespace and its values, and answers them as the store keeps them: lowercase values, each with the label the caller gave or else the spelling it gave when that was not lowercase.
/// `namespace/value` must fit in a tag (40 characters), and no two values may differ only by case.
pub fn check_group(namespace: &str, values: &[GroupValue]) -> Result<TaskGroup, TaskError> {
    let namespace = clean_namespace(namespace)?;
    if values.is_empty() {
        return Err(invalid("give at least one value; delete the namespace to remove it".into()));
    }
    let mut out: Vec<GroupValue> = Vec::with_capacity(values.len());
    for entry in values {
        let spelled = entry.value.trim();
        let value = clean_part("value", spelled)?;
        let length = namespace.chars().count() + 1 + value.chars().count();
        if length > MAX_LENGTH {
            return Err(invalid(format!("{namespace}/{value} is {length} characters; a tag holds at most {MAX_LENGTH}")));
        }
        if out.iter().any(|seen| seen.value == value) {
            return Err(invalid(format!("value {value:?} is given twice; values compare without case")));
        }
        let label = entry.label.as_deref().map(str::trim).filter(|label| !label.is_empty());
        if label.is_some_and(|label| label.chars().any(char::is_control)) {
            return Err(invalid(format!("the label of {value:?} contains a control character")));
        }
        let label = label.map(str::to_owned).or_else(|| (spelled != value).then(|| spelled.to_owned()));
        out.push(GroupValue { value, label });
    }
    Ok(TaskGroup { namespace, values: out })
}
