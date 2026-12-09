//! How every domain store opens its SQLite database: one set of pragmas and one migration loop, so a store cannot forget
//! `foreign_keys` or a busy timeout.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

/// How long a write waits for another connection's lock before it fails with `SQLITE_BUSY`.
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The database is from a newer build. It is refused before any pragma or write touches it.
    #[error("database is newer than this ktrl (schema {found}, this build knows {known}); update ktrl")]
    TooNew { found: u32, known: u32 },
    #[error("cannot back up the database before it migrates, so it stays closed: {0}")]
    Backup(String),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// Opens the database at `path` in WAL mode and brings it to `migrations.len()`. Each migration is one `user_version`
/// step, run in its own transaction. A database that already has data gets a copy under `backups` beside it before
/// its first pending migration runs, so a migration that goes wrong or drops rows loses nothing. Only the newest
/// such copy of each database is kept. When the copy fails, the database is not opened and stays as it was.
pub fn open(path: &Path, migrations: &[&str]) -> Result<Connection, OpenError> {
    let conn = Connection::open(path)?;
    let found = user_version(&conn)?;
    let known = migrations.len() as u32;
    if found > known {
        return Err(OpenError::TooNew { found, known });
    }
    if found > 0 && found < known {
        back_up_before_migrating(path, found, known)?;
    }
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
    configure(conn, migrations)
}

/// An empty database in memory with every migration run, for tests.
pub fn open_in_memory(migrations: &[&str]) -> Result<Connection, OpenError> {
    configure(Connection::open_in_memory()?, migrations)
}

fn configure(mut conn: Connection, migrations: &[&str]) -> Result<Connection, OpenError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // SQLite ignores this pragma inside a transaction, so it is set before any migration opens one.
    conn.pragma_update(None, "foreign_keys", true)?;
    for (index, sql) in migrations.iter().enumerate().skip(user_version(&conn)? as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
        tx.commit()?;
    }
    Ok(conn)
}

fn user_version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "database".to_owned())
}

/// `backups/<time>-<why>/<file>` in the database's folder, where the daemon's rename backups go too.
fn backup_path(path: &Path, why: &str) -> PathBuf {
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ");
    let folder = path.parent().unwrap_or(Path::new(".")).join("backups").join(format!("{stamp}-{why}"));
    folder.join(file_name(path))
}

/// Copies the database to `backups/<time>-<why>/<file>` beside it, for a store that rewrites it outside the migration
/// loop. `VACUUM INTO` writes one consistent snapshot, also of a WAL database that another connection writes. A copy
/// that fails leaves no folder behind, and the error names the reason and both paths.
pub fn back_up(path: &Path, why: &str) -> Result<(), OpenError> {
    copy_to_backups(path, why).map(drop)
}

fn copy_to_backups(path: &Path, why: &str) -> Result<PathBuf, OpenError> {
    let target = backup_path(path, why);
    let folder = target.parent().unwrap_or(Path::new(".")).to_owned();
    let failed = |e: &dyn std::fmt::Display| OpenError::Backup(format!("{} to {}: {e}", path.display(), target.display()));
    std::fs::create_dir_all(&folder).map_err(|e| failed(&e))?;
    let copied = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|source| source.execute("VACUUM INTO ?1", [target.to_string_lossy()]));
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(failed(&e));
    }
    Ok(folder)
}

