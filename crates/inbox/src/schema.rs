//! JSON Schemas of `workflows/*.yaml` and `actions.yml`, made from the types the loaders decode into so the two cannot drift, and of
//! the context action templates render over.

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use crate::actions::RawFile;
use crate::context::Context;
use crate::workflow::{RawChat, RawCron, RawDeliver, RawExec, RawGithub, RawNotify, RawScript, RawSession, RawTask, RawWorkflow};

const BASE: &str = "https://raw.githubusercontent.com/hay-kot/ktrlr/main/api/schemas";

fn root<T: JsonSchema>() -> Map<String, Value> {
    let generator = SchemaSettings::draft2020_12().into_generator();
    match serde_json::to_value(generator.into_root_schema_for::<T>()).expect("a schema is JSON") {
        Value::Object(object) => object,
        other => panic!("a root schema is an object, not {other}"),
    }
}

fn describe(schema: &mut Map<String, Value>, file: &str, title: &str, description: &str) {
    schema.insert("$id".into(), json!(format!("{BASE}/{file}")));
    schema.insert("title".into(), json!(title));
    schema.insert("description".into(), json!(description));
}

/// The keys every node has, which `parse_node` takes by hand before the rest goes to the node's type.
fn node_keys() -> (Map<String, Value>, Vec<Value>) {
    let mut properties = Map::new();
    properties.insert(
        "id".into(),
        json!({
            "type": "string",
            "pattern": "^[A-Za-z0-9._-]{1,64}$",
            "description": "Unique in the workflow. Letters, digits, '-', '_' and '.', at most 64 characters. A wire names a node by it."
        }),
    );
    properties.insert(
        "description".into(),
        json!({
            "type": "string",
            "description": "Markdown about the node, for people. The daemon never reads it as anything but text."
        }),
    );
    properties.insert(
        "pos".into(),
        json!({
            "type": "array",
            "items": {"type": "number"},
            "minItems": 2,
            "maxItems": 2,
            "description": "Where the node sits in the workflow editor, as [x, y]."
        }),
    );
    (properties, vec![json!("id"), json!("type")])
}

/// One branch of the node `oneOf`: the node keys, the `type` constant and the keys of the type's struct.
fn node_branch<T: JsonSchema>(type_name: &str) -> Value {
    let mut own = root::<T>();
    let (mut properties, mut required) = node_keys();
    properties.insert("type".into(), json!({"const": type_name}));
    if let Some(Value::Object(fields)) = own.remove("properties") {
        properties.extend(fields);
    }
    if let Some(Value::Array(fields)) = own.remove("required") {
        required.extend(fields);
    }
    json!({
        "type": "object",
        "title": type_name,
        "description": own.remove("description").unwrap_or(Value::Null),
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// The schema of a workflow file.
pub fn workflow_schema() -> Value {
    let mut schema = root::<RawWorkflow>();
    describe(&mut schema, "workflow.schema.json", "ktrlr workflow", "A workflow file in a plugin's workflows/ folder: nodes and the wires between them.");
    let nodes = json!({
        "type": "array",
        "description": "The nodes. A source (github, exec, cron) brings items in, a script filters or routes them, and deliver, notify, chat, session and task act on them.",
        "items": {"oneOf": [
            node_branch::<RawGithub>("github"),
            node_branch::<RawExec>("exec"),
            node_branch::<RawCron>("cron"),
            node_branch::<RawScript>("script"),
            node_branch::<RawDeliver>("deliver"),
            node_branch::<RawNotify>("notify"),
            node_branch::<RawChat>("chat"),
            node_branch::<RawSession>("session"),
            node_branch::<RawTask>("task"),
        ]},
    });
    let properties = schema.get_mut("properties").and_then(Value::as_object_mut).expect("a workflow has properties");
    properties.insert("nodes".into(), nodes);
    properties.insert("description".into(), json!({"type": "string", "description": "Markdown about the workflow, for people."}));
    schema.insert("required".into(), json!(["nodes"]));
    Value::Object(schema)
}

/// The schema of what an action's templates render over: `session`, `item`, `inputs` and `machine`.
pub fn template_context_schema() -> Value {
    let mut schema = root::<Context>();
    describe(
        &mut schema,
        "template-context.schema.json",
        "ktrlr action template context",
        "The values an action's templates (launch-session remote, workspace and prompt) render over, such as {{ session.repo.web_url }}.",
    );
    Value::Object(schema)
}

/// The schema of `actions.yml`.
pub fn actions_schema() -> Value {
    let mut schema = root::<RawFile>();
    describe(&mut schema, "actions.schema.json", "ktrlr actions", "An actions.yml: the commands and session launches a person runs on an inbox item, on a session or from the status bar.");
    if let Some(action) = schema.get_mut("$defs").and_then(|defs| defs.get_mut("RawAction")).and_then(Value::as_object_mut) {
        action.insert("required".into(), json!(["id", "label", "type"]));
        action.insert(
            "allOf".into(),
            json!([
                {"if": {"properties": {"type": {"const": "shell"}}, "required": ["type"]}, "then": {"oneOf": [{"required": ["command"]}, {"required": ["args"]}]}},
                {"if": {"properties": {"type": {"const": "launch-session"}}, "required": ["type"]}, "then": {"oneOf": [{"required": ["remote"]}, {"required": ["workspace"]}]}},
                {"if": {"properties": {"type": {"const": "open"}}, "required": ["type"]}, "then": {"required": ["url"]}},
            ]),
        );
    }
    if let Some(input) = schema.get_mut("$defs").and_then(|defs| defs.get_mut("RawInput")).and_then(Value::as_object_mut) {
        input.insert("required".into(), json!(["name", "label", "type"]));
        input.insert(
            "allOf".into(),
            json!([
                {"if": {"properties": {"type": {"const": "select"}}, "required": ["type"]}, "then": {"required": ["options"]}},
            ]),
        );
    }
    Value::Object(schema)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow;

    #[test]
    fn a_node_branch_carries_the_node_keys_and_the_keys_of_its_type() {
        let schema = workflow_schema();
        let branches = schema["properties"]["nodes"]["items"]["oneOf"].as_array().unwrap();
        let names: Vec<&str> = branches.iter().map(|branch| branch["properties"]["type"]["const"].as_str().unwrap()).collect();
        assert_eq!(names, ["github", "exec", "cron", "script", "deliver", "notify", "chat", "session", "task"]);
        let exec = &branches[1];
        assert_eq!(exec["required"], json!(["id", "type", "command", "timeout"]));
        assert_eq!(exec["additionalProperties"], false);
    }

    #[test]
    fn the_numbers_in_the_schema_are_the_parser_limits() {
        let schema = workflow_schema();
        let branches = schema["properties"]["nodes"]["items"]["oneOf"].as_array().unwrap();
        let limit = &branches[0]["properties"]["limit"];
        assert_eq!((limit["minimum"].as_u64(), limit["maximum"].as_u64()), (Some(1), Some(workflow::MAX_LIMIT as u64)));
        assert_eq!(branches[1]["properties"]["env"]["maxProperties"].as_u64(), Some(workflow::MAX_EXEC_ENV as u64));
        assert_eq!(branches[3]["properties"]["outputs"]["maximum"].as_u64(), Some(flows::MAX_OUTPUTS as u64));
        for at in [6, 7] {
            assert_eq!(branches[at]["properties"]["max_live"]["maximum"].as_u64(), Some(crate::start::MAX_LIVE as u64));
        }
    }
}
