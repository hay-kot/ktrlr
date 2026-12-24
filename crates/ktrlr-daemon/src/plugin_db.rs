//! `plugins.db`: which collections and plugins this machine has already seen, so a plugin that shows up later (a sync, a `git pull`)
//! starts disabled while the plugins of a collection added by the person start enabled.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::LOCAL;
use rusqlite::{Connection, params};

const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE collections (
  machine TEXT NOT NULL, path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  PRIMARY KEY (machine, path));
CREATE TABLE plugins (
  machine TEXT NOT NULL, collection_path TEXT NOT NULL, name TEXT NOT NULL, first_seen INTEGER NOT NULL,
  default_enabled INTEGER NOT NULL,
  PRIMARY KEY (machine, collection_path, name));
",
    "
CREATE TABLE plugin_meta (
  machine TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
  PRIMARY KEY (machine, key));
",
    "
CREATE TABLE bindings (
  machine TEXT NOT NULL, plugin TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL, target TEXT NOT NULL,
  adopted INTEGER NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (machine, plugin, kind, key));
",
    "
CREATE TABLE installs (
  machine TEXT NOT NULL, id TEXT NOT NULL, source TEXT NOT NULL, source_key TEXT NOT NULL, collection TEXT NOT NULL,
  plugin TEXT NOT NULL, folder TEXT NOT NULL, want TEXT NOT NULL, version TEXT, git_ref TEXT, commit_sha TEXT, pinned INTEGER NOT NULL,
  digest TEXT NOT NULL, path TEXT NOT NULL, description TEXT NOT NULL, entry TEXT NOT NULL, installed_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE trusted_sources (
  machine TEXT NOT NULL, source_key TEXT NOT NULL, source TEXT NOT NULL, name TEXT NOT NULL, trusted_at INTEGER NOT NULL,
  PRIMARY KEY (machine, source_key));
CREATE TABLE pending_installs (
  machine TEXT NOT NULL, id TEXT NOT NULL, spec TEXT NOT NULL, source TEXT NOT NULL, source_key TEXT NOT NULL, requested_at INTEGER NOT NULL,
  PRIMARY KEY (machine, id));
CREATE TABLE tombstones (
  machine TEXT NOT NULL, source_key TEXT NOT NULL, id TEXT NOT NULL, removed_at INTEGER NOT NULL,
  PRIMARY KEY (machine, source_key, id));
",
    "
ALTER TABLE pending_installs ADD COLUMN collection TEXT NOT NULL DEFAULT '';
ALTER TABLE pending_installs ADD COLUMN adds TEXT NOT NULL DEFAULT '{}';
",
    "
ALTER TABLE trusted_sources ADD COLUMN trusted_by_kind TEXT NOT NULL DEFAULT '';
ALTER TABLE trusted_sources ADD COLUMN trusted_by TEXT NOT NULL DEFAULT '';
",
    // http:// and git:// sources get keys of their own (`plugins::fetch::source_key`). Trust given to such a source moves to its new key;
    // the old key stays trusted only where an https or ssh install still uses it.
    "
ALTER TABLE pending_installs ADD COLUMN commit_sha TEXT;
ALTER TABLE pending_installs ADD COLUMN digest TEXT NOT NULL DEFAULT '';
UPDATE pending_installs SET source_key = substr(source, 1, instr(source, '://') + 2) || source_key WHERE source LIKE 'http://%' OR source LIKE 'git://%';
UPDATE installs SET source_key = substr(source, 1, instr(source, '://') + 2) || source_key WHERE source LIKE 'http://%' OR source LIKE 'git://%';
INSERT INTO trusted_sources (machine, source_key, source, name, trusted_at, trusted_by_kind, trusted_by)
  SELECT machine, substr(source, 1, instr(source, '://') + 2) || source_key, source, name, trusted_at, trusted_by_kind, trusted_by
  FROM trusted_sources WHERE source LIKE 'http://%' OR source LIKE 'git://%';
DELETE FROM trusted_sources WHERE (source LIKE 'http://%' OR source LIKE 'git://%') AND instr(source_key, '://') = 0
  AND NOT EXISTS (SELECT 1 FROM installs WHERE installs.machine = trusted_sources.machine AND installs.source_key = trusted_sources.source_key);
UPDATE trusted_sources SET source = (SELECT installs.source FROM installs WHERE installs.machine = trusted_sources.machine AND installs.source_key = trusted_sources.source_key ORDER BY installs.id LIMIT 1)
  WHERE (source LIKE 'http://%' OR source LIKE 'git://%') AND instr(source_key, '://') = 0;
",
];

