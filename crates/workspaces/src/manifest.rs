//! `agent-workspace.yaml`.

use std::fs;
use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::Error;
use ktrlr_kernel::cron::Cron;
use crate::template;
use crate::yamlx::{decode, null_default};

/// Hive's manifest version. Files at another version are refused: Hive
/// migrates them on load, and this crate does not.
pub const WORKSPACE_VERSION: u32 = 6;

/// What a schedule does with a fire that came due while nothing was running.
/// The YAML key is Hive's `on_missed`; `run` is the default and is not
/// written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnMissed {
    #[default]
    Run,
    Skip,
}

/// One `schedules:` entry. The key names are Hive's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "One scheduled prompt: ktrlr starts a chat in this workspace and sends the prompt each time the cron expression fires.")]
pub struct Schedule {
    /// Unique in the workspace. Lowercase letters, digits and hyphens, starting with a letter or digit.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(extend("pattern" = "^[a-z0-9][a-z0-9-]*$"))]
    pub id: String,
    /// The title to show. The id when empty.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub name: String,
    /// Five fields (minute hour day-of-month month day-of-week), or @hourly, @daily, @weekly, @monthly, @yearly, @annually or @midnight.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(extend("minLength" = 1))]
    pub cron: String,
    /// What the agent receives when the schedule fires. Required, not blank.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(extend("minLength" = 1))]
    pub prompt: String,
    /// A disabled schedule never fires.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<bool>")]
    pub disabled: bool,
    /// What to do with a fire that came due while nothing was running: run it once (default) or skip it.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<OnMissed>")]
    pub on_missed: OnMissed,
}

impl Schedule {
    /// The name to show: the id when no name is set. The file keeps the name
    /// empty, so a display name is never written back.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        let id = &self.id;
        if id.is_empty() {
            return Err(invalid("schedule: id is required"));
        }
        if !valid_schedule_id(id) {
            return Err(invalid(format!(
                "schedule {}: id must be lowercase letters, digits and hyphens",
                crate::gocompat::go_quote(id)
            )));
        }
        Cron::parse(&self.cron).map_err(|e| {
            invalid(format!("schedule {}: {e}", crate::gocompat::go_quote(id)))
        })?;
        if self.prompt.trim().is_empty() {
            return Err(invalid(format!(
                "schedule {}: prompt is required",
                crate::gocompat::go_quote(id)
            )));
        }
        Ok(())
    }
}

/// Hive's `^[a-z0-9][a-z0-9-]*$`.
fn valid_schedule_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// One `agent-workspace.yaml`. `dir` is the directory name under the root,
/// the identity a session record stores, so a record survives a machine
/// whose root is somewhere else.
///
/// Writing goes through `write::write_workspace`, which edits the existing
/// document: serializing this type alone would lose keys this build does not
/// know.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "One agent workspace: how to start its agent, which MCP servers and skill packages it loads, its standing context and its schedules.")]
pub struct Workspace {
    #[serde(skip)]
    pub dir: String,
    /// The manifest version. Must be 6; ktrlr refuses any other.
    #[serde(default)]
    #[schemars(extend("const" = 6))]
    pub version: u32,
    /// The title people see. Required, not empty.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(extend("minLength" = 1))]
    pub name: String,
    /// The whole invocation that starts the agent, a Go-template subset. Supported:
    /// {{ .Dir }}, {{ .MCPConfig }}, {{ .SessionID }}, {{ .Resume }}, {{ .Prompt }}, the `| shq` filter (shell quoting) and
    /// if/else/end. A workspace with schedules needs a command that passes the prompt: {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}.
    /// Copy a preset from `ktrl workspace library`.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(extend("minLength" = 1))]
    pub command: String,
    /// The MCP servers it loads: a bare name (its own `mcp_servers`, then its plugin's, then the shipped catalogue) or
    /// `<plugin>:<server>` for another plugin's. No duplicates, no empty entries.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<Vec<String>>")]
    pub mcps: Vec<String>,
    /// Servers only this workspace defines, in the shape of `mcps.yaml` entries, by name. A bad one is a problem of this workspace
    /// when it loads that server, not a broken manifest.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<std::collections::BTreeMap<String, crate::library::McpServer>>")]
    pub mcp_servers: std::collections::BTreeMap<String, crate::library::McpServer>,
    /// Skill package names defined in `skills.yml`, not individual skills: the unit a workspace enables is the package.
    /// Use `<plugin>:<package>` for another plugin's. No duplicates, no empty entries.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<Vec<String>>")]
    pub skills: Vec<String>,
    /// The user's standing prose for the agent, rendered at the end of the generated `AGENTS.gen.md`.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub context: String,
    /// Prompts ktrlr sends on a cron schedule. Needs a command that passes the prompt.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<Vec<Schedule>>")]
    pub schedules: Vec<Schedule>,
}

