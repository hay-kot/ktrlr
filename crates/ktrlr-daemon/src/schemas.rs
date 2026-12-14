//! The JSON Schemas of the files a plugin author writes. Each crate that reads a file makes its schema; this module gathers them,
//! locks them in `api/schemas/` and gives the built-in plugin the checked-in copies.

use serde_json::Value;

/// The file name of each schema and its document.
pub(crate) fn plugin_schemas() -> Vec<(&'static str, Value)> {
    vec![
        ("agent-workspace.schema.json", ::workspaces::schema::agent_workspace_schema()),
        ("skills.schema.json", ::workspaces::schema::skills_schema()),
        ("workflow.schema.json", ::inbox::schema::workflow_schema()),
        ("actions.schema.json", ::inbox::schema::actions_schema()),
        ("template-context.schema.json", ::inbox::schema::template_context_schema()),
        ("ktrlr-plugins.schema.json", ::plugins::schema::index_schema()),
        ("plugin.schema.json", ::plugins::schema::plugin_schema(::workspaces::schema::mcp_server_schema())),
    ]
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use jsonschema::Validator;
    use serde_json::Value;

    use super::plugin_schemas;

    fn lock_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/schemas")
    }

    /// Sorts keys first: another workspace crate turns on serde_json's `preserve_order`, so key order depends on which crates
    /// the build links, and the lock must not.
    fn pretty(document: &Value) -> String {
        let mut document = document.clone();
        document.sort_all_objects();
        let mut text = serde_json::to_string_pretty(&document).unwrap();
        text.push('\n');
        text
    }

    #[test]
    fn the_plugin_schemas_match_their_lock() {
        for (name, document) in plugin_schemas() {
            let locked = std::fs::read_to_string(lock_dir().join(name)).unwrap_or_default().replace("\r\n", "\n");
            assert!(locked == pretty(&document), "{name} changed: run `mise run schemas-update` and review api/schemas/{name}. Plugins in other repos point at these files.");
        }
    }

    #[test]
    #[ignore = "writes api/schemas; run through `mise run schemas-update`"]
    fn update_plugin_schemas() {
        for (name, document) in plugin_schemas() {
            std::fs::write(lock_dir().join(name), pretty(&document)).unwrap();
        }
    }

    /// Every dotted path of a schema's object properties, following `$ref`s into `$defs` and through `anyOf` (an Option).
    fn leaf_paths(schema: &Value, defs: &Value, prefix: &str, out: &mut Vec<String>) {
        let resolved = |node: &Value| match node["$ref"].as_str() {
            Some(reference) => defs[reference.trim_start_matches("#/$defs/")].clone(),
            None => node.clone(),
        };
        let node = resolved(schema);
        let branches = node["anyOf"].as_array().cloned().unwrap_or_default();
        let node = branches.iter().map(resolved).find(|branch| branch["properties"].is_object()).unwrap_or(node);
        match node["properties"].as_object() {
            Some(properties) => {
                for (name, property) in properties {
                    let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
                    leaf_paths(property, defs, &path, out);
                }
            }
            None => out.push(prefix.to_owned()),
        }
    }

    #[test]
    fn the_guide_names_every_field_of_the_template_context() {
        let schema = ::inbox::schema::template_context_schema();
        let mut paths = Vec::new();
        leaf_paths(&schema, &schema["$defs"], "", &mut paths);
        assert!(paths.contains(&"session.repo.web_url".to_owned()) && paths.contains(&"item".to_owned()), "{paths:?}");
        let guide = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults/AGENTS.md")).unwrap();
        let missing: Vec<&String> = paths.iter().filter(|path| !guide.contains(&format!("`{path}`"))).collect();
        assert!(missing.is_empty(), "defaults/AGENTS.md does not name these template fields: {missing:?}");
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugin-lab")
    }

    fn fixture(path: &str) -> String {
        std::fs::read_to_string(fixtures().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn validator(file: &str) -> Validator {
        let (_, document) = plugin_schemas().into_iter().find(|(name, _)| *name == file).unwrap_or_else(|| panic!("no schema {file}"));
        jsonschema::draft202012::new(&document).unwrap_or_else(|e| panic!("{file} is not a schema: {e}"))
    }

    fn yaml(text: &str) -> Value {
        serde_yaml::from_str(text).unwrap()
    }

    fn assert_valid(file: &str, text: &str) {
        let errors: Vec<String> = validator(file).iter_errors(&yaml(text)).map(|e| format!("{} at {}", e, e.instance_path())).collect();
        assert!(errors.is_empty(), "{file} rejects a file the parser reads:\n{}", errors.join("\n"));
    }

    fn assert_invalid(file: &str, text: &str) {
        assert!(!validator(file).is_valid(&yaml(text)), "{file} accepts:\n{text}");
    }

    #[test]
    fn the_fixture_plugin_passes_its_schemas_and_its_parsers() {
        let index = fixture("ktrlr-plugins.yaml");
        assert_valid("ktrlr-plugins.schema.json", &index);
        let parsed = ::plugins::index::parse(&index, Path::new("/home/me")).unwrap();
        assert!(parsed.entries.iter().all(|entry| matches!(entry, ::plugins::Parsed::Good(_))), "{parsed:?}");

        let manifest = fixture("lab/plugin.yaml");
        assert_valid("plugin.schema.json", &manifest);
        let checked = ::plugins::manifest::check(&manifest).unwrap();
        let (provides, problems) = ::plugins::provides::read(&checked);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(provides.inputs.len(), 2);

        let workspace = fixture("lab/workspaces/ops/agent-workspace.yaml");
        assert_valid("agent-workspace.schema.json", &workspace);
        let loaded = ::workspaces::manifest::load_workspace(&fixtures().join("lab/workspaces/ops/agent-workspace.yaml")).unwrap();
        assert_eq!(loaded.schedules.len(), 1);

        let workflow = fixture("lab/workflows/alerts.yaml");
        assert_valid("workflow.schema.json", &workflow);
        ::inbox::workflow::parse("lab:alerts", &workflow).unwrap();

        assert_valid("skills.schema.json", &fixture("lab/skills.yml"));
        let library = ::workspaces::skills::load_skill_library(&fixtures().join("lab/skills.yml")).unwrap();
        assert_eq!(library.packages.len(), 1);

        let actions = fixture("actions.yml");
        assert_valid("actions.schema.json", &actions);
        assert_eq!(::inbox::actions::parse(&actions).unwrap().actions.len(), 2);
    }

    #[test]
    fn files_the_parsers_refuse_fail_their_schemas() {
        let workspace = fixture("lab/workspaces/ops/agent-workspace.yaml");
        assert_invalid("agent-workspace.schema.json", &format!("{workspace}colour: red\n"));
        assert_invalid("agent-workspace.schema.json", &workspace.replace("id: morning", "id: Morning_1"));
        assert_invalid("agent-workspace.schema.json", &workspace.replace("version: 7", "version: 5"));
        // The loader still reads Hive's version 6 and saves it as 7; the schema is of the file ktrlr writes.
        assert_invalid("agent-workspace.schema.json", &workspace.replace("version: 7", "version: 6").replace("permission: ask", "command: claude"));

        let index = fixture("ktrlr-plugins.yaml");
        assert_invalid("ktrlr-plugins.schema.json", &index.replace("    folder: lab\n", "    folder: lab\n    path: /srv/lab\n"));
        assert_invalid("ktrlr-plugins.schema.json", &index.replace("name: lab", "name: ktrlr"));
        assert_invalid("ktrlr-plugins.schema.json", &index.replace("version: 0.1.0", "version: 0.1"));

        let workflow = fixture("lab/workflows/alerts.yaml");
        assert_invalid("workflow.schema.json", &workflow.replace("type: notify", "type: shout"));
        assert_invalid("workflow.schema.json", &workflow.replace("    timeout: 30s\n", ""));
        assert_invalid("workflow.schema.json", &workflow.replace("timeout: 30s", "timeout: soon"));

        let manifest = fixture("lab/plugin.yaml");
        assert_invalid("plugin.schema.json", &format!("name: lab\n{manifest}"));
        assert_invalid("plugin.schema.json", &manifest.replace("type: cron", "type: secret"));
        assert_invalid("plugin.schema.json", &manifest.replace("bin/lab-status", "../lab-status"));
        assert_invalid("plugin.schema.json", &manifest.replace("repo:", "Repo:"));

        let actions = fixture("actions.yml");
        assert_invalid("actions.schema.json", &actions.replace("options: [web, db], ", ""));
        assert_invalid("actions.schema.json", &actions.replace("    command: ./restart.sh \"$KTRLR_INPUT_TARGET\"\n", ""));
        assert_invalid("actions.schema.json", &format!("{actions}launchers: []\n"));
    }

    #[test]
    fn a_refused_file_is_refused_by_the_parser_too() {
        let workspace = fixture("lab/workspaces/ops/agent-workspace.yaml");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-workspace.yaml");
        std::fs::write(&path, workspace.replace("id: morning", "id: Morning_1")).unwrap();
        assert!(::workspaces::manifest::load_workspace(&path).is_err());
        assert!(::plugins::manifest::check("name: lab\n").is_err());
        assert!(::inbox::workflow::parse("w", &fixture("lab/workflows/alerts.yaml").replace("type: notify", "type: shout")).is_err());
    }
}
