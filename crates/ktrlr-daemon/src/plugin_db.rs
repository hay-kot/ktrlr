//! `plugins.db`: which collections and plugins this machine has already seen, so a plugin that shows up later (a sync, a `git pull`)
//! starts disabled while the plugins of a collection added by the person start enabled.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::LOCAL;
use rusqlite::{Connection, params};

const MIGRATIONS: &[&str] = &["
CREATE TABLE collections (
  machine TEXT NOT NULL, path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  PRIMARY KEY (machine, path));
CREATE TABLE plugins (
  machine TEXT NOT NULL, collection_path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  default_enabled INTEGER NOT NULL,
  PRIMARY KEY (machine, collection_path, name));
", "
CREATE TABLE plugin_meta (
  machine TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
  PRIMARY KEY (machine, key));
", "
CREATE TABLE bindings (
  machine TEXT NOT NULL, plugin TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL, target TEXT NOT NULL,
  adopted INTEGER NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (machine, plugin, kind, key));
"];

/// What a key of a plugin's `plugin.yaml` is bound to on this machine: an inbox id for `inbox`, a Drive folder (`<project>/<path>`)
/// for `drive`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub plugin: String,
    pub kind: String,
    pub key: String,
    pub target: String,
    /// The target was there before the binding: an inbox of the person's that the plugin took over, keeping its items.
    pub adopted: bool,
    pub created_at: i64,
}

/// What one collection's index lists, as it read.
pub struct Seen<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub plugins: Vec<&'a str>,
}

/// `(collection path, plugin name)` to whether the plugin starts enabled.
pub type Defaults = BTreeMap<(String, String), bool>;

pub struct PluginDb {
    conn: Connection,
}

