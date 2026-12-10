//! Applications whose files are compiled into the binary.
//!
//! A host registers a virtual root: an absolute path that looks real but does
//! not exist on disk, plus the files that live under it. The shell then reads
//! module sources and assets from here instead of from a directory. The files
//! never change, so nothing about them needs re-checking, and nothing in the
//! shell may write under a virtual root.

use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::{LazyLock, RwLock},
};

type Files = &'static [(&'static str, &'static [u8])];

struct Tree {
    /// Keyed by the full normalized path, so a lookup is one map access.
    files: BTreeMap<PathBuf, &'static [u8]>,
}

static ROOTS: LazyLock<RwLock<BTreeMap<PathBuf, Tree>>> = LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Registers the files under a virtual `root`. Registering the same root again replaces it.
///
/// Each path in `files` is relative to `root` and uses `/` separators.
pub fn register(root: impl Into<PathBuf>, files: Files) {
    let root = normalize(&root.into());
    let files = files.iter().map(|(name, bytes)| (normalize(&root.join(name)), *bytes)).collect();
    ROOTS.write().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(root, Tree { files });
}

/// Resolves `.` and `..` without touching the disk, because a virtual path cannot be canonicalized. A `..` above the root
/// stays at the root, as the OS reads `/..`; a relative path keeps the `..` it cannot resolve.
pub fn normalize(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() && !resolved.has_root() {
                    resolved.push("..");
                }
            }
            other => resolved.push(other),
        }
    }
    resolved
}

fn with_roots<T>(f: impl FnOnce(&BTreeMap<PathBuf, Tree>) -> T) -> T {
    f(&ROOTS.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Whether `path` is a registered root or lies under one.
pub fn contains(path: &Path) -> bool {
    let path = normalize(path);
    with_roots(|roots| roots.keys().any(|root| path.starts_with(root)))
}

/// The bytes of an embedded file.
pub fn read(path: &Path) -> Option<&'static [u8]> {
    let path = normalize(path);
    with_roots(|roots| roots.iter().find(|(root, _)| path.starts_with(root)).and_then(|(_, tree)| tree.files.get(&path).copied()))
}

/// Whether `path` names an embedded file.
pub fn is_file(path: &Path) -> bool {
    read(path).is_some()
}

/// Whether `path` is a registered root or has an embedded file under it.
pub fn is_dir(path: &Path) -> bool {
    let path = normalize(path);
    with_roots(|roots| roots.iter().any(|(root, tree)| path == *root || (path.starts_with(root) && tree.files.keys().any(|file| file != &path && file.starts_with(&path)))))
}

/// Every embedded file under `dir`, as a `/`-separated path relative to `dir` and its bytes.
pub fn files_under(dir: &Path) -> Vec<(String, &'static [u8])> {
    let dir = normalize(dir);
    with_roots(|roots| {
        let mut found = Vec::new();
        for (root, tree) in roots.iter().filter(|(root, _)| dir.starts_with(root)) {
            let _ = root;
            for (file, bytes) in &tree.files {
                if let Ok(relative) = file.strip_prefix(&dir)
                    && !relative.as_os_str().is_empty()
                {
                    let name = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                    found.push((name, *bytes));
                }
            }
        }
        found
    })
}

/// The names directly under `dir`, one level deep, sorted. A name with embedded files below it is a directory.
pub(crate) fn list(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = files_under(dir).into_iter().filter_map(|(relative, _)| relative.split('/').next().map(str::to_owned)).collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_dots_and_stops_at_the_root() {
        assert_eq!(normalize(Path::new("./a/./b/../c")), Path::new("a/c"));
        assert_eq!(normalize(Path::new("a/../../b")), Path::new("../b"));
        assert_eq!(normalize(Path::new("/a/../../b")), Path::new("/b"));
    }

    const FILES: Files = &[("main.js", b"main"), ("sidebar/main.js", b"sidebar"), ("sidebar/icons/a.svg", b"<svg/>")];

    fn root(name: &str) -> PathBuf {
        let root = PathBuf::from(format!("/ktrlr-embedded-test/{name}/mods"));
        register(&root, FILES);
        root
    }

    #[test]
    fn reads_files_with_dot_and_parent_components() {
        let root = root("read");
        assert_eq!(read(&root.join("sidebar/main.js")), Some(&b"sidebar"[..]));
        assert_eq!(read(&root.join("./sidebar/./main.js")), Some(&b"sidebar"[..]));
        assert_eq!(read(&root.join("sidebar/icons/../main.js")), Some(&b"sidebar"[..]));
        assert_eq!(read(&root.join("sidebar/nope.js")), None);
        assert_eq!(read(&root.join("../main.js")), None);
    }

    #[test]
    fn files_and_directories_are_told_apart() {
        let root = root("kinds");
        assert!(is_file(&root.join("main.js")));
        assert!(!is_file(&root.join("sidebar")));
        assert!(is_dir(&root));
        assert!(is_dir(&root.join("sidebar/icons/..")));
        assert!(!is_dir(&root.join("main.js")));
        assert!(!is_dir(&root.join("missing")));
        assert!(contains(&root.join("missing")));
        assert!(!contains(Path::new("/ktrlr-embedded-test/kinds")));
    }

    #[test]
    fn lists_every_file_under_a_directory() {
        let root = root("under");
        let mut files = files_under(&root.join("sidebar/./icons/..")).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, ["icons/a.svg", "main.js"]);
        assert_eq!(list(&root), ["main.js", "sidebar"]);
    }

    #[test]
    fn registering_a_root_again_replaces_it() {
        let root = root("replace");
        register(&root, &[("other.js", b"x")]);
        assert!(!is_file(&root.join("main.js")));
        assert!(is_file(&root.join("other.js")));
    }
}
