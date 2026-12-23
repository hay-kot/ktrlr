//! The JSON Schema of `mod.json`, made from the types the app reads it into (`Hint`, the link rules), so the two cannot drift. It is
//! checked in as `api/schemas/mod.schema.json`, beside the daemon's schemas of the other plugin files.

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};

const FILE: &str = "mod.schema.json";

/// A `mod.json` as a whole: the window reads `Hint` from it, and `link_handlers` and `overlay` on their own.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct ModJson {
    #[serde(rename = "$schema")]
    /// The schema an editor checks this file against.
    schema: Option<String>,
    #[serde(flatten)]
    hint: crate::mods::Hint,
    /// The links this mod's `link.js` opens. A rule list without a link.js is a problem.
    link_handlers: Option<Vec<crate::links::RuleSpec>>,
    /// The overlay `mod.open` shows the mod in, as `openOverlay` in ktrlr.d.ts takes it.
    overlay: Option<Overlay>,
}

/// The overlay part of mod.json. The window reads it as loose JSON, so this lists the keys it knows and allows the rest.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct Overlay {
    /// dialog (the default), popup (hung from what opened it, or from the mod's status pill), toast or window.
    #[schemars(extend("enum" = ["dialog", "popup", "toast", "window"]))]
    kind: Option<String>,
    /// Its width in px.
    width: Option<f64>,
    /// Its height in px.
    height: Option<f64>,
    /// Props the mod's copy gets.
    props: Option<serde_json::Map<String, Value>>,
}

fn tidy(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("default").is_some_and(|default| default == &json!([]) || default == &json!(false) || default.is_null()) {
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

/// The schema of `mod.json`.
pub fn mod_schema() -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let mut schema = serde_json::to_value(generator.into_root_schema_for::<ModJson>()).expect("a schema is JSON");
    tidy(&mut schema);
    let object = schema.as_object_mut().expect("a root schema is an object");
    object.insert("$id".into(), json!(format!("https://raw.githubusercontent.com/hay-kot/ktrlr/main/api/schemas/{FILE}")));
    object.insert("title".into(), json!("ktrlr mod"));
    object.insert("description".into(), json!("A mod.json: where a mod first docks, its view kinds, pages, page bar slot, link handlers and overlay. Keys the app does not know are ignored."));
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock_file() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("api/schemas").join(FILE)
    }

    /// Sorts keys first: serde_json's `preserve_order` is on in some builds and not others, and the lock must not follow it.
    fn current() -> String {
        let mut schema = mod_schema();
        schema.sort_all_objects();
        let mut text = serde_json::to_string_pretty(&schema).unwrap();
        text.push('\n');
        text
    }

    #[test]
    fn the_mod_schema_matches_its_lock() {
        let locked = std::fs::read_to_string(lock_file()).unwrap_or_default().replace("\r\n", "\n");
        assert!(locked == current(), "mod.json's types changed: run `mise run schemas-update` and review api/schemas/{FILE}");
    }

    #[test]
    fn a_mod_json_the_guide_shows_reads_as_the_schema_says() {
        let text = r#"{ "place": "right", "size": 320, "slot": "bar", "views": [{ "kind": "notes", "title": "Notes", "icon": "code", "where": ["sessions"] }], "pages": [{ "layout": "board", "group": "Work" }], "link_handlers": [{ "kind": "file", "pattern": "(?i)\\.png$" }], "overlay": { "kind": "popup", "width": 300, "height": 400 } }"#;
        let hint: crate::mods::Hint = serde_json::from_str(text).unwrap();
        assert_eq!((hint.views.len(), hint.pages.len()), (1, 1));
        let schema = mod_schema();
        for key in ["place", "size", "focusable", "feature", "views", "pages", "slot", "slot_width", "slot_size", "link_handlers", "overlay", "$schema"] {
            assert!(schema["properties"].get(key).is_some(), "{key} is missing from the schema");
        }
    }

    #[test]
    #[ignore = "writes api/schemas/mod.schema.json; run through `mise run schemas-update`"]
    fn update_mod_schema() {
        std::fs::write(lock_file(), current()).unwrap();
    }
}