/// One plugin this machine installed from a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// The plugin's id here.
    pub id: String,
    /// The source as it was resolved: a git URL or a folder on this machine.
    pub source: String,
    /// What trust is recorded under (`plugins::fetch::source_key`).
    pub source_key: String,
    /// The source's collection name.
    pub collection: String,
    /// The plugin's name in the source, and its folder there.
    pub plugin: String,
    pub folder: String,
    /// What the install follows: `default` (the default branch), `version:<semver>` or `ref:<ref>`.
    pub want: String,
    pub version: Option<String>,
    pub git_ref: Option<String>,
    pub commit: Option<String>,
    /// An update keeps the version or ref instead of following the default branch.
    pub pinned: bool,
    /// The copy's tree digest at install, to see a hand edit.
    pub digest: String,
    /// The copy's folder on this machine.
    pub path: String,
    pub description: String,
    /// The source's index entry, as JSON.
    pub entry: String,
    pub installed_at: i64,
    pub updated_at: i64,
}

/// A source this machine trusts, by key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trusted {
    pub source_key: String,
    pub source: String,
    /// The source's collection name, which an install spec may use in place of the source.
    pub name: String,
    pub trusted_at: i64,
    /// `person` or `agent`; empty for trust recorded before callers were kept.
    pub trusted_by_kind: String,
    pub trusted_by: String,
}

/// Who trusts a source, as `memory.approve` records an approver.
#[derive(Debug, Clone, Copy)]
pub struct Truster<'a> {
    pub kind: &'a str,
    pub by: &'a str,
}

/// An install that waits for the person to trust its source on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub id: String,
    pub spec: String,
    pub source: String,
    pub source_key: String,
    /// The source's collection name, as the fetch for the trust prompt read it.
    pub collection: String,
    /// What the plugin adds, as JSON: the trust prompt's `adds`.
    pub adds: String,
    /// The commit and the tree digest the prompt was read from. The digest is empty in a row from before they were kept.
    pub commit: Option<String>,
    pub digest: String,
    pub requested_at: i64,
}

const INSTALL_COLUMNS: &str = "id, source, source_key, collection, plugin, folder, want, version, git_ref, commit_sha, pinned, digest, path, description, entry, installed_at, updated_at";