impl Workspace {
    /// Checks the fields the workspace owns directly.
    pub fn validate(&self) -> Result<(), Error> {
        if self.name.is_empty() {
            return Err(invalid("name is required"));
        }
        if self.command.is_empty() {
            return Err(invalid("command is required"));
        }
        // A bad template is a broken workspace the list can explain, not a
        // chat that fails to start.
        let command = template::parse(&self.command).map_err(invalid)?;
        if command.renders_empty() {
            return Err(invalid("command template: rendered empty"));
        }
        let dup = first_duplicate(&self.mcps);
        if !dup.is_empty() {
            return Err(invalid(format!(
                "duplicate mcp {}",
                crate::gocompat::go_quote(dup)
            )));
        }
        let dup = first_duplicate(&self.skills);
        if !dup.is_empty() {
            return Err(invalid(format!(
                "duplicate skill package {}",
                crate::gocompat::go_quote(dup)
            )));
        }
        if self.mcps.iter().any(String::is_empty) {
            return Err(invalid("mcps entries must not be empty"));
        }
        if self.skills.iter().any(String::is_empty) {
            return Err(invalid("skill package entries must not be empty"));
        }
        // A schedule whose prompt the command drops would start an agent that
        // sits idle with nobody watching.
        if !self.schedules.is_empty() && !command.supports_prompt() {
            return Err(invalid(
                "schedules need a command that passes the prompt; add {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}",
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for schedule in &self.schedules {
            schedule.validate()?;
            if !seen.insert(schedule.id.as_str()) {
                return Err(invalid(format!(
                    "duplicate schedule {}",
                    crate::gocompat::go_quote(&schedule.id)
                )));
            }
        }
        Ok(())
    }
}

fn invalid(message: impl std::fmt::Display) -> Error {
    // Messages from nested validators already carry the file prefix.
    let message = message.to_string();
    let message = message.strip_prefix("agent-workspace.yaml: ").unwrap_or(&message);
    Error::invalid(format!("agent-workspace.yaml: {message}"))
}

/// The first value that repeats, or "" when every value is unique.
fn first_duplicate(ids: &[String]) -> &str {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            return id;
        }
    }
    ""
}

/// Strictly decodes an `agent-workspace.yaml` document already in hand,
/// checks its version and validates it.
pub(crate) fn parse_workspace(data: &[u8]) -> Result<Workspace, Error> {
    let workspace: Workspace = decode(data).map_err(invalid)?;
    if workspace.version != WORKSPACE_VERSION {
        return Err(invalid(format!(
            "version must be {WORKSPACE_VERSION}, got {}",
            workspace.version
        )));
    }
    workspace.validate()?;
    Ok(workspace)
}

/// Reads and validates one `agent-workspace.yaml`. `dir` is set from the
/// name of `path`'s parent directory. A missing file returns an error for
/// which [`Error::is_not_found`] is true, so the store can tell "no manifest
/// yet" from a broken one.
pub fn load_workspace(path: &Path) -> Result<Workspace, Error> {
    let raw = fs::read(path)
        .map_err(|e| Error::io(format!("read agent-workspace.yaml {}", path.display()), e))?;
    let mut workspace = parse_workspace(&raw)
        .map_err(|e| Error::invalid(format!("agent-workspace.yaml {}: {e}", path.display())))?;
    workspace.dir = path
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(workspace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> Workspace {
        Workspace {
            version: 6,
            name: "X".into(),
            command: "claude".into(),
            ..Workspace::default()
        }
    }

    #[test]
    fn valid_workspace_passes() {
        valid().validate().unwrap();
    }

    #[test]
    fn name_and_command_are_required() {
        let mut ws = valid();
        ws.name.clear();
        assert!(ws.validate().is_err());
        let mut ws = valid();
        ws.command.clear();
        assert!(ws.validate().is_err());
    }

    #[test]
    fn duplicates_and_empty_entries_are_rejected() {
        let mut ws = valid();
        ws.mcps = vec!["playwright".into(), "playwright".into()];
        assert!(
            ws.validate()
                .unwrap_err()
                .to_string()
                .contains("duplicate mcp \"playwright\"")
        );

        let mut ws = valid();
        ws.skills = vec!["infra".into(), "infra".into()];
        assert!(ws.validate().is_err());

        let mut ws = valid();
        ws.mcps = vec![String::new()];
        assert!(ws.validate().is_err());

        let mut ws = valid();
        ws.skills = vec![String::new()];
        assert!(ws.validate().is_err());
    }

    #[test]
    fn round_trips_through_yaml() {
        let ws = parse_workspace(
            b"version: 6\nname: Home Assistant\ncommand: claude\nmcps:\n  - home-assistant\nskills:\n  - infra\ncontext: |\n  Be careful.\n",
        )
        .unwrap();
        assert_eq!(ws.name, "Home Assistant");
        assert_eq!(ws.mcps, ["home-assistant"]);
        assert_eq!(ws.skills, ["infra"]);
        assert_eq!(ws.context, "Be careful.\n");
    }

    #[test]
    fn strict_decode_rejects_unknown_keys() {
        for extra in ["foo: bar", "agent: claude", "schedules:\n  - id: a\n    bogus: 1"] {
            let doc = format!("version: 6\nname: X\ncommand: claude\n{extra}\n");
            assert!(parse_workspace(doc.as_bytes()).is_err(), "{extra}");
        }
    }

    #[test]
    fn wrong_and_missing_versions_are_rejected() {
        let err = parse_workspace(b"version: 1\nname: X\ncommand: claude\n").unwrap_err();
        assert!(
            err.to_string().contains("version must be 6, got 1"),
            "{err}"
        );
        let err = parse_workspace(b"").unwrap_err();
        assert!(
            err.to_string().contains("version must be 6, got 0"),
            "{err}"
        );
        let err = parse_workspace(b"# only a comment\n").unwrap_err();
        assert!(
            err.to_string().contains("version must be 6, got 0"),
            "{err}"
        );
    }

    #[test]
    fn keys_with_no_value_are_empty() {
        let ws =
            parse_workspace(b"version: 6\nname: X\ncommand: claude\nmcps:\nskills:\ncontext:\n")
                .unwrap();
        assert!(ws.mcps.is_empty() && ws.skills.is_empty() && ws.context.is_empty());
    }

    #[test]
    fn an_unsupported_template_construct_is_rejected() {
        let err = parse_workspace(
            b"version: 6\nname: X\ncommand: \"claude {{ range .Dir }}x{{ end }}\"\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("unsupported action \"range\""), "{err}");
        let err =
            parse_workspace(b"version: 6\nname: X\ncommand: \"claude {{ .Nonsense }}\"\n").unwrap_err();
        assert!(err.to_string().contains(".Nonsense"), "{err}");
    }

    const SCHEDULED: &str = "version: 6\nname: X\ncommand: \"claude {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}\"\nschedules:\n  - id: nightly\n    cron: 0 8 * * *\n    prompt: Do it\n";

    #[test]
    fn schedules_load_with_hives_keys() {
        let ws = parse_workspace(
            format!("{SCHEDULED}    name: Nightly\n    disabled: true\n    on_missed: skip\n").as_bytes(),
        )
        .unwrap();
        let schedule = &ws.schedules[0];
        assert_eq!(schedule.id, "nightly");
        assert_eq!(schedule.display_name(), "Nightly");
        assert!(schedule.disabled);
        assert_eq!(schedule.on_missed, OnMissed::Skip);

        let ws = parse_workspace(SCHEDULED.as_bytes()).unwrap();
        assert_eq!(ws.schedules[0].display_name(), "nightly");
        assert!(!ws.schedules[0].disabled);
        assert_eq!(ws.schedules[0].on_missed, OnMissed::Run);
    }

    #[test]
    fn invalid_schedules_are_rejected() {
        let entry = "  - id: nightly\n    cron: 0 8 * * *\n    prompt: Do it\n";
        let head = SCHEDULED.split("  - id").next().unwrap();
        for (doc, needle) in [
            (format!("{head}{entry}{entry}"), "duplicate schedule \"nightly\""),
            (format!("{head}  - id: Bad_ID\n    cron: 0 8 * * *\n    prompt: x\n"), "lowercase"),
            (format!("{head}  - cron: 0 8 * * *\n    prompt: x\n"), "id is required"),
            (format!("{head}  - id: a\n    cron: 61 8 * * *\n    prompt: x\n"), "cron"),
            (format!("{head}  - id: a\n    cron: 0 8 * * *\n"), "prompt is required"),
            (format!("{head}  - id: a\n    cron: 0 8 * * *\n    prompt: x\n    on_missed: later\n"), "on_missed"),
            (
                "version: 6\nname: X\ncommand: claude\nschedules:\n  - id: a\n    cron: 0 8 * * *\n    prompt: x\n".to_owned(),
                "pass",
            ),
        ] {
            let err = parse_workspace(doc.as_bytes()).unwrap_err();
            assert!(err.to_string().contains(needle), "{needle}: {err}");
        }
    }

    #[test]
    fn haydens_real_manifests_load_and_validate() {
        let homelab = parse_workspace(include_bytes!("../testdata/hive-manifests/homelab.yaml")).unwrap();
        assert_eq!(homelab.name, "Homelab");
        assert_eq!(
            homelab.schedules.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["matrix-inbox", "ha-audit"]
        );
        assert!(homelab.schedules[0].prompt.contains("\n\n"));
        let orchestrator =
            parse_workspace(include_bytes!("../testdata/hive-manifests/orchestrator.yaml")).unwrap();
        assert_eq!(orchestrator.mcps, ["hive-desktop"]);
        assert!(orchestrator.schedules.is_empty());
    }

    #[test]
    fn load_sets_dir_from_the_path() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("homeassistant");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-workspace.yaml");
        fs::write(&path, "version: 6\nname: X\ncommand: claude\n").unwrap();
        assert_eq!(load_workspace(&path).unwrap().dir, "homeassistant");
    }

    #[test]
    fn load_of_a_missing_file_is_not_found() {
        let root = tempfile::tempdir().unwrap();
        let err = load_workspace(&root.path().join("nope/agent-workspace.yaml")).unwrap_err();
        assert!(err.is_not_found());
    }
}
