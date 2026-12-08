//! `external-workspaces.yml`: workspaces that live outside the root.
//!
//! Hive's format: a `workspaces:` list of absolute paths, under a header
//! comment. The file sits in the root and syncs with it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::error::Error;
use crate::fsx;
use crate::store::MANIFEST_FILE;
use crate::yamlx::{decode, null_default};

pub const EXTERNAL_FILE: &str = "external-workspaces.yml";

const HEADER: &str = "# Agent workspaces that live outside this root, registered with \"Add existing\n# workspace\". Hive reads each one's agent-workspace.yaml and launches chats in\n# it, but never writes into the directory: its agent setup is managed there.\n";
const FILE_MODE: u32 = 0o600;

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

/// Registers an existing folder and returns the path as stored, with
/// symlinks resolved. The folder must hold an `agent-workspace.yaml`, must not
/// sit inside the root (it would list twice) and must not be registered yet.
pub fn add_external(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    if !path.is_absolute() {
        return Err(Error::invalid(format!(
            "{:?} is not an absolute path",
            path.display().to_string()
        )));
    }
    let path = clean(path);
    let path = fs::canonicalize(&path).unwrap_or(path);
    let metadata = fs::metadata(&path)
        .map_err(|e| Error::io(format!("register {}", path.display()), e))?;
    if !metadata.is_dir() {
        return Err(Error::invalid(format!("{} is not a directory", path.display())));
    }
    if !path.join(MANIFEST_FILE).is_file() {
        return Err(Error::invalid(format!(
            "the directory has no {MANIFEST_FILE}: {}",
            path.display()
        )));
    }
    if is_inside(root, &path) {
        return Err(Error::invalid(format!(
            "the directory is inside the workspace root: {}",
            path.display()
        )));
    }
    let mut external = load_external(root)?;
    if external.paths.contains(&path) {
        return Err(Error::invalid(format!(
            "the directory is already registered: {}",
            path.display()
        )));
    }
    external.paths.push(path.clone());
    write_external(root, &external)?;
    Ok(path)
}

/// Unregisters `path`, or a rejected entry written as `path`. The folder is not touched.
pub fn remove_external(root: &Path, path: &Path) -> Result<(), Error> {
    let wanted = clean(path);
    let mut external = load_external(root)?;
    let before = external.paths.len() + external.rejected.len();
    external.paths.retain(|registered| registered != &wanted);
    external.rejected.retain(|rejected| Path::new(&rejected.entry) != path);
    if external.paths.len() + external.rejected.len() == before {
        return Err(Error::NotFound(format!("external {}", path.display())));
    }
    write_external(root, &external)
}

/// Compares resolved paths: a macOS root often sits behind a symlink
/// (`/var` to `/private/var`).
fn is_inside(root: &Path, path: &Path) -> bool {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    path.starts_with(&root)
}

/// Writes the rejected entries back as they were written: an add or a remove
/// must not drop an entry the person still has to fix.
fn write_external(root: &Path, external: &External) -> Result<(), Error> {
    let strings: Vec<String> = external
        .paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .chain(external.rejected.iter().map(|rejected| rejected.entry.clone()))
        .collect();
    let mut file = serde_yaml::Mapping::new();
    file.insert("workspaces".into(), strings.into_iter().collect());
    let body = serde_yaml::to_string(&file)
        .map_err(|e| Error::invalid(format!("{EXTERNAL_FILE}: encode: {e}")))?;
    let path = root.join(EXTERNAL_FILE);
    let mode = fsx::file_mode(&path).unwrap_or(FILE_MODE);
    fs::create_dir_all(root).map_err(|e| Error::io(format!("create {}", root.display()), e))?;
    fsx::write_atomic(&path, format!("{HEADER}{body}").as_bytes(), mode)
        .map_err(|e| Error::io(format!("write {}", path.display()), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_dir(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MANIFEST_FILE), "version: 6\nname: X\ncommand: claude\n").unwrap();
        fs::canonicalize(dir).unwrap()
    }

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

    #[test]
    fn add_and_remove_keep_a_rejected_entry_and_remove_takes_it_by_its_text() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let one = workspace_dir(elsewhere.path(), "one");
        fs::write(root.path().join(EXTERNAL_FILE), "workspaces:\n  - rel/path\n").unwrap();
        add_external(root.path(), &one).unwrap();
        let external = load_external(root.path()).unwrap();
        assert_eq!((external.paths, external.rejected.len()), (vec![one.clone()], 1));
        remove_external(root.path(), Path::new("rel/path")).unwrap();
        assert_eq!(load_external(root.path()).unwrap(), External { paths: vec![one], rejected: Vec::new() });
    }

    #[test]
    fn add_and_remove_round_trip_with_the_header() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let one = workspace_dir(elsewhere.path(), "one");
        let two = workspace_dir(elsewhere.path(), "two");

        assert_eq!(add_external(root.path(), &one).unwrap(), one);
        add_external(root.path(), &two).unwrap();
        assert_eq!(paths(root.path()), [one.clone(), two.clone()]);
        let text = fs::read_to_string(root.path().join(EXTERNAL_FILE)).unwrap();
        assert!(text.starts_with(HEADER), "{text}");

        remove_external(root.path(), &one).unwrap();
        assert_eq!(paths(root.path()), std::slice::from_ref(&two));
        remove_external(root.path(), &two).unwrap();
        assert!(paths(root.path()).is_empty());
        let text = fs::read_to_string(root.path().join(EXTERNAL_FILE)).unwrap();
        assert!(text.starts_with(HEADER) && text.contains("workspaces: []"), "{text}");
        assert!(matches!(remove_external(root.path(), &two), Err(Error::NotFound(_))));
    }

    #[test]
    fn add_refuses_bad_targets() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let ok = workspace_dir(elsewhere.path(), "ok");
        add_external(root.path(), &ok).unwrap();

        let message = |path: &Path| add_external(root.path(), path).unwrap_err().to_string();
        assert!(message(&ok).contains("already registered"));
        assert!(message(Path::new("rel")).contains("not an absolute path"));
        assert!(message(&elsewhere.path().join("missing")).contains("missing"));
        let bare = elsewhere.path().join("bare");
        fs::create_dir_all(&bare).unwrap();
        assert!(message(&bare).contains("no agent-workspace.yaml"));
        let inside = workspace_dir(root.path(), "inside");
        assert!(message(&inside).contains("inside the workspace root"));
        assert!(message(&ok.join(MANIFEST_FILE)).contains("not a directory"));
    }
}
