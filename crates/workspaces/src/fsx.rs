//! File writes with the modes and replace semantics Hive's generator has.
//! This is the one module with `#[cfg(unix)]`: Windows has no modes to set.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::error::Error;

const FILE_MODE: u32 = 0o600;
const DIR_MODE: u32 = 0o700;

/// Creates `dir` and its missing parents, each with mode 0o700 under the
/// umask.
pub(crate) fn create_dir_all_private(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, DIR_MODE);
    builder.create(dir)
}

/// Writes `data` to `path` only when its bytes differ from what is there, so
/// reopening a workspace whose output has not changed touches no file that
/// the OS or a cloud-sync client would need to re-sync. An existing file
/// keeps its mode; a new one is created with 0o600 under the umask.
pub(crate) fn write_if_different(path: &Path, data: &[u8]) -> Result<(), Error> {
    match fs::read(path) {
        Ok(existing) if existing == data => return Ok(()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(format!("read {}", path.display()), e)),
    }
    if let Some(parent) = path.parent() {
        create_dir_all_private(parent)
            .map_err(|e| Error::io(format!("create {}", parent.display()), e))?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, FILE_MODE);
    options
        .open(path)
        .and_then(|mut file| file.write_all(data))
        .map_err(|e| Error::io(format!("write {}", path.display()), e))
}

/// Replaces `path` through a temp file in the same directory, so a reader
/// never sees a partial file. `mode` is the exact mode of the result: the
/// umask does not narrow it. The temp file is hidden and ends in `.tmp` so a
/// directory watcher that skips dotfiles never loads it.
pub(crate) fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let base = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{base}."))
        .suffix(".tmp")
        .tempfile_in(dir)?;
    set_mode(tmp.as_file(), mode)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// The permission bits of `path`, following symlinks.
#[cfg(unix)]
pub(crate) fn file_mode(path: &Path) -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
pub(crate) fn file_mode(path: &Path) -> io::Result<u32> {
    fs::metadata(path)?;
    Ok(FILE_MODE)
}

/// Whether anything exists at `path`, without following a symlink.
pub(crate) fn exists_lstat(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether `slug` names a direct child of the directory it belongs under:
/// non-empty, not `.` or `..`, and one path component. A line break is
/// refused because the installed-skills list holds one slug per line.
pub(crate) fn valid_slug(slug: &str) -> bool {
    !slug.contains(['\r', '\n']) && valid_dir_name(slug)
}

/// Like [`valid_slug`] without the line-break rule: `filepath.IsLocal` plus
/// "no separator".
pub(crate) fn valid_dir_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return false;
    }
    // Windows also separates components with a backslash and reserves ':'.
    !(cfg!(windows) && name.contains(['\\', ':']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_slug_accepts_one_plain_component() {
        for slug in ["hive-mcp", "weekly report", "a.b", "...", ".hidden", "é"] {
            assert!(valid_slug(slug), "{slug:?}");
        }
    }

    #[test]
    fn valid_slug_rejects_traversal_and_separators() {
        for slug in [
            "",
            ".",
            "..",
            "../outside",
            "/etc/passwd",
            "a/b",
            "a/",
            "a\nb",
            "a\rb",
        ] {
            assert!(!valid_slug(slug), "{slug:?}");
        }
    }

    #[test]
    fn valid_dir_name_allows_a_line_break_that_a_slug_refuses() {
        assert!(valid_dir_name("a\nb"));
        assert!(!valid_slug("a\nb"));
    }

    #[cfg(unix)]
    #[test]
    fn write_if_different_creates_private_files_and_dirs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/file");
        write_if_different(&path, b"x").unwrap();
        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            file_mode & 0o077,
            0,
            "new files are not group or world accessible"
        );
        assert_eq!(
            dir_mode & 0o077,
            0,
            "new dirs are not group or world accessible"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_if_different_keeps_the_mode_of_an_existing_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_if_different(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn write_if_different_leaves_equal_content_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        write_if_different(&path, b"same").unwrap();
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_if_different(&path, b"same").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_sets_the_exact_mode_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        fs::write(&path, "old").unwrap();
        write_atomic(&path, b"new", 0o640).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn write_atomic_needs_the_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let err = write_atomic(&dir.path().join("missing/file"), b"x", 0o600).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
