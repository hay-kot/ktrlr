//! Save as Markdown: the bytes the daemon sent, written to the file the person chose on this computer.

use std::path::{Path, PathBuf};

/// Where the save chooser opens: the home folder, as Hive's does.
pub fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Asks `choose` (the native save dialog in the app) for a path, starting in `dir` with `name`, and writes `bytes`
/// there unchanged. A cancelled chooser answers `Ok(None)`: nothing is written and nobody is told.
pub fn save_markdown(
    bytes: &[u8],
    dir: &Path,
    name: &str,
    choose: impl FnOnce(&Path, &str) -> Option<PathBuf>,
) -> std::io::Result<Option<PathBuf>> {
    let Some(path) = choose(dir, name) else {
        return Ok(None);
    };
    std::fs::write(&path, bytes)?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ktrlr-drive-export-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_chosen_file_holds_the_exact_bytes_front_matter_included() {
        let dir = scratch("bytes");
        let bytes = b"---\ntitle: A\n---\n# A\r\n\xff".to_vec();
        let target = dir.join("a.md");
        let seen = std::cell::RefCell::new(None);
        let saved = save_markdown(&bytes, &dir, "a.md", |d, n| {
            *seen.borrow_mut() = Some((d.to_owned(), n.to_owned()));
            Some(target.clone())
        });
        assert_eq!(saved.unwrap(), Some(target.clone()));
        assert_eq!(seen.into_inner(), Some((dir.clone(), "a.md".to_owned())));
        assert_eq!(std::fs::read(target).unwrap(), bytes);
    }

    #[test]
    fn a_cancelled_chooser_writes_nothing_and_is_not_an_error() {
        let dir = scratch("cancel");
        assert_eq!(
            save_markdown(b"x", &dir, "a.md", |_, _| None).unwrap(),
            None
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_path_that_cannot_be_written_is_an_error() {
        let dir = scratch("unwritable");
        assert!(save_markdown(b"x", &dir, "a.md", |d, _| Some(d.join("missing/a.md"))).is_err());
    }
}
