//! The data home holds tasks, prompts, comments, memories and the inbox in plain SQLite files, so only its owner may
//! read it. SQLite creates a database with the process umask (usually 0644) and gives its -wal and -shm files the main
//! file's mode, so the daemon tightens the folder and its files after it opened its stores.

use std::path::Path;

/// Makes `data_home` 0700 and every regular file directly in it 0600: the databases with their -wal, -shm and backups,
/// the log, the machine id. Folders inside keep their modes; the 0700 home already keeps other users out of them.
#[cfg(unix)]
pub(crate) fn lock_down(data_home: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(data_home, std::fs::Permissions::from_mode(0o700))?;
    for entry in std::fs::read_dir(data_home)? {
        match make_private(&entry?.path()) {
            // The stores are open and in use, so SQLite's journal or a temporary file can go after the listing named it. That
            // once ended the daemon at start (t-tg1bjckz).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            done => done?,
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // A symlink can point anywhere; its target is not the daemon's to change.
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Windows keeps a profile's files private to its user by their ACLs.
#[cfg(not(unix))]
pub(crate) fn lock_down(_data_home: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_home_and_its_files_become_private_and_folders_and_links_are_left() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["ktrlr.db", "ktrlr.db-wal", "ktrlr.db-shm", "memories.db.bak-20261207", "daemon.log"] {
            std::fs::write(home.join(name), "x").unwrap();
            std::fs::set_permissions(home.join(name), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        std::fs::create_dir(home.join("repos")).unwrap();
        std::fs::set_permissions(home.join("repos"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "x").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();

        super::lock_down(&home).unwrap();

        assert_eq!(mode(&home), 0o700);
        for name in ["ktrlr.db", "ktrlr.db-wal", "ktrlr.db-shm", "memories.db.bak-20261207", "daemon.log"] {
            assert_eq!(mode(&home.join(name)), 0o600, "{name}");
        }
        assert_eq!(mode(&home.join("repos")), 0o755, "a folder keeps its mode");
        assert_eq!(mode(&outside), 0o644, "a link's target is left alone");
    }

    #[test]
    fn a_file_that_goes_while_the_home_is_locked_down_does_not_fail_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let home = tempfile::tempdir().unwrap();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::SeqCst) {
                    let files: Vec<_> = (0..20).map(|n| home.path().join(format!("{n}.db-journal"))).collect();
                    files.iter().for_each(|file| std::fs::write(file, "x").unwrap());
                    files.iter().for_each(|file| std::fs::remove_file(file).unwrap());
                }
            });
            let results: Vec<_> = (0..500).map(|_| super::lock_down(home.path())).collect();
            done.store(true, Ordering::SeqCst);
            results.into_iter().for_each(|result| result.unwrap());
        });
    }
}
