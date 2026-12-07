//! The write side of a Drive root: make a folder, move or rename an item, delete one.
//!
//! Every rule is checked before the first change to the disk, so a refused call leaves the
//! root as it was. Refusals are `DriveError::Invalid`, except a missing source or project,
//! which is `NotFound`.

use super::*;

const DS_STORE: &str = ".DS_Store";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub from: String,
    /// The final path: a document's extension may have been added.
    pub to: String,
    pub kind: EntryKind,
    /// False when `to` is the source's own path and nothing was written.
    pub moved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub path: String,
    pub kind: EntryKind,
}

impl Root {
    /// Makes the folder at `project/path` and every missing folder above it, and returns each
    /// path made, shallowest first. The project folder itself is never made.
    pub fn mkdir(&self, project: &str, path: &str) -> Result<Vec<String>, DriveError> {
        let path = path.trim().trim_end_matches('/');
        let parts = segments(path)?;
        let (existing, missing) = self.resolve_parent(project, path)?;
        if missing.is_empty() {
            return Err(already_exists(path, &project_name(project)));
        }
        let present = parts.len() - missing.len();
        if !existing.is_dir() {
            let file = existing.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(DriveError::Invalid(format!("{file:?} is a file, not a folder")));
        }
        let to_make = missing.iter().fold(existing, |dir, segment| dir.join(segment));
        fs::create_dir_all(&to_make).map_err(|e| io_error(&to_make, e))?;
        Ok((present + 1..=parts.len()).map(|n| parts[..n].join("/")).collect())
    }

    /// Moves or renames `project/path` to `to`, a path in the same project that includes the
    /// item's name. `rename` limits `to` to the source's own folder and one plain name.
    pub fn move_to(&self, project: &str, path: &str, to: &str, rename: bool) -> Result<Moved, DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("the project folder cannot be renamed or moved".into()));
        }
        let from_full = self.resolve(project, path)?;
        let meta = fs::symlink_metadata(&from_full).map_err(|e| io_error(&from_full, e))?;
        let is_dir = meta.is_dir();
        let kind = if is_dir { EntryKind::Dir } else { kind_of(&from_full) };

        if rename {
            check_rename_target(path, to)?;
        }
        let to_parts = segments(to)?;
        let from_name = path.rsplit('/').next().unwrap_or(path);
        let mut to = to.to_owned();
        let to_name = to_parts[to_parts.len() - 1];
        if !is_dir && to_name != from_name {
            let kept = keep_kind(to_name, document_extension(kind))?;
            if kept != to_name {
                to.truncate(to.len() - to_name.len());
                to.push_str(&kept);
            }
        }
        if to == path {
            return Ok(Moved { from: path.into(), to, kind, moved: false });
        }

        let to_parts = segments(&to)?;
        let (existing, missing) = self.resolve_parent(project, &to)?;
        if missing.is_empty() {
            // On a case-insensitive disk `a.md` and `A.md` are one file: that is a rename.
            let same_file = to.to_lowercase() == path.to_lowercase() && is_same_file(&from_full, &existing);
            if !same_file {
                return Err(already_exists(&to, &project_name(project)));
            }
        } else if !existing.is_dir() {
            let parent = to_parts[..to_parts.len() - missing.len()].join("/");
            return Err(DriveError::Invalid(format!("{parent:?} is not a folder")));
        }
        if is_dir && is_inside(&to, path) {
            return Err(DriveError::Invalid(format!("cannot move {path:?} into itself")));
        }

        let target = self.project_path(project)?.join(&to);
        if missing.len() > 1 {
            let parent = target.parent().unwrap_or(&target);
            fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
        }
        fs::rename(&from_full, &target).map_err(|e| io_error(&from_full, e))?;
        Ok(Moved { from: path.into(), to, kind, moved: true })
    }

    /// Writes `bytes` as a new file at `project/path` and returns its kind. Its folder must exist, and a file or folder
    /// already at `path` is never replaced. The bytes land under a hidden name first and are renamed into place, so a
    /// watcher never reads half a file.
    pub fn put(&self, project: &str, path: &str, bytes: &[u8]) -> Result<EntryKind, DriveError> {
        let parts = segments(path)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(DriveError::TooLarge { path: path.into(), size: bytes.len() as u64, limit: MAX_FILE_BYTES });
        }
        let (existing, missing) = self.resolve_parent(project, path)?;
        let parent = parts[..parts.len() - 1].join("/");
        match missing.len() {
            0 => return Err(already_exists(path, &project_name(project))),
            1 if existing.is_dir() => {}
            1 => return Err(DriveError::Invalid(format!("{parent:?} is not a folder"))),
            _ => return Err(DriveError::NotFound(format!("folder {parent:?} does not exist in {}", project_name(project)))),
        }
        let target = existing.join(missing[0]);
        let partial = existing.join(format!(".{}.partial", missing[0]));
        fs::write(&partial, bytes).map_err(|e| io_error(&partial, e))?;
        // A hard link fails when the name is taken, so a file written since the check above is never replaced.
        let placed = fs::hard_link(&partial, &target);
        let _ = fs::remove_file(&partial);
        placed.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => already_exists(path, &project_name(project)),
            _ => io_error(&target, e),
        })?;
        Ok(kind_of(&target))
    }

    /// Removes a document, or a folder that holds nothing but a `.DS_Store`. Permanent.
    pub fn delete(&self, project: &str, path: &str) -> Result<Deleted, DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("the project folder cannot be deleted".into()));
        }
        let full = self.resolve(project, path)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| io_error(&full, e))?;
        if !meta.is_dir() {
            fs::remove_file(&full).map_err(|e| io_error(&full, e))?;
            return Ok(Deleted { path: path.into(), kind: kind_of(&full) });
        }
        if !is_empty_dir(&full)? {
            return Err(DriveError::Invalid(format!("folder {path:?} is not empty; move or delete what is in it first")));
        }
        // Finder makes this file, and `walk` hides it, so the person sees an empty folder.
        let _ = fs::remove_file(full.join(DS_STORE));
        fs::remove_dir(&full).map_err(|e| io_error(&full, e))?;
        Ok(Deleted { path: path.into(), kind: EntryKind::Dir })
    }

    /// The project folder's absolute path. It does not check that the folder exists.
    pub fn project_path(&self, project: &str) -> Result<PathBuf, DriveError> {
        Ok(project_segments(project)?.into_iter().fold(self.path.clone(), |dir, segment| dir.join(segment)))
    }
}

