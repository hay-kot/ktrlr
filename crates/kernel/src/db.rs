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
    #[error("cannot back up the database before it migrates: {0}")]
    Backup(String),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// Opens the database at `path` in WAL mode and brings it to `migrations.len()`. Each migration is one `user_version`
/// step, run in its own transaction. A database that already has data gets a copy under `backups` beside it before
/// its first pending migration runs, so a migration that goes wrong or drops rows loses nothing.
pub fn open(path: &Path, migrations: &[&str]) -> Result<Connection, OpenError> {
    let conn = Connection::open(path)?;
    let found = user_version(&conn)?;
    let known = migrations.len() as u32;
    if found > known {
        return Err(OpenError::TooNew { found, known });
    }
    if found > 0 && found < known {
        back_up(path, &format!("migrate-{}-v{found}-v{known}", file_name(path)))?;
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
/// loop. `VACUUM INTO` writes one consistent snapshot, also of a WAL database that another connection writes.
pub fn back_up(path: &Path, why: &str) -> Result<(), OpenError> {
    let target = backup_path(path, why);
    let failed = |e: &dyn std::fmt::Display| OpenError::Backup(format!("{}: {e}", target.display()));
    std::fs::create_dir_all(target.parent().unwrap_or(Path::new("."))).map_err(|e| failed(&e))?;
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| failed(&e))?;
    source.execute("VACUUM INTO ?1", [target.to_string_lossy()]).map_err(|e| failed(&e))?;
    Ok(())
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
