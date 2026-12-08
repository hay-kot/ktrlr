//! JSON Schemas of `ktrlr-plugins.yaml` and `plugin.yaml`. Both files are read by hand, so the schemas are written by hand too: the
//! tests tie their key lists to the parsers' own, and `ktrlr-daemon` checks fixtures against the schemas and the parsers together.

use serde_json::{Value, json};

use crate::SCHEMA;
use crate::provides::InputType;

const BASE: &str = "https://raw.githubusercontent.com/hay-kot/ktrlr/main/api/schemas";
const DRAFT: &str = "https://json-schema.org/draft/2020-12/schema";
const NAME_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";
const KEY_PATTERN: &str = "^[a-z][a-z0-9_]*$";
/// semver.org's own expression for MAJOR.MINOR.PATCH with optional pre-release and build parts.
const VERSION_PATTERN: &str = r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-((0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)(\.(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*))*))?(\+([0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*))?$";

fn entry_properties() -> Value {
    json!({
        "name": {
            "type": "string",
            "pattern": NAME_PATTERN,
            "not": {"const": crate::index::BUILT_IN},
            "description": "The plugin's name: lowercase letters, digits and single hyphens. Unique in the index. \"ktrlr\" is the built-in plugin's, and \"scratch\" is only for the collection's default plugin."
        },
        "title": {
            "type": "string",
            "pattern": "\\S",
            "description": "The name people read for the plugin, such as \"Home Lab\": Settings, toasts and `ktrl plugin list`. Default: the id. Changing it moves nothing, since every op and key still takes the id: rename a plugin here, never in name. Two plugins may share a title."
        },
        "folder": {
            "type": "string",
            "minLength": 1,
            "description": "The plugin's folder inside the collection, relative, with no '..'. Give folder or path, not both."
        },
        "path": {
            "type": "string",
            "minLength": 1,
            "description": "A plugin folder anywhere on the machine: an absolute path, or one that starts with '~'. Give folder or path, not both."
        },
        "description": {
            "type": "string",
            "minLength": 1,
            "pattern": "\\S",
            "description": "One line that says what the plugin is for. Required, not blank."
        },
        "version": {
            "type": ["string", "null"],
            "pattern": VERSION_PATTERN,
            "description": "MAJOR.MINOR.PATCH, with optional -pre and +build parts. Quote it: an unquoted 1.0 is a number, not a version."
        },
        "renamed_from": {
            "type": ["array", "null"],
            "items": {"type": "string", "pattern": NAME_PATTERN},
            "description": "Earlier ids of this plugin. ktrlr checks and keeps them but does not read them yet: renaming an id moves none of the state keyed by the old one."
        }
    })
}

/// The schema of `ktrlr-plugins.yaml`.
pub fn index_schema() -> Value {
    json!({
        "$schema": DRAFT,
        "$id": format!("{BASE}/ktrlr-plugins.schema.json"),
        "title": "ktrlr plugin collection",
        "description": "A ktrlr-plugins.yaml: the one list of the plugins in a collection. A bad entry is a problem on that entry and the others still load.",
        "type": "object",
        "additionalProperties": false,
        "required": ["schema", "name"],
        "properties": {
            "schema": {"const": SCHEMA, "description": "The file's schema version. Must be 1."},
            "name": {
                "type": "string",
                "pattern": NAME_PATTERN,
                "description": "The collection's name: lowercase letters, digits and single hyphens."
            },
            "default": {
                "type": ["string", "null"],
                "pattern": NAME_PATTERN,
                "description": "The plugin that a bare id points at. It must name an entry of plugins."
            },
            "plugins": {
                "type": ["array", "null"],
                "items": {"$ref": "#/$defs/entry"},
                "description": "The plugins of the collection."
            }
        },
        "$defs": {
            "entry": {
                "type": "object",
                "description": "One plugin of the collection.",
                "additionalProperties": false,
                "required": ["name", "description"],
                "oneOf": [{"required": ["folder"]}, {"required": ["path"]}],
                "properties": entry_properties()
            }
        }
    })
}

fn relative_path() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "not": {"pattern": r"^/|\\|//|/$|(^|/)\.{1,2}(/|$)"},
        "description": "A relative path written with '/': no leading '/', no '\\', no empty part, no '.' or '..'."
    })
}

fn input() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["type"],
        "description": "One value each machine sets. A secret takes no default and is kept in the machine's secret store: set it with `ktrl plugin secret set`. For the other types the default must match the type.",
        "properties": {
            "type": {"enum": InputType::NAMES, "description": "string, number, bool, cron (a cron expression) or secret."},
            "title": {"type": ["string", "null"], "description": "The name people see."},
            "about": {"type": ["string", "null"], "description": "One line under the title in Settings: what the input is for."},
            "default": {"description": "The value when a machine sets none. Must match type, and options, min and max when given. A secret has none."},
            "options": {"type": ["array", "null"], "minItems": 1, "uniqueItems": true, "description": "The only values a string or number input takes, in the order Settings lists them."},
            "min": {"type": ["number", "null"], "description": "The smallest value a number input takes."},
            "max": {"type": ["number", "null"], "description": "The largest value a number input takes."}
        },
        "allOf": [
            {"if": {"properties": {"type": {"const": "string"}}, "required": ["type"]}, "then": {"properties": {"default": {"type": ["string", "null"]}, "options": {"items": {"type": "string"}}, "min": {"type": "null"}, "max": {"type": "null"}}}},
            {"if": {"properties": {"type": {"const": "cron"}}, "required": ["type"]}, "then": {"properties": {"default": {"type": ["string", "null"]}, "options": {"type": "null"}, "min": {"type": "null"}, "max": {"type": "null"}}}},
            {"if": {"properties": {"type": {"const": "number"}}, "required": ["type"]}, "then": {"properties": {"default": {"type": ["number", "null"]}, "options": {"items": {"type": "number"}}}}},
            {"if": {"properties": {"type": {"const": "bool"}}, "required": ["type"]}, "then": {"properties": {"default": {"type": ["boolean", "null"]}, "options": {"type": "null"}, "min": {"type": "null"}, "max": {"type": "null"}}}},
            {"if": {"properties": {"type": {"const": "secret"}}, "required": ["type"]}, "then": {"properties": {"default": {"type": "null"}, "options": {"type": "null"}, "min": {"type": "null"}, "max": {"type": "null"}}}}
        ]
    })
}

