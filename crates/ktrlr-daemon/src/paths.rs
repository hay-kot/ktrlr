use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// `~` and `~/rest` resolve against this process's home; any other path is kept as given.
pub(crate) fn expand_home(path: &str) -> PathBuf {
    ::plugins::index::expand_home(path, &std::env::home_dir().unwrap_or_else(|| "/".into()))
}

/// A name beside `path` to write before a rename over it. It is unique to this process and call, so two writers of one file
/// never share it: with a shared name one writer's rename took the other's half-written file, or failed on a name already
/// moved. It starts with a dot and ends in `.tmp`, so a scan that skips hidden files, or matches files by their extension,
/// passes it over.
pub(crate) fn temporary_beside(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{name}.{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// Writes `bytes` beside `path` and renames them over it, so a reader finds the old file or the new one, never part of one.
/// A failed write removes its temporary file.
pub(crate) fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    replace(path, |temporary| std::fs::write(temporary, bytes))
}

/// `write_atomic` for a file only its owner may read, from its first byte on.
pub(crate) fn write_atomic_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    replace(path, |temporary| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::io::Write::write_all(&mut options.open(temporary)?, bytes)
    })
}

fn replace(path: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    let temporary = temporary_beside(path);
    write(&temporary).and_then(|()| std::fs::rename(&temporary, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_of_one_file_at_once_each_land_whole_and_leave_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let texts: Vec<String> = (0..8).map(|n| format!("{n}").repeat(4096)).collect();
        std::thread::scope(|scope| {
            for text in &texts {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..50 {
                        write_atomic(path, text).unwrap();
                    }
                });
            }
        });
        let landed = std::fs::read_to_string(&path).unwrap();
        assert!(texts.contains(&landed), "one writer's whole text, not a mix");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["state.json"]);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        assert!(write_atomic(&path, "text").is_err(), "a folder is in the way");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["taken"]);
    }

    #[test]
    fn a_temporary_name_is_hidden_unique_and_ends_in_tmp() {
        let path = Path::new("/folder/inbox.yaml");
        let (one, two) = (temporary_beside(path), temporary_beside(path));
        assert_ne!(one, two);
        let name = one.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".inbox.yaml.") && name.ends_with(".tmp"), "{name}");
        assert_eq!(one.parent(), path.parent());
    }
}
