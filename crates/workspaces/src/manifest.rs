//! `agent-workspace.yaml`.

use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::error::Error;
use crate::yamlx::{decode, null_default};

pub const WORKSPACE_VERSION: u32 = 1;

/// One `agent-workspace.yaml`. `dir` is the directory name under the root,
/// the identity a session record stores, so a record survives a machine
/// whose root is somewhere else.
///
/// The type is read-only. A writer that serialized it would lose comments,
/// key order and keys this build does not know.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    #[serde(skip)]
    pub dir: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    /// The whole invocation that starts the agent. It is opaque here:
    /// rendering belongs to session start.
    #[serde(default, deserialize_with = "null_default")]
    pub command: String,
    #[serde(default, deserialize_with = "null_default")]
    pub mcps: Vec<String>,
    /// Skill package names defined in `skills.yml`, not individual skills:
    /// the unit a workspace enables is the package.
    #[serde(default, deserialize_with = "null_default")]
    pub skills: Vec<String>,
    /// The user's standing prose for the agent, rendered at the end of the
    /// generated `AGENTS.gen.md`.
    #[serde(default, deserialize_with = "null_default")]
    pub context: String,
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
        Ok(())
    }
}

fn invalid(message: impl std::fmt::Display) -> Error {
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
            version: 1,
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
            b"version: 1\nname: Home Assistant\ncommand: claude\nmcps:\n  - home-assistant\nskills:\n  - infra\ncontext: |\n  Be careful.\n",
        )
        .unwrap();
        assert_eq!(ws.name, "Home Assistant");
        assert_eq!(ws.mcps, ["home-assistant"]);
        assert_eq!(ws.skills, ["infra"]);
        assert_eq!(ws.context, "Be careful.\n");
    }

    #[test]
    fn strict_decode_rejects_unknown_keys() {
        for extra in ["foo: bar", "agent: claude", "schedules: []"] {
            let doc = format!("version: 1\nname: X\ncommand: claude\n{extra}\n");
            assert!(parse_workspace(doc.as_bytes()).is_err(), "{extra}");
        }
    }

    #[test]
    fn wrong_and_missing_versions_are_rejected() {
        let err = parse_workspace(b"version: 6\nname: X\ncommand: claude\n").unwrap_err();
        assert!(
            err.to_string().contains("version must be 1, got 6"),
            "{err}"
        );
        let err = parse_workspace(b"").unwrap_err();
        assert!(
            err.to_string().contains("version must be 1, got 0"),
            "{err}"
        );
        let err = parse_workspace(b"# only a comment\n").unwrap_err();
        assert!(
            err.to_string().contains("version must be 1, got 0"),
            "{err}"
        );
    }

    #[test]
    fn keys_with_no_value_are_empty() {
        let ws =
            parse_workspace(b"version: 1\nname: X\ncommand: claude\nmcps:\nskills:\ncontext:\n")
                .unwrap();
        assert!(ws.mcps.is_empty() && ws.skills.is_empty() && ws.context.is_empty());
    }

    #[test]
    fn command_is_not_parsed() {
        let ws =
            parse_workspace(b"version: 1\nname: X\ncommand: \"claude {{ .Nonsense }}\"\n").unwrap();
        assert_eq!(ws.command, "claude {{ .Nonsense }}");
    }

    #[test]
    fn load_sets_dir_from_the_path() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("homeassistant");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-workspace.yaml");
        fs::write(&path, "version: 1\nname: X\ncommand: claude\n").unwrap();
        assert_eq!(load_workspace(&path).unwrap().dir, "homeassistant");
    }

    #[test]
    fn load_of_a_missing_file_is_not_found() {
        let root = tempfile::tempdir().unwrap();
        let err = load_workspace(&root.path().join("nope/agent-workspace.yaml")).unwrap_err();
        assert!(err.is_not_found());
    }
}
