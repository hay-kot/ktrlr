//! The `kv.*` ops: this machine's key/value records in `kv.db`. A call that
//! names another machine is forwarded there by the router, so every record
//! here is this daemon's own.

use std::path::Path;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::kv::{DEFAULT_LIST_LIMIT, KvDelete, KvEntry, KvGet, KvList, KvListOut, KvSet};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::Router;

const MIGRATIONS: &[&str] = &["
CREATE TABLE kv (
  machine TEXT NOT NULL, ns TEXT NOT NULL, key TEXT NOT NULL,
  value TEXT, version INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (machine, ns, key));
"];

pub struct KvStore {
    conn: Connection,
}

fn store_error(e: rusqlite::Error) -> RpcError {
    RpcError::new(ErrorKind::Internal, format!("kv store: {e}"))
}

impl KvStore {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> anyhow::Result<Self> {
        conn.busy_timeout(Duration::from_millis(5000))?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(found as usize <= MIGRATIONS.len(), "kv.db is from a newer ktrl");
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as u32 + 1)?;
            tx.commit()?;
        }
        Ok(KvStore { conn })
    }

    fn row(conn: &Connection, ns: &str, key: &str) -> Result<KvEntry, RpcError> {
        let found = conn
            .query_row("SELECT value, version, updated_at FROM kv WHERE machine = ? AND ns = ? AND key = ?", params![LOCAL, ns, key], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
            })
            .optional()
            .map_err(store_error)?;
        let (value, version, updated_at) = match found {
            Some((text, version, at)) => (
                text.map_or(Ok(Value::Null), |t| serde_json::from_str(&t)).map_err(|e| RpcError::new(ErrorKind::Internal, format!("kv store holds bad JSON: {e}")))?,
                version as u64,
                Some(Timestamp(at)),
            ),
            None => (Value::Null, 0, None),
        };
        Ok(KvEntry { machine: LOCAL.to_owned(), ns: ns.to_owned(), key: key.to_owned(), value, version, updated_at })
    }

    pub fn get(&self, ns: &str, key: &str) -> Result<KvEntry, RpcError> {
        Self::row(&self.conn, ns, key)
    }

    /// Writes `value` (None deletes) when the record is at `expect`, or always without it. The check and the write are one transaction.
    pub fn put(&mut self, ns: &str, key: &str, value: Option<&Value>, expect: Option<u64>) -> Result<KvEntry, RpcError> {
        let tx = self.conn.transaction().map_err(store_error)?;
        let current = Self::row(&tx, ns, key)?;
        if let Some(expect) = expect.filter(|v| *v != current.version) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{ns}/{key} is at version {}, not {expect}; nothing changed", current.version))
                .hint("read it with kv.get and try again with that version")
                .detail(serde_json::to_value(&current).unwrap_or_default()));
        }
        if value.is_none() && current.value.is_null() {
            return Ok(current);
        }
        let text = value.map(|v| serde_json::to_string(v).expect("a JSON value serializes"));
        let version = current.version + 1;
        tx.execute(
            "INSERT INTO kv (machine, ns, key, value, version, updated_at) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (machine, ns, key) DO UPDATE SET value = excluded.value, version = excluded.version, updated_at = excluded.updated_at",
            params![LOCAL, ns, key, text, version as i64, Timestamp::now().0],
        )
        .map_err(store_error)?;
        let written = Self::row(&tx, ns, key)?;
        tx.commit().map_err(store_error)?;
        Ok(written)
    }

    pub fn list(&self, ns: &str, prefix: Option<&str>, limit: usize) -> Result<KvListOut, RpcError> {
        let pattern = format!("{}%", prefix.unwrap_or_default().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let mut stmt = self.conn.prepare("SELECT key FROM kv WHERE machine = ? AND ns = ? AND value IS NOT NULL AND key LIKE ? ESCAPE '\\' ORDER BY key LIMIT ?").map_err(store_error)?;
        let keys: Vec<String> = stmt.query_map(params![LOCAL, ns, pattern, limit as i64 + 1], |row| row.get(0)).map_err(store_error)?.collect::<Result<_, _>>().map_err(store_error)?;
        let more = keys.len() > limit;
        let entries = keys.iter().take(limit).map(|key| Self::row(&self.conn, ns, key)).collect::<Result<_, _>>()?;
        Ok(KvListOut { entries, more })
    }
}

