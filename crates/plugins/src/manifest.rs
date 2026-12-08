//! The optional `plugin.yaml` of a plugin folder. This slice checks its shape only: the values of its keys belong to the slices that
//! use them (inputs, inboxes, Drive folders, `bin`, MCP servers, workspace extras).

use std::path::Path;

use serde_json::Value;
use serde_yaml::Value as Yaml;

use crate::problem::{Problem, kind};
use crate::{MANIFEST_FILE, SCHEMA};

pub(crate) const ALLOWED: [&str; 8] = ["schema", "requires", "inputs", "inboxes", "drive", "bin", "mcps", "workspaces"];
/// What the collection's index says about a plugin, so one file says what a plugin is called.
const INDEX_ONLY: [&str; 4] = ["id", "name", "description", "version"];

fn problem(message: impl Into<String>) -> Problem {
    Problem::new(kind::PLUGIN_YAML, format!("{MANIFEST_FILE}: {}", message.into()))
}

/// A `plugin.yaml` that passed [`check`]: the document as JSON, which derefs to it, and the keys of `inputs` in the order the file
/// writes them. The JSON object keeps no order of its own unless some crate in the build turns on serde_json's `preserve_order`,
/// and the daemon's build does not, so the order is carried beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub document: Value,
    pub input_order: Vec<String>,
}

impl std::ops::Deref for Manifest {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.document
    }
}

/// Reads `<folder>/plugin.yaml`: `Ok(None)` when there is none, the document when it passes, a problem when it does not.
pub fn read(folder: &Path) -> Result<Option<Manifest>, Problem> {
    let file = folder.join(MANIFEST_FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(problem(format!("cannot read {}: {e}", file.display()))),
    };
    check(&text).map(Some)
}

/// Checks the text of a `plugin.yaml`. An empty file (or only comments) is an empty manifest.
pub fn check(text: &str) -> Result<Manifest, Problem> {
    let document: Yaml = serde_yaml::from_str(text).map_err(|e| problem(format!("not valid YAML: {e}")))?;
    let map = match document {
        Yaml::Null => return Ok(Manifest { document: Value::Object(Default::default()), input_order: Vec::new() }),
        Yaml::Mapping(map) => map,
        _ => return Err(problem("must be a YAML mapping")),
    };
    match map.get("schema") {
        None => {}
        Some(Yaml::Number(n)) if n.as_u64() == Some(SCHEMA) => {}
        Some(other) => return Err(problem(format!("unknown schema {}: this ktrlr reads schema {SCHEMA}", serde_json::to_string(other).unwrap_or_default()))),
    }
    for key in map.keys() {
        let Some(key) = key.as_str() else { return Err(problem("keys must be words")) };
        if INDEX_ONLY.contains(&key) {
            return Err(problem(format!("{key} belongs in the collection index, not here")));
        }
        if !ALLOWED.contains(&key) {
            return Err(problem(format!("unknown key {key:?}: plugin.yaml has {}", ALLOWED.join(", "))));
        }
    }
    let input_order = match map.get("inputs") {
        Some(Yaml::Mapping(inputs)) => inputs.keys().filter_map(Yaml::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let document = serde_json::to_value(&map).map_err(|e| problem(format!("cannot read it as data: {e}")))?;
    Ok(Manifest { document, input_order })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_with_only_allowed_keys_passes_and_comes_back_as_json() {
        let text = "schema: 1\nrequires:\n  ktrlr: \">=0.2.0\"\nmcps:\n  grafana:\n    command: uvx\nworkspaces:\n  ops: { hidden: true }\n";
        let manifest = check(text).unwrap();
        assert_eq!(manifest["requires"]["ktrlr"], ">=0.2.0");
        assert_eq!(manifest["workspaces"]["ops"]["hidden"], true);
    }

    #[test]
    fn the_input_keys_keep_the_order_the_file_writes_them_in() {
        let manifest = check("inputs:\n  zone: { type: string }\n  api_key: { type: secret }\n  days: { type: number }\n").unwrap();
        assert_eq!(manifest.input_order, ["zone", "api_key", "days"]);
    }

    #[test]
    fn a_manifest_that_breaks_the_shape_is_a_plugin_yaml_problem() {
        for (text, reason) in [
            ("- a", "mapping"),
            ("a: [", "not valid YAML"),
            ("schema: 2\n", "unknown schema"),
            ("schema: one\n", "unknown schema"),
            ("name: x\n", "name belongs in the collection index"),
            ("version: 1.0.0\n", "version belongs in the collection index"),
            ("description: x\n", "description belongs"),
            ("id: x\n", "id belongs"),
            ("colour: red\n", "unknown key \"colour\""),
        ] {
            let problem = check(text).unwrap_err();
            assert_eq!(problem.kind, "plugin_yaml");
            assert!(problem.message.contains(reason), "{text:?}: {}", problem.message);
        }
    }

    #[test]
    fn an_empty_or_missing_manifest_is_fine() {
        assert_eq!(check("# nothing yet\n").unwrap().document, serde_json::json!({}));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Ok(None));
        std::fs::write(dir.path().join(MANIFEST_FILE), "schema: 1\n").unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap()["schema"], 1);
    }
}
