//! JSON Schemas of the files a plugin author writes here, made from the types the loaders decode into so the two cannot drift.

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};

const BASE: &str = "https://raw.githubusercontent.com/hay-kot/ktrlr/main/api/schemas";

/// Turns the derived schema into a document. serde's `default` on a field the loader then requires would show as a default value, and
/// doc comments keep their line breaks, so both are cleaned up here.
fn tidy(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("default").is_some_and(|default| matches!(default, Value::String(text) if text.is_empty()) || default == &json!([]) || default == &json!({}) || default == &json!(0)) {
                object.remove("default");
            }
            for (key, child) in object.iter_mut() {
                match child {
                    Value::String(text) if key == "description" => *text = text.split_whitespace().collect::<Vec<_>>().join(" "),
                    _ => tidy(child),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(tidy),
        _ => {}
    }
}

/// Lists `keys` as required at `pointer`. The loader rejects an empty value for these, which serde's `default` hides from the derive.
fn require(schema: &mut Value, pointer: &str, keys: &[&str]) {
    schema.pointer_mut(pointer).expect("the schema has this object").as_object_mut().expect("an object schema").insert("required".into(), json!(keys));
}

fn document<T: JsonSchema>(file: &str, title: &str, description: &str) -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let mut schema = serde_json::to_value(generator.into_root_schema_for::<T>()).expect("a schema is JSON");
    tidy(&mut schema);
    let object = schema.as_object_mut().expect("a root schema is an object");
    object.insert("$id".into(), json!(format!("{BASE}/{file}")));
    object.insert("title".into(), json!(title));
    object.insert("description".into(), json!(description));
    schema
}

/// The schema of `agent-workspace.yaml`.
pub fn agent_workspace_schema() -> Value {
    let mut schema =
        document::<crate::manifest::Workspace>("agent-workspace.schema.json", "ktrlr agent workspace", "An agent-workspace.yaml: one agent workspace in a plugin's workspaces/<name>/ folder.");
    require(&mut schema, "", &["version", "name"]);
    require(&mut schema, "/$defs/Schedule", &["id", "cron", "prompt"]);
    schema
}

/// The schema of `skills.yml`.
pub fn skills_schema() -> Value {
    let mut schema = document::<crate::skills::SkillLibrary>("skills.schema.json", "ktrlr skill packages", "A skills.yml: the skill packages a plugin's workspaces can enable.");
    require(&mut schema, "", &["version"]);
    require(&mut schema, "/$defs/SkillPackage", &["include"]);
    schema
}

/// The schema of one MCP server, as `plugin.yaml` `mcps` and a workspace's `mcp_servers` hold it.
pub fn mcp_server_schema() -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let mut schema = serde_json::to_value(generator.into_root_schema_for::<crate::library::McpServer>()).expect("a schema is JSON");
    tidy(&mut schema);
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_schema_has_the_keys_the_loader_decodes() {
        let schema = agent_workspace_schema();
        let mut keys: Vec<&str> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["agent", "context", "mcp_servers", "mcps", "name", "permission", "schedules", "skills", "version"]);
        assert_eq!(schema["additionalProperties"], false);
    }
}