/// The project as a person knows it: what `Project::name` holds for the same id.
fn project_name(project: &str) -> String {
    project.strip_prefix(&format!("{WORKSPACES}/")).unwrap_or(project).to_owned()
}

fn already_exists(path: &str, project_name: &str) -> DriveError {
    DriveError::Invalid(format!("{path:?} already exists in {project_name}"))
}

fn not_a_name(name: &str) -> DriveError {
    DriveError::Invalid(format!("{name:?} is not a valid name: use one name with no slash that does not start with a dot"))
}

/// One plain name: no separator, nothing empty, nothing Drive hides.
fn check_name(name: &str) -> Result<(), DriveError> {
    let bad = name.is_empty() || name.contains(['/', '\\', '\0']) || is_skipped(name);
    if bad { Err(not_a_name(name)) } else { Ok(()) }
}

/// A rename's `to` is `<source folder>/<one name>`; anything else would move the item.
fn check_rename_target(path: &str, to: &str) -> Result<(), DriveError> {
    let parent = path.rfind('/').map_or("", |i| &path[..=i]);
    match to.strip_prefix(parent) {
        Some(name) => check_name(name),
        None => Err(not_a_name(to)),
    }
}

/// `Some("md")` or `Some("html")` for a document kind, which keeps its extension when renamed.
fn document_extension(kind: EntryKind) -> Option<&'static str> {
    match kind {
        EntryKind::Markdown => Some("md"),
        EntryKind::Html => Some("html"),
        EntryKind::Dir | EntryKind::Image | EntryKind::Other => None,
    }
}

fn has_extension(name: &str, extension: &str) -> bool {
    name.to_ascii_lowercase().ends_with(&format!(".{extension}"))
}

/// Keeps a document a document: adds the source's extension when the name lacks it, and
/// refuses the other document extension. A file that is no document may take any name that
/// does not turn it into one (`from_extension` is None).
fn keep_kind(name: &str, from_extension: Option<&str>) -> Result<String, DriveError> {
    let changes_kind = || DriveError::Invalid(format!("{name:?} would change its kind; keep the extension"));
    let other_document = |extension: &str| ["md", "html"].into_iter().filter(|e| *e != extension).any(|e| has_extension(name, e));
    match from_extension {
        Some(extension) if has_extension(name, extension) => Ok(name.to_owned()),
        Some(extension) if other_document(extension) => Err(changes_kind()),
        Some(extension) => Ok(format!("{name}.{extension}")),
        None if has_extension(name, "md") || has_extension(name, "html") => Err(changes_kind()),
        None => Ok(name.to_owned()),
    }
}

/// Whether `path` is `folder` or lies under it, by whole segments: `a/b` is inside `a`, `ab` is not.
fn is_inside(path: &str, folder: &str) -> bool {
    path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// A folder with no entries, or only a `.DS_Store` file. Any other hidden entry, folder or
/// symlink counts as content, so a delete never drops something a person cannot see in a listing.
fn is_empty_dir(dir: &Path) -> Result<bool, DriveError> {
    let mut entries = fs::read_dir(dir).map_err(|e| io_error(dir, e))?;
    let Some(first) = entries.next() else { return Ok(true) };
    let first = first.map_err(|e| io_error(dir, e))?;
    if entries.next().is_some() {
        return Ok(false);
    }
    let is_file = first.file_type().is_ok_and(|t| t.is_file());
    Ok(is_file && first.file_name() == DS_STORE)
}

/// Whether both paths are one file on disk. A case-insensitive disk gives two spellings one file.
#[cfg(unix)]
fn is_same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