fn install_of(row: &rusqlite::Row) -> rusqlite::Result<Install> {
    Ok(Install {
        id: row.get(0)?,
        source: row.get(1)?,
        source_key: row.get(2)?,
        collection: row.get(3)?,
        plugin: row.get(4)?,
        folder: row.get(5)?,
        want: row.get(6)?,
        version: row.get(7)?,
        git_ref: row.get(8)?,
        commit: row.get(9)?,
        pinned: row.get::<_, i64>(10)? != 0,
        digest: row.get(11)?,
        path: row.get(12)?,
        description: row.get(13)?,
        entry: row.get(14)?,
        installed_at: row.get(15)?,
        updated_at: row.get(16)?,
    })
}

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
                let recorded =
                    tx.query_row("SELECT default_enabled FROM plugins WHERE machine = ? AND collection_path = ? AND name = ?", params![LOCAL, collection.path, name], |row| row.get::<_, i64>(0));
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

    /// Removes one binding. Answers whether there was one.
    pub fn remove_binding(&self, plugin: &str, kind: &str, key: &str) -> rusqlite::Result<bool> {
        self.conn.execute("DELETE FROM bindings WHERE machine = ? AND plugin = ? AND kind = ? AND key = ?", params![LOCAL, plugin, kind, key]).map(|n| n > 0)
    }

    /// Every plugin this machine installed, by id.
    pub fn installs(&self) -> rusqlite::Result<Vec<Install>> {
        let mut statement = self.conn.prepare(&format!("SELECT {INSTALL_COLUMNS} FROM installs WHERE machine = ? ORDER BY id"))?;
        let rows = statement.query_map(params![LOCAL], install_of)?;
        rows.collect()
    }

    pub fn install(&self, id: &str) -> rusqlite::Result<Option<Install>> {
        match self.conn.query_row(&format!("SELECT {INSTALL_COLUMNS} FROM installs WHERE machine = ? AND id = ?"), params![LOCAL, id], install_of) {
            Ok(found) => Ok(Some(found)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Records an install, or replaces the record of the same id (an update keeps its `installed_at`), and clears the source's tombstone
    /// and pending row for that id.
    pub fn put_install(&mut self, install: &Install) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!(
                "INSERT INTO installs (machine, {INSTALL_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (machine, id) DO UPDATE SET source = excluded.source, source_key = excluded.source_key, collection = excluded.collection, \
                 plugin = excluded.plugin, folder = excluded.folder, want = excluded.want, version = excluded.version, git_ref = excluded.git_ref, \
                 commit_sha = excluded.commit_sha, pinned = excluded.pinned, digest = excluded.digest, path = excluded.path, description = excluded.description, \
                 entry = excluded.entry, updated_at = excluded.updated_at"
            ),
            params![
                LOCAL,
                install.id,
                install.source,
                install.source_key,
                install.collection,
                install.plugin,
                install.folder,
                install.want,
                install.version,
                install.git_ref,
                install.commit,
                install.pinned,
                install.digest,
                install.path,
                install.description,
                install.entry,
                install.installed_at,
                install.updated_at
            ],
        )?;
        tx.execute("DELETE FROM tombstones WHERE machine = ? AND source_key = ? AND id = ?", params![LOCAL, install.source_key, install.id])?;
        tx.execute("DELETE FROM pending_installs WHERE machine = ? AND id = ?", params![LOCAL, install.id])?;
        tx.commit()
    }

    /// Forgets an install and leaves a tombstone for its (source, id), so the record says it was removed on purpose.
    pub fn remove_install(&mut self, id: &str) -> rusqlite::Result<Option<Install>> {
        let Some(found) = self.install(id)? else { return Ok(None) };
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM installs WHERE machine = ? AND id = ?", params![LOCAL, id])?;
        tx.execute(
            "INSERT INTO tombstones (machine, source_key, id, removed_at) VALUES (?, ?, ?, ?) ON CONFLICT (machine, source_key, id) DO UPDATE SET removed_at = excluded.removed_at",
            params![LOCAL, found.source_key, id, Timestamp::now().0],
        )?;
        tx.commit()?;
        Ok(Some(found))
    }

    /// The (source key, id) of every install removed on purpose and not installed since.
    pub fn tombstones(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let mut statement = self.conn.prepare("SELECT source_key, id FROM tombstones WHERE machine = ? ORDER BY source_key, id")?;
        let rows = statement.query_map(params![LOCAL], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    pub fn trusted(&self) -> rusqlite::Result<Vec<Trusted>> {
        let mut statement = self.conn.prepare("SELECT source_key, source, name, trusted_at, trusted_by_kind, trusted_by FROM trusted_sources WHERE machine = ? ORDER BY source_key")?;
        let rows = statement.query_map(params![LOCAL], |row| {
            Ok(Trusted { source_key: row.get(0)?, source: row.get(1)?, name: row.get(2)?, trusted_at: row.get(3)?, trusted_by_kind: row.get(4)?, trusted_by: row.get(5)? })
        })?;
        rows.collect()
    }

    pub fn is_trusted(&self, source_key: &str) -> rusqlite::Result<bool> {
        self.conn.query_row("SELECT COUNT(*) FROM trusted_sources WHERE machine = ? AND source_key = ?", params![LOCAL, source_key], |row| row.get::<_, i64>(0)).map(|n| n > 0)
    }

    /// Trusts a source. Trusting it again keeps the first time and who did it, and takes the newer name.
    pub fn trust(&self, source_key: &str, source: &str, name: &str, by: Truster) -> rusqlite::Result<()> {
        self.conn
            .execute(
                "INSERT INTO trusted_sources (machine, source_key, source, name, trusted_at, trusted_by_kind, trusted_by) VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (machine, source_key) DO UPDATE SET name = excluded.name",
                params![LOCAL, source_key, source, name, Timestamp::now().0, by.kind, by.by],
            )
            .map(drop)
    }

    /// Stops trusting a source. True when it was trusted.
    pub fn untrust(&self, source_key: &str) -> rusqlite::Result<bool> {
        self.conn.execute("DELETE FROM trusted_sources WHERE machine = ? AND source_key = ?", params![LOCAL, source_key]).map(|n| n > 0)
    }

    pub fn pending(&self) -> rusqlite::Result<Vec<Pending>> {
        let mut statement =
            self.conn.prepare("SELECT id, spec, source, source_key, collection, adds, requested_at, commit_sha, digest FROM pending_installs WHERE machine = ? ORDER BY requested_at, id")?;
        let rows = statement.query_map(params![LOCAL], |row| {
            Ok(Pending {
                id: row.get(0)?,
                spec: row.get(1)?,
                source: row.get(2)?,
                source_key: row.get(3)?,
                collection: row.get(4)?,
                adds: row.get(5)?,
                requested_at: row.get(6)?,
                commit: row.get(7)?,
                digest: row.get(8)?,
            })
        })?;
        rows.collect()
    }

    /// Leaves an install for the person to release by trusting its source. A second request for the same id replaces the first.
    pub fn put_pending(&self, pending: &Pending) -> rusqlite::Result<()> {
        self.conn
            .execute(
                "INSERT INTO pending_installs (machine, id, spec, source, source_key, collection, adds, requested_at, commit_sha, digest) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (machine, id) DO UPDATE SET spec = excluded.spec, source = excluded.source, source_key = excluded.source_key, \
                 collection = excluded.collection, adds = excluded.adds, requested_at = excluded.requested_at, \
                 commit_sha = excluded.commit_sha, digest = excluded.digest",
                params![LOCAL, pending.id, pending.spec, pending.source, pending.source_key, pending.collection, pending.adds, pending.requested_at, pending.commit, pending.digest],
            )
            .map(drop)
    }

    pub fn drop_pending(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM pending_installs WHERE machine = ? AND id = ?", params![LOCAL, id]).map(drop)
    }

    /// Sets a meta value, or with `None` removes it.
    pub fn set_meta(&self, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
        match value {
            Some(value) => {
                self.conn.execute("INSERT INTO plugin_meta (machine, key, value) VALUES (?, ?, ?) ON CONFLICT (machine, key) DO UPDATE SET value = excluded.value", params![LOCAL, key, value])
            }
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
    fn a_meta_value_is_set_replaced_and_removed() {
        let db = PluginDb::open_in_memory().unwrap();
        assert_eq!(db.meta("mark").unwrap(), None);
        db.set_meta("mark", Some("1")).unwrap();
        db.set_meta("mark", Some("2")).unwrap();
        assert_eq!(db.meta("mark").unwrap().as_deref(), Some("2"));
        db.set_meta("mark", None).unwrap();
        assert_eq!(db.meta("mark").unwrap(), None);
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

    fn install(id: &str) -> Install {
        Install {
            id: id.into(),
            source: "https://github.com/o/r".into(),
            source_key: "github.com/o/r".into(),
            collection: "o".into(),
            plugin: id.into(),
            folder: id.into(),
            want: "version:0.1.0".into(),
            version: Some("0.1.0".into()),
            git_ref: Some(format!("{id}-v0.1.0")),
            commit: Some("abc".into()),
            pinned: true,
            digest: "d1".into(),
            path: format!("/data/plugins/o/{id}"),
            description: "d".into(),
            entry: "{}".into(),
            installed_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn an_install_is_replaced_by_its_update_and_a_removal_leaves_a_tombstone_until_it_comes_back() {
        let mut db = PluginDb::open_in_memory().unwrap();
        db.put_pending(&Pending {
            id: "graveyard".into(),
            spec: "graveyard@o".into(),
            source: "https://github.com/o/r".into(),
            source_key: "github.com/o/r".into(),
            collection: "o".into(),
            adds: "{}".into(),
            commit: None,
            digest: String::new(),
            requested_at: 1,
        })
        .unwrap();
        db.put_install(&install("graveyard")).unwrap();
        assert!(db.pending().unwrap().is_empty(), "the install released its pending row");
        db.put_install(&Install { version: Some("0.2.0".into()), updated_at: 5, installed_at: 5, ..install("graveyard") }).unwrap();
        let found = db.install("graveyard").unwrap().unwrap();
        assert_eq!((found.version.as_deref(), found.installed_at, found.updated_at), (Some("0.2.0"), 1, 5));
        assert_eq!(db.remove_install("graveyard").unwrap().map(|i| i.id), Some("graveyard".to_owned()));
        assert_eq!(db.tombstones().unwrap(), [("github.com/o/r".to_owned(), "graveyard".to_owned())]);
        assert!(db.installs().unwrap().is_empty());
        db.put_install(&install("graveyard")).unwrap();
        assert!(db.tombstones().unwrap().is_empty());
    }

    #[test]
    fn a_source_is_trusted_once_and_untrusting_says_whether_it_was() {
        let db = PluginDb::open_in_memory().unwrap();
        db.trust("github.com/o/r", "https://github.com/o/r", "o", Truster { kind: "person", by: "hay" }).unwrap();
        db.trust("github.com/o/r", "git@github.com:o/r.git", "o", Truster { kind: "agent", by: "s1" }).unwrap();
        let trusted = db.trusted().unwrap();
        assert_eq!(trusted.len(), 1);
        assert_eq!((trusted[0].trusted_by_kind.as_str(), trusted[0].trusted_by.as_str()), ("person", "hay"), "the first trust keeps who did it");
        assert!(db.is_trusted("github.com/o/r").unwrap());
        assert!(db.untrust("github.com/o/r").unwrap());
        assert!(!db.untrust("github.com/o/r").unwrap());
    }

    #[test]
    fn trust_from_before_http_had_its_own_key_moves_to_what_was_trusted() {
        const BEFORE: usize = 6;
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..BEFORE] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", BEFORE as u32).unwrap();
        for (id, source, key) in [("open", "http://h/both", "h/both"), ("safe", "https://h/both", "h/both"), ("rides", "http://h/tls", "h/tls")] {
            conn.execute("INSERT INTO installs VALUES ('local', ?1, ?2, ?3, 'c', 'p', 'f', 'default', NULL, NULL, NULL, 0, 'd', '/p', '', '{}', 1, 1)", params![id, source, key]).unwrap();
        }
        for (source, key) in [("http://h/both", "h/both"), ("https://h/tls", "h/tls"), ("git://h/alone", "h/alone")] {
            conn.execute("INSERT INTO trusted_sources VALUES ('local', ?1, ?2, 'c', 1, 'person', 'hay')", params![key, source]).unwrap();
        }
        for (id, source, key) in [("asks", "http://h/new", "h/new"), ("asks-tls", "https://h/new", "h/new")] {
            conn.execute(
                "INSERT INTO pending_installs (machine, id, spec, source, source_key, collection, adds, requested_at) VALUES ('local', ?1, 'p', ?2, ?3, 'c', '{}', 1)",
                params![id, source, key],
            )
            .unwrap();
        }
        let db = PluginDb::configure(conn).unwrap();
        let waiting: Vec<(String, String)> = db.pending().unwrap().into_iter().map(|p| (p.id, p.source_key)).collect();
        assert_eq!(waiting, [("asks", "http://h/new"), ("asks-tls", "h/new")].map(|(id, key)| (id.to_owned(), key.to_owned())));
        let trusted: Vec<(String, String)> = db.trusted().unwrap().into_iter().map(|t| (t.source_key, t.source)).collect();
        let expected = [("git://h/alone", "git://h/alone"), ("h/both", "https://h/both"), ("h/tls", "https://h/tls"), ("http://h/both", "http://h/both")];
        assert_eq!(trusted, expected.map(|(key, source)| (key.to_owned(), source.to_owned())));
        let asks: Vec<(String, bool)> = db.installs().unwrap().into_iter().map(|i| (i.id, !db.is_trusted(&i.source_key).unwrap())).collect();
        assert_eq!(asks, [("open".to_owned(), false), ("rides".to_owned(), true), ("safe".to_owned(), false)], "only http under trust given to https asks again");
    }

    #[test]
    fn a_plugin_that_left_the_index_keeps_its_default_when_it_returns() {
        let mut db = PluginDb::open_in_memory().unwrap();
        db.sync(&[seen("/c", &["a"])]).unwrap();
        db.sync(&[seen("/c", &[])]).unwrap();
        assert_eq!(enabled(&db.sync(&[seen("/c", &["a"])]).unwrap(), "/c", "a"), Some(true));
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("plugins", super::MIGRATIONS);
    }
}
