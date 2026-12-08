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

/// Reads `<folder>/plugin.yaml`: `Ok(None)` when there is none, the document as JSON when it passes, a problem when it does not.
pub fn read(folder: &Path) -> Result<Option<Value>, Problem> {
    let file = folder.join(MANIFEST_FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(problem(format!("cannot read {}: {e}", file.display()))),
    };
    check(&text).map(Some)
}

/// Checks the text of a `plugin.yaml`. An empty file (or only comments) is an empty manifest.
pub fn check(text: &str) -> Result<Value, Problem> {
    let document: Yaml = serde_yaml::from_str(text).map_err(|e| problem(format!("not valid YAML: {e}")))?;
    let map = match document {
        Yaml::Null => return Ok(Value::Object(Default::default())),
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
    serde_json::to_value(&map).map_err(|e| problem(format!("cannot read it as data: {e}")))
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
        assert_eq!(check("# nothing yet\n").unwrap(), serde_json::json!({}));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Ok(None));
        std::fs::write(dir.path().join(MANIFEST_FILE), "schema: 1\n").unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap()["schema"], 1);
    }
}
