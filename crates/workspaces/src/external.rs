//! `external-workspaces.yml`: the list of workspaces outside the root that
//! ktrlr kept before plugins. Plugin entries with `path:` replaced it; the
//! daemon reads the file once to move each entry into the plugin index.
//!
//! Hive's format: a `workspaces:` list of absolute paths, under a header
//! comment. The file sits in the root and syncs with it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::error::Error;
use crate::yamlx::{decode, null_default};

pub const EXTERNAL_FILE: &str = "external-workspaces.yml";


#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalFile {
    #[serde(default, deserialize_with = "null_default")]
    workspaces: Vec<String>,
}

/// Lexical `filepath.Clean`: no `.` parts, no doubled or trailing separators,
/// `..` folded where it can be. Two spellings of one directory would
/// otherwise load as two workspaces.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// What `external-workspaces.yml` registers: the usable paths, cleaned and
/// without duplicates, and each entry that is not usable with the reason.
/// One bad entry never hides the others.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct External {
    pub paths: Vec<PathBuf>,
    pub rejected: Vec<Rejected>,
}

/// An entry of `external-workspaces.yml` that names no usable folder, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub entry: String,
    pub error: String,
}

/// Reads the registered folders. A missing file is an empty list. It fails
/// only when the file itself cannot be read or decoded; a bad entry lands in
/// [`External::rejected`].
pub fn load_external(root: &Path) -> Result<External, Error> {
    let path = root.join(EXTERNAL_FILE);
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(External::default()),
        Err(e) => return Err(Error::io(format!("read {}", path.display()), e)),
    };
    let file: ExternalFile = decode(&raw)
        .map_err(|e| Error::invalid(format!("{EXTERNAL_FILE}: {e}")))?;
    let mut external = External::default();
    for entry in file.workspaces {
        let path = PathBuf::from(&entry);
        if !path.is_absolute() {
            let error = format!("{EXTERNAL_FILE}: {entry:?} is not an absolute path");
            external.rejected.push(Rejected { entry, error });
            continue;
        }
        let path = clean(&path);
        if !external.paths.contains(&path) {
            external.paths.push(path);
        }
    }
    Ok(external)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "# Agent workspaces that live outside this root, registered with \"Add existing\n# workspace\". Hive reads each one's agent-workspace.yaml and launches chats in\n# it, but never writes into the directory: its agent setup is managed there.\n";

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(load_external(root.path()).unwrap(), External::default());
    }

    fn paths(root: &Path) -> Vec<PathBuf> {
        load_external(root).unwrap().paths
    }

    /// An absolute path starts with a drive on Windows.
    const ROOT: &str = if cfg!(windows) { "C:" } else { "" };

    #[test]
    fn haydens_file_loads() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(EXTERNAL_FILE),
            format!("{HEADER}workspaces:\n    - {ROOT}/Users/hayden/code/repos/recipinned/workspaces/gtm\n"),
        )
        .unwrap();
        assert_eq!(
            paths(root.path()),
            [PathBuf::from(format!("{ROOT}/Users/hayden/code/repos/recipinned/workspaces/gtm"))]
        );
    }

    #[test]
    fn spellings_of_one_directory_collapse_and_a_relative_path_is_rejected_alone() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(EXTERNAL_FILE),
            format!("workspaces:\n  - {ROOT}/a/b/\n  - {ROOT}/a/./b\n  - {ROOT}/a/c/../b\n"),
        )
        .unwrap();
        assert_eq!(paths(root.path()), [PathBuf::from(format!("{ROOT}/a/b"))]);
        fs::write(root.path().join(EXTERNAL_FILE), format!("workspaces:\n  - rel/path\n  - {ROOT}/a/b\n")).unwrap();
        let external = load_external(root.path()).unwrap();
        assert_eq!(external.paths, [PathBuf::from(format!("{ROOT}/a/b"))], "the good entry still loads");
        assert_eq!(external.rejected.len(), 1);
        assert_eq!(external.rejected[0].entry, "rel/path");
        assert!(external.rejected[0].error.contains("not an absolute path"), "{:?}", external.rejected);
        fs::write(root.path().join(EXTERNAL_FILE), "workspaces:\nextra: 1\n").unwrap();
        assert!(load_external(root.path()).is_err());
        fs::write(root.path().join(EXTERNAL_FILE), "workspaces:\n").unwrap();
        assert_eq!(load_external(root.path()).unwrap(), External::default());
    }
}