/// The schema of `plugin.yaml`. `mcp_server` is the schema of one MCP server, which the workspaces crate owns.
pub fn plugin_schema(mcp_server: Value) -> Value {
    json!({
        "$schema": DRAFT,
        "$id": format!("{BASE}/plugin.schema.json"),
        "title": "ktrlr plugin",
        "description": "A plugin.yaml: what a plugin needs and declares for each machine to bind. The plugin's name, description and version belong in the collection's ktrlr-plugins.yaml, not here.",
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "schema": {"const": SCHEMA, "description": "The file's schema version. Must be 1 when given."},
            "requires": {
                "type": ["object", "null"],
                "additionalProperties": false,
                "description": "What the plugin needs. A ktrlr outside the range keeps the plugin from loading. A missing plugin is a problem row that says how to install it.",
                "properties": {
                    "ktrlr": {"type": ["string", "null"], "description": "A version range for ktrlr, such as \">=0.2.0\"."},
                    "plugins": {
                        "type": ["array", "null"],
                        "items": {"type": "string", "pattern": "^[a-z0-9]+(-[a-z0-9]+)*(@.+)?$"},
                        "description": "Plugins needed beside this one: a name, or name@source such as feed@hay-kot so a machine without it can offer the install."
                    }
                }
            },
            "inputs": {
                "type": ["object", "null"],
                "propertyNames": {"pattern": KEY_PATTERN},
                "additionalProperties": {"$ref": "#/$defs/input"},
                "description": "Values each machine sets, by key: a lowercase letter, then lowercase letters, digits and '_'. A workflow reads one as $inputs.<key>, and a process gets it as KTRLR_INPUT_<KEY>."
            },
            "inboxes": {
                "type": ["array", "null"],
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["key", "title"],
                    "properties": {
                        "key": {"type": "string", "pattern": KEY_PATTERN, "description": "Unique in inboxes. A workflow's deliver node names it as $inbox.<key>."},
                        "title": {"type": "string", "minLength": 1, "description": "The inbox's name."},
                        "folder": {"type": ["string", "null"], "description": "The title of the folder the inbox sits in. Missing: the top level."}
                    }
                },
                "description": "Inboxes the plugin delivers to. Each machine binds a key to an inbox of its own."
            },
            "drive": {
                "type": ["array", "null"],
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["key", "project"],
                    "properties": {
                        "key": {"type": "string", "pattern": KEY_PATTERN, "description": "Unique in drive."},
                        "project": {"$ref": "#/$defs/relative_path", "description": "A Drive project of the machine, such as shared or workspaces/<name>."},
                        "path": {"anyOf": [{"$ref": "#/$defs/relative_path"}, {"type": "null"}], "description": "A folder inside the project, with no '..' and no leading '/'."}
                    }
                },
                "description": "Drive folders the plugin writes to."
            },
            "bin": {
                "type": ["array", "null"],
                "items": {"$ref": "#/$defs/relative_path", "description": "An executable file in the plugin's folder, such as bin/tool."},
                "description": "Executables in the plugin's folder that the plugin's processes, and the chats of workspaces that use it, find on PATH. Each must be an executable file, and two may not share a file name."
            },
            "mcps": {
                "type": ["object", "null"],
                "additionalProperties": {"$ref": "#/$defs/McpServer"},
                "description": "MCP servers the plugin defines, by name. A workspace lists one under mcps, as <plugin>:<name> from another plugin."
            },
            "workspaces": {
                "description": "Reserved for per-workspace extras; ktrlr reads nothing here yet."
            }
        },
        "$defs": {
            "input": input(),
            "relative_path": relative_path(),
            "McpServer": mcp_server
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::ENTRY_KEYS;
    use crate::manifest::ALLOWED;

    fn keys(value: &Value) -> Vec<String> {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn the_entry_schema_has_exactly_the_keys_the_index_parser_allows() {
        assert_eq!(keys(&index_schema()["$defs"]["entry"]["properties"]), sorted(&ENTRY_KEYS));
    }

    #[test]
    fn the_plugin_schema_has_exactly_the_keys_the_manifest_parser_allows() {
        assert_eq!(keys(&plugin_schema(json!({}))["properties"]), sorted(&ALLOWED));
    }

    #[test]
    fn the_input_types_are_the_ones_the_parser_reads() {
        let schema = plugin_schema(json!({}));
        let listed: Vec<&str> = schema["$defs"]["input"]["properties"]["type"]["enum"].as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
        assert_eq!(listed, InputType::NAMES);
        for name in InputType::NAMES {
            assert_eq!(InputType::parse(name).map(InputType::name), Some(name));
        }
        assert_eq!(InputType::parse("clock"), None);
    }
}
