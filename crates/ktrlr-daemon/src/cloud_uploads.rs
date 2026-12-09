//! `cloud.db`: what this hub pushed to Ktrlr Cloud, so a push of unchanged content is skipped without a call.
//!
//! One row per server and source (machine, project, path). `machine` is the machine whose Drive holds the document, as this hub
//! names it (`local`, `box`): the hub pushes every machine's documents (Ktrlr Cloud decision 6), so its rows name other machines.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

const MIGRATIONS: &[&str] = &["
CREATE TABLE cloud_uploads (
  server TEXT NOT NULL, machine TEXT NOT NULL, project TEXT NOT NULL, path TEXT NOT NULL,
  account TEXT NOT NULL, document TEXT NOT NULL, sha256 TEXT NOT NULL, version INTEGER NOT NULL, pushed_at INTEGER NOT NULL,
  PRIMARY KEY (server, machine, project, path));
"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub server: String,
    pub machine: String,
    /// The project on its machine: `shared`, `<owner>/<repo>`.
    pub project: String,
    pub path: String,
    /// The account the token belonged to.
    pub account: String,
    pub document: String,
    pub sha256: String,
    pub version: u32,
    pub pushed_at: Timestamp,
}

pub struct Uploads {
    conn: Mutex<Connection>,
}

impl Uploads {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> anyhow::Result<Self> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(found as usize <= MIGRATIONS.len(), "cloud.db is from a newer ktrl");
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(Uploads { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get(&self, server: &str, machine: &str, project: &str, path: &str) -> rusqlite::Result<Option<Upload>> {
        self.conn().query_row(&format!("SELECT {COLUMNS} FROM cloud_uploads WHERE server = ? AND machine = ? AND project = ? AND path = ?"), params![server, machine, project, path], row).optional()
    }

    pub fn put(&self, upload: &Upload) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO cloud_uploads (server, machine, project, path, account, document, sha256, version, pushed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (server, machine, project, path) DO UPDATE SET account = excluded.account, document = excluded.document, sha256 = excluded.sha256, version = excluded.version, pushed_at = excluded.pushed_at",
            params![upload.server, upload.machine, upload.project, upload.path, upload.account, upload.document, upload.sha256, upload.version, upload.pushed_at.0],
        )?;
        Ok(())
    }

    /// Forgets the uploads to `server` that another account made: after a sign-in as someone else, their documents are not this
    /// account's, so nothing may be skipped because of them.
    pub fn forget_other_accounts(&self, server: &str, account: &str) -> rusqlite::Result<usize> {
        self.conn().execute("DELETE FROM cloud_uploads WHERE server = ? AND account <> ?", params![server, account])
    }

    /// Forgets one upload, after its copy went from the server, so the next push sends it again instead of skipping it.
    pub fn forget(&self, server: &str, machine: &str, project: &str, path: &str) -> rusqlite::Result<bool> {
        Ok(self.conn().execute("DELETE FROM cloud_uploads WHERE server = ? AND machine = ? AND project = ? AND path = ?", params![server, machine, project, path])? > 0)
    }

    /// Newest first; `machine` narrows it to one machine's documents.
    pub fn list(&self, machine: Option<&str>) -> rusqlite::Result<Vec<Upload>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM cloud_uploads WHERE ?1 IS NULL OR machine = ?1 ORDER BY pushed_at DESC, machine, project, path"))?;
        let rows = stmt.query_map(params![machine], row)?;
        rows.collect()
    }
}

const COLUMNS: &str = "server, machine, project, path, account, document, sha256, version, pushed_at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Upload> {
    Ok(Upload {
        server: r.get(0)?,
        machine: r.get(1)?,
        project: r.get(2)?,
        path: r.get(3)?,
        account: r.get(4)?,
        document: r.get(5)?,
        sha256: r.get(6)?,
        version: r.get(7)?,
        pushed_at: Timestamp(r.get(8)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(machine: &str, sha: &str, account: &str) -> Upload {
        Upload {
            server: "https://c".into(),
            machine: machine.into(),
            project: "shared".into(),
            path: "plan.md".into(),
            account: account.into(),
            document: format!("d-{machine}"),
            sha256: sha.into(),
            version: 1,
            pushed_at: Timestamp(1),
        }
    }

    #[test]
    fn one_row_per_source_and_another_account_clears_the_old_ones() {
        let uploads = Uploads::open_in_memory().unwrap();
        uploads.put(&upload("local", "aa", "a-1")).unwrap();
        uploads.put(&upload("box", "aa", "a-1")).unwrap();
        uploads.put(&Upload { version: 2, ..upload("box", "bb", "a-1") }).unwrap();
        assert_eq!(uploads.get("https://c", "box", "shared", "plan.md").unwrap().unwrap().sha256, "bb");
        assert_eq!(uploads.list(None).unwrap().len(), 2);
        assert_eq!(uploads.list(Some("box")).unwrap().len(), 1);
        assert_eq!(uploads.forget_other_accounts("https://c", "a-1").unwrap(), 0);
        assert_eq!(uploads.forget_other_accounts("https://c", "a-2").unwrap(), 2);
        assert!(uploads.list(None).unwrap().is_empty());
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("cloud-uploads", super::MIGRATIONS);
    }
}
