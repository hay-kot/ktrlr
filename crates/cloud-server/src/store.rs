//! `<data>/cloud.db`: the server's one SQLite database. Migrations run in order on open and record the schema in
//! `PRAGMA user_version`; a database from a newer server is refused rather than written by an older one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use ktrlr_cloud_proto::Account;
use rusqlite::{Connection, params};

pub const FILE: &str = "cloud.db";

/// Each entry moves the schema up one version. Append only: a shipped migration never changes.
const MIGRATIONS: &[&str] = &[
    // 1: people who sign in. Email compares without case, as mail servers do for the part people type.
    "CREATE TABLE accounts (
        id TEXT PRIMARY KEY,
        email TEXT NOT NULL UNIQUE COLLATE NOCASE,
        created_at TEXT NOT NULL,
        disabled_at TEXT
    );",
];

pub fn schema_version() -> u32 {
    MIGRATIONS.len() as u32
}

/// One connection behind a mutex: the server's writes are small, and handlers reach it through
/// `spawn_blocking` so a slow disk never stalls the async workers.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    path: PathBuf,
}

impl Store {
    /// Opens or creates the database in `dir` and migrates it.
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        let path = dir.join(FILE);
        let mut conn =
            Connection::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut conn).with_context(|| format!("cannot migrate {}", path.display()))?;
        Ok(Store {
            conn: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    /// Opens a database that must already exist, for the operator commands: a mistyped `--data` should say so,
    /// not leave an empty database behind.
    pub fn open_existing(dir: &Path) -> anyhow::Result<Store> {
        if !dir.join(FILE).is_file() {
            bail!(
                "no {FILE} in {}: point --data at the server's data folder",
                dir.display()
            );
        }
        Store::open(dir)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        Ok(f(&conn)?)
    }

    pub fn check(&self) -> anyhow::Result<()> {
        self.with(|c| c.query_row("SELECT 1", [], |_| Ok(())))
    }

    pub fn accounts(&self) -> anyhow::Result<Vec<Account>> {
        self.with(|c| {
            let mut stmt = c.prepare("SELECT id, email, created_at, disabled_at FROM accounts ORDER BY created_at, email")?;
            let rows = stmt.query_map([], |r| Ok(Account { id: r.get(0)?, email: r.get(1)?, created_at: r.get(2)?, disabled_at: r.get(3)? }))?;
            rows.collect()
        })
    }

    /// Adds an account, or returns the one that already has this email.
    pub fn create_account(&self, email: &str) -> anyhow::Result<Account> {
        let email = email.trim();
        if !email.contains('@') {
            bail!("{email:?} is not an email address");
        }
        let id = new_id("a")?;
        let now = jiff::Timestamp::now().to_string();
        self.with(|c| {
            c.execute("INSERT INTO accounts (id, email, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(email) DO NOTHING", params![id, email, now])?;
            c.query_row("SELECT id, email, created_at, disabled_at FROM accounts WHERE email = ?1", [email], |r| Ok(Account { id: r.get(0)?, email: r.get(1)?, created_at: r.get(2)?, disabled_at: r.get(3)? }))
        })
    }
}

fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    let have: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if have > schema_version() {
        bail!(
            "schema version {have} is newer than this server's {}: run a newer ktrlr-cloud",
            schema_version()
        );
    }
    for (at, sql) in MIGRATIONS.iter().enumerate().skip(have as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", at as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// `<prefix>-` and 10 lowercase base-32 characters, like ktrl's ids.
fn new_id(prefix: &str) -> anyhow::Result<String> {
    const ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut bytes = [0u8; 10];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(format!(
        "{prefix}-{}",
        bytes
            .iter()
            .map(|b| ALPHABET[(*b & 31) as usize] as char)
            .collect::<String>()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_migrates_once_and_keeps_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let a = store.create_account("Ada@Example.com").unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.accounts().unwrap(), vec![a.clone()]);
        assert_eq!(
            store
                .with(|c| c.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0)))
                .unwrap(),
            schema_version()
        );
        assert_eq!(
            store.create_account("ada@example.com").unwrap().id,
            a.id,
            "email compares without case"
        );
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        Connection::open(dir.path().join(FILE))
            .unwrap()
            .pragma_update(None, "user_version", schema_version() + 1)
            .unwrap();
        let error = Store::open(dir.path()).err().unwrap();
        assert!(format!("{error:#}").contains("newer"), "{error:#}");
    }

    #[test]
    fn operator_commands_do_not_create_a_database() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Store::open_existing(dir.path()).is_err());
        assert!(!dir.path().join(FILE).exists());
    }
}