/// Writes the new copy before it deletes the older ones, so a crash between the two leaves an extra copy, never none.
fn back_up_before_migrating(path: &Path, found: u32, known: u32) -> Result<(), OpenError> {
    let file = file_name(path);
    let kept = copy_to_backups(path, &format!("migrate-{file}-v{found}-v{known}"))?;
    let Ok(entries) = std::fs::read_dir(kept.parent().unwrap_or(Path::new("."))) else { return Ok(()) };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if entry.path() != kept && is_migration_backup_of(&name.to_string_lossy(), &file) {
            // An old copy that will not go away costs disk, not data: the store still opens.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// `<time>-migrate-<file>-v<from>-v<to>`, the folder name `back_up_before_migrating` gives a copy of `file`.
fn is_migration_backup_of(folder: &str, file: &str) -> bool {
    let Some((_, rest)) = folder.split_once("-migrate-") else { return false };
    let Some(versions) = rest.strip_prefix(file).and_then(|r| r.strip_prefix("-v")) else { return false };
    let Some((from, to)) = versions.split_once("-v") else { return false };
    [from, to].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "CREATE TABLE parents (id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local');";
    const V2: &str = "CREATE TABLE children (id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local', parent TEXT NOT NULL REFERENCES parents(id) ON DELETE CASCADE);";

    fn pragma<T: rusqlite::types::FromSql>(conn: &Connection, name: &str) -> T {
        conn.pragma_query_value(None, name, |row| row.get(0)).unwrap()
    }

    fn backups(dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir.join("backups")) else { return Vec::new() };
        entries.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_database_opens_in_wal_with_foreign_keys_on_and_every_migration_run() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("a.db"), &[V1, V2]).unwrap();
        assert_eq!(pragma::<u32>(&conn, "user_version"), 2);
        assert!(pragma::<bool>(&conn, "foreign_keys"));
        assert_eq!(pragma::<String>(&conn, "journal_mode"), "wal");
        assert_eq!(pragma::<i64>(&conn, "busy_timeout"), 5000);
        conn.execute("INSERT INTO parents (id) VALUES ('p')", []).unwrap();
        conn.execute("INSERT INTO children (id, parent) VALUES ('c', 'p')", []).unwrap();
        assert!(conn.execute("INSERT INTO children (id, parent) VALUES ('d', 'nope')", []).is_err(), "the key is enforced");
        conn.execute("DELETE FROM parents", []).unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM children", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "and cascades");
        assert!(pragma::<bool>(&open_in_memory(&[V1]).unwrap(), "foreign_keys"));
        assert!(backups(dir.path()).is_empty(), "a new database has nothing to back up");
    }

    #[test]
    fn a_pending_migration_backs_up_the_database_first_and_a_current_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        open(&path, &[V1]).unwrap().execute("INSERT INTO parents (id) VALUES ('kept')", []).unwrap();
        open(&path, &[V1]).unwrap();
        assert!(backups(dir.path()).is_empty());

        open(&path, &[V1, V2]).unwrap();
        let made = backups(dir.path());
        assert_eq!(made.len(), 1, "{made:?}");
        assert!(made[0].ends_with("-migrate-a.db-v1-v2"), "{made:?}");
        let copy = Connection::open(dir.path().join("backups").join(&made[0]).join("a.db")).unwrap();
        assert_eq!(pragma::<u32>(&copy, "user_version"), 1, "the copy is from before the migration");
        assert_eq!(copy.query_row("SELECT id FROM parents", [], |r| r.get::<_, String>(0)).unwrap(), "kept");
    }

    const V3: &str = "CREATE TABLE more (id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local');";

    #[test]
    fn a_later_migration_keeps_one_backup_of_the_database_and_leaves_other_backups_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        open(&path, &[V1]).unwrap().execute("INSERT INTO parents (id) VALUES ('kept')", []).unwrap();
        let other = dir.path().join("backups").join("20261201T000000.000Z-migrate-b.db-v1-v2");
        std::fs::create_dir_all(&other).unwrap();
        back_up(&path, "pre-scope-a.db").unwrap();
        open(&path, &[V1, V2]).unwrap();
        open(&path, &[V1, V2, V3]).unwrap();
        let mut made = backups(dir.path());
        made.sort();
        assert_eq!(made.len(), 3, "{made:?}");
        assert!(made.iter().any(|m| m.ends_with("-pre-scope-a.db")), "{made:?}");
        assert!(made.iter().any(|m| m.ends_with("-migrate-b.db-v1-v2")), "another database's copy stays: {made:?}");
        let mine: Vec<_> = made.iter().filter(|m| m.contains("-migrate-a.db-")).collect();
        assert_eq!(mine.len(), 1, "{made:?}");
        assert!(mine[0].ends_with("-migrate-a.db-v2-v3"), "the newest copy is the one kept: {made:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_backup_keeps_the_database_closed_unmigrated_and_the_old_backup_intact() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        open(&path, &[V1]).unwrap().execute("INSERT INTO parents (id) VALUES ('kept')", []).unwrap();
        open(&path, &[V1, V2]).unwrap();
        let before = backups(dir.path());
        let folder = dir.path().join("backups");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = open(&path, &[V1, V2, V3]);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Err(OpenError::Backup(reason)) = refused else { panic!("opened without a backup: {refused:?}") };
        assert!(reason.contains(&path.display().to_string()) && reason.contains("denied"), "{reason}");
        assert_eq!(pragma::<u32>(&Connection::open(&path).unwrap(), "user_version"), 2, "no migration ran");
        assert_eq!(backups(dir.path()), before, "the old backup is intact and no partial copy is left");
    }

    #[test]
    fn only_a_migration_backup_of_the_same_file_matches() {
        assert!(is_migration_backup_of("20261209T101010.123Z-migrate-runs.db-v2-v3", "runs.db"));
        assert!(!is_migration_backup_of("20261209T101010.123Z-migrate-runs.db-v2-v3", "inbox.db"));
        assert!(!is_migration_backup_of("20261209T101010.123Z-migrate-runs.db.old-v2-v3", "runs.db"));
        assert!(!is_migration_backup_of("20261209T101010.123Z-pre-scope-runs.db", "runs.db"));
        assert!(!is_migration_backup_of("20261209T101010.123Z-migrate-runs.db-v2-vx", "runs.db"));
    }

    #[test]
    fn a_newer_database_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 9).unwrap();
        assert!(matches!(open(&path, &[V1]), Err(OpenError::TooNew { found: 9, known: 1 })));
        let after = Connection::open(&path).unwrap();
        assert_eq!(pragma::<String>(&after, "journal_mode"), "delete", "no pragma touched it");
        assert!(backups(dir.path()).is_empty());
    }

    #[test]
    fn a_failed_migration_rolls_back_and_keeps_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        open(&path, &[V1]).unwrap();
        assert!(open(&path, &[V1, "SELECT FROM;"]).is_err());
        assert_eq!(pragma::<u32>(&Connection::open(&path).unwrap(), "user_version"), 1);
    }
}