impl PluginDb {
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
        anyhow::ensure!(found as usize <= MIGRATIONS.len(), "plugins.db is from a newer ktrl");
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(PluginDb { conn })
    }

    /// Records what the collections list now and answers each listed plugin's default. A collection seen for the first time puts all its
    /// plugins in as enabled; a plugin that is new to a collection already known goes in as disabled. A recorded plugin keeps its default
    /// when its entry leaves the index and comes back.
    pub fn sync(&mut self, collections: &[Seen]) -> rusqlite::Result<Defaults> {
        let now = Timestamp::now().0;
        let tx = self.conn.transaction()?;
        let mut defaults = Defaults::new();
        for collection in collections {
            let known = tx.query_row("SELECT COUNT(*) FROM collections WHERE machine = ? AND path = ?", params![LOCAL, collection.path], |row| row.get::<_, i64>(0))? > 0;
            if !known {
                tx.execute("INSERT INTO collections (machine, path, name, first_seen) VALUES (?, ?, ?, ?)", params![LOCAL, collection.path, collection.name, now])?;
            }
            for name in &collection.plugins {
                let recorded = tx.query_row("SELECT default_enabled FROM plugins WHERE machine = ? AND collection_path = ? AND name = ?", params![LOCAL, collection.path, name], |row| row.get::<_, i64>(0));
                let enabled = match recorded {
                    Ok(value) => value != 0,
                    Err(rusqlite::Error::QueryReturnedNoRows) => {
                        tx.execute("INSERT INTO plugins (machine, collection_path, name, first_seen, default_enabled) VALUES (?, ?, ?, ?, ?)", params![LOCAL, collection.path, name, now, !known])?;
                        !known
                    }
                    Err(e) => return Err(e),
                };
                defaults.insert((collection.path.to_owned(), (*name).to_owned()), enabled);
            }
        }
        tx.commit()?;
        Ok(defaults)
    }

    /// A value this machine keeps for itself, such as the mark of a migration that ran.
    pub fn meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        match self.conn.query_row("SELECT value FROM plugin_meta WHERE machine = ? AND key = ?", params![LOCAL, key], |row| row.get(0)) {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Every binding of this machine, by plugin, kind and key.
    pub fn bindings(&self) -> rusqlite::Result<Vec<Binding>> {
        let mut statement = self.conn.prepare("SELECT plugin, kind, key, target, adopted, created_at FROM bindings WHERE machine = ? ORDER BY plugin, kind, key")?;
        let rows = statement.query_map(params![LOCAL], |row| {
            Ok(Binding { plugin: row.get(0)?, kind: row.get(1)?, key: row.get(2)?, target: row.get(3)?, adopted: row.get::<_, i64>(4)? != 0, created_at: row.get(5)? })
        })?;
        rows.collect()
    }

    /// Binds a key, replacing what it was bound to.
    pub fn set_binding(&self, plugin: &str, kind: &str, key: &str, target: &str, adopted: bool) -> rusqlite::Result<()> {
        self.conn
            .execute(
                "INSERT INTO bindings (machine, plugin, kind, key, target, adopted, created_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (machine, plugin, kind, key) DO UPDATE SET target = excluded.target, adopted = excluded.adopted, created_at = excluded.created_at",
                params![LOCAL, plugin, kind, key, target, adopted, Timestamp::now().0],
            )
            .map(drop)
    }

    /// Sets a meta value, or with `None` removes it.
    pub fn set_meta(&self, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
        match value {
            Some(value) => self.conn.execute("INSERT INTO plugin_meta (machine, key, value) VALUES (?, ?, ?) ON CONFLICT (machine, key) DO UPDATE SET value = excluded.value", params![LOCAL, key, value]),
            None => self.conn.execute("DELETE FROM plugin_meta WHERE machine = ? AND key = ?", params![LOCAL, key]),
        }
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen<'a>(path: &'a str, plugins: &[&'a str]) -> Seen<'a> {
        Seen { path, name: "c", plugins: plugins.to_vec() }
    }

    fn enabled(defaults: &Defaults, path: &str, name: &str) -> Option<bool> {
        defaults.get(&(path.to_owned(), name.to_owned())).copied()
    }

    #[test]
    fn a_new_collection_starts_enabled_and_a_plugin_added_to_a_known_one_starts_disabled() {
        let mut db = PluginDb::open_in_memory().unwrap();
        let first = db.sync(&[seen("/c", &["a", "b"])]).unwrap();
        assert_eq!((enabled(&first, "/c", "a"), enabled(&first, "/c", "b")), (Some(true), Some(true)));
        let later = db.sync(&[seen("/c", &["a", "b", "synced"]), seen("/other", &["x"])]).unwrap();
        assert_eq!((enabled(&later, "/c", "a"), enabled(&later, "/c", "synced"), enabled(&later, "/other", "x")), (Some(true), Some(false), Some(true)));
        let again = db.sync(&[seen("/c", &["synced"])]).unwrap();
        assert_eq!(enabled(&again, "/c", "synced"), Some(false), "the default is recorded, not recomputed");
    }

    #[test]
    fn the_same_plugin_name_in_two_collections_has_a_default_for_each() {
        let mut db = PluginDb::open_in_memory().unwrap();
        db.sync(&[seen("/one", &["x"])]).unwrap();
        let defaults = db.sync(&[seen("/one", &["x"]), seen("/two", &["x"])]).unwrap();
        assert_eq!((enabled(&defaults, "/one", "x"), enabled(&defaults, "/two", "x")), (Some(true), Some(true)));
    }

    #[test]
    fn a_binding_is_kept_per_plugin_kind_and_key_and_a_second_set_replaces_it() {
        let db = PluginDb::open_in_memory().unwrap();
        db.set_binding("lab", "inbox", "alerts", "in-1", true).unwrap();
        db.set_binding("lab", "drive", "alerts", "shared/lab", false).unwrap();
        db.set_binding("lab", "inbox", "alerts", "in-2", false).unwrap();
        let found: Vec<(String, String, bool)> = db.bindings().unwrap().into_iter().map(|b| (b.kind, b.target, b.adopted)).collect();
        assert_eq!(found, [("drive".to_owned(), "shared/lab".to_owned(), false), ("inbox".to_owned(), "in-2".to_owned(), false)]);
    }

    #[test]
    fn a_plugin_that_left_the_index_keeps_its_default_when_it_returns() {
        let mut db = PluginDb::open_in_memory().unwrap();
        db.sync(&[seen("/c", &["a"])]).unwrap();
        db.sync(&[seen("/c", &[])]).unwrap();
        assert_eq!(enabled(&db.sync(&[seen("/c", &["a"])]).unwrap(), "/c", "a"), Some(true));
    }
}