/// `value` is null after a delete. Views that mirror a namespace (group colours) read it from here instead of polling `kv.list`.
fn publish_changed(state: &mut crate::State, entry: &KvEntry) {
    state.hub.publish(Topic::Kv, "kv.changed", json!({ "machine": LOCAL, "ns": entry.ns, "key": entry.key, "value": entry.value }));
}

pub fn kv_handlers(router: &mut Router) {
    router.bind::<KvGet>(|ctx, input| ctx.state.kv.get(&input.ns, &input.key));
    router.bind::<KvSet>(|ctx, input| {
        let written = ctx.state.kv.put(&input.ns, &input.key, Some(&input.value), input.version)?;
        publish_changed(&mut ctx.state, &written);
        Ok(written)
    });
    router.bind::<KvDelete>(|ctx, input| {
        let before = ctx.state.kv.get(&input.ns, &input.key)?.version;
        let written = ctx.state.kv.put(&input.ns, &input.key, None, input.version)?;
        if written.version != before {
            publish_changed(&mut ctx.state, &written);
        }
        Ok(written)
    });
    router.bind::<KvList>(|ctx, input| ctx.state.kv.list(&input.ns, input.prefix.as_deref(), input.limit.unwrap_or(DEFAULT_LIST_LIMIT)));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn compare_and_set_applies_only_at_the_version_read() {
        let mut kv = KvStore::open_in_memory().unwrap();
        assert_eq!((kv.get("orc", "lane").unwrap().version, kv.get("orc", "lane").unwrap().value), (0, Value::Null));
        let first = kv.put("orc", "lane", Some(&json!({"owner": "a"})), Some(0)).unwrap();
        assert_eq!(first.version, 1);
        let lost = kv.put("orc", "lane", Some(&json!({"owner": "b"})), Some(0)).unwrap_err();
        assert_eq!(lost.kind(), ErrorKind::Conflict);
        assert_eq!(kv.get("orc", "lane").unwrap().value, json!({"owner": "a"}), "a lost race changes nothing");
        assert_eq!(kv.put("orc", "lane", Some(&json!(2)), None).unwrap().version, 2, "without a version the write always applies");
    }

    #[test]
    fn a_delete_keeps_the_version_so_an_old_read_cannot_win() {
        let mut kv = KvStore::open_in_memory().unwrap();
        kv.put("orc", "k", Some(&json!("x")), None).unwrap();
        let deleted = kv.put("orc", "k", None, Some(1)).unwrap();
        assert_eq!((deleted.version, deleted.value), (2, Value::Null));
        assert_eq!(kv.put("orc", "k", None, None).unwrap().version, 2, "deleting nothing changes nothing");
        assert_eq!(kv.put("orc", "k", Some(&json!("y")), Some(0)).unwrap_err().kind(), ErrorKind::Conflict);
        assert_eq!(kv.put("orc", "k", Some(&json!("y")), Some(2)).unwrap().version, 3);
    }

    #[test]
    fn a_list_holds_values_only_by_key_with_a_literal_prefix() {
        let mut kv = KvStore::open_in_memory().unwrap();
        for key in ["lane/b", "lane/a", "lane_x", "other"] {
            kv.put("orc", key, Some(&json!(key)), None).unwrap();
        }
        kv.put("orc", "lane/gone", Some(&json!(1)), None).unwrap();
        kv.put("orc", "lane/gone", None, None).unwrap();
        kv.put("elsewhere", "lane/z", Some(&json!(1)), None).unwrap();
        let keys = |out: KvListOut| out.entries.into_iter().map(|e| e.key).collect::<Vec<_>>();
        assert_eq!(keys(kv.list("orc", Some("lane/"), 10).unwrap()), ["lane/a", "lane/b"]);
        assert_eq!(keys(kv.list("orc", Some("lane_"), 10).unwrap()), ["lane_x"], "_ is not a wildcard");
        let page = kv.list("orc", None, 2).unwrap();
        assert!(page.more);
        assert_eq!(keys(page), ["lane/a", "lane/b"]);
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("kv", super::MIGRATIONS);
    }
}
