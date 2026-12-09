//! Releases v0.1.113 to v0.1.118 wrote memories with `project` and `repo` columns. e7a0001d replaced them with `scope`
//! in place and restarted the version count, so such a database carries a `user_version` that today's migrations read
//! as a different schema: at 1 it gained approvals and later steps on top of the old columns, at 2 or 3 the next step
//! failed on a missing `approved_at` and the daemon could not start. The shape tells the two apart, the version cannot.
//!
//! The repair turns the old table into `SCHEMA`'s at version 1 and lets every later migration run again. What those
//! steps added to an old-shape database is dropped first: approvals, uses and feedback use ids. Nothing could have
//! written them, because every read of that database failed on the missing `scope`.

use std::path::Path;

use rusqlite::{Connection, Transaction};

use crate::model::MemoryError;

/// Repairs the database at `path` when it has the old shape, after a copy under `backups`. Any other file is left alone.
pub(crate) fn repair(path: &Path) -> Result<(), MemoryError> {
    if !path.exists() {
        return Ok(());
    }
    let mut conn = Connection::open(path)?;
    if !has_column(&conn, "memories", "project")? {
        return Ok(());
    }
    ktrlr_kernel::db::back_up(path, "pre-scope-memories.db")?;
    let tx = conn.transaction()?;
    rewrite(&tx)?;
    tx.pragma_update(None, "user_version", 1)?;
    tx.commit()?;
    Ok(())
}

fn rewrite(tx: &Transaction) -> Result<(), MemoryError> {
    tx.execute_batch(
        "DROP INDEX IF EXISTS memories_repo;
         DROP INDEX IF EXISTS memories_project;
         ALTER TABLE memories ADD COLUMN scope TEXT NOT NULL DEFAULT '';
         UPDATE memories SET scope = CASE WHEN repo != '' THEN 'repo/' || repo WHEN project != '' THEN 'project/' || project ELSE 'global' END;
         ALTER TABLE memories DROP COLUMN project;
         ALTER TABLE memories DROP COLUMN repo;
         CREATE INDEX memories_scope ON memories(scope, status);
         DROP TABLE IF EXISTS memory_uses;
         DROP TABLE IF EXISTS memory_use_totals;
         DROP INDEX IF EXISTS memory_feedback_use;",
    )?;
    if !has_column(tx, "memories", "visibility")? {
        tx.execute_batch("ALTER TABLE memories ADD COLUMN visibility TEXT NOT NULL DEFAULT 'shared' CHECK (visibility IN ('shared','private'));")?;
    }
    for column in ["approved_at", "approved_by", "approved_kind"] {
        if has_column(tx, "memories", column)? {
            tx.execute_batch(&format!("ALTER TABLE memories DROP COLUMN {column};"))?;
        }
    }
    if has_column(tx, "memory_feedback", "use_id")? {
        tx.execute_batch("ALTER TABLE memory_feedback DROP COLUMN use_id;")?;
    }
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2", [table, column], |row| row.get::<_, i64>(0)).map(|n| n > 0)
}
