use std::path::Path;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_proto::glob::glob_match;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::{Map, Value, json};

use crate::model::{
    Approval, ApproverKind, Author, AuthorKind, Change, Cite, Feedback, Link, LinkKind, ListFilter, Memory, MemoryError, MemoryUpdate, MemoryUse, NewFeedback, NewLink, NewMemory, NewUse, Retired,
    Revision, Usage, UseOp, Visibility, limits, parse_scope, repo_scope, scope_kind,
};
use crate::secrets;

pub const MEMORY_PREFIX: &str = "mem-";
const LINK_PREFIX: &str = "ml-";
const FEEDBACK_PREFIX: &str = "mf-";
const USE_PREFIX: &str = "mu-";

const ACTIVE: &str = "active";
const RETIRED: &str = "retired";

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &[SCHEMA, APPROVAL, USES, APPROVER_KIND, USE_FEEDBACK];

/// One row per memory a call returned, and the counts per op that outlive the rows.
pub(crate) const USES: &str = "
CREATE TABLE memory_uses (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  op TEXT NOT NULL, session TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', workspace TEXT NOT NULL DEFAULT '',
  context TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL);
CREATE INDEX memory_uses_memory ON memory_uses(memory_id, created_at);
CREATE TABLE memory_use_totals (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, op TEXT NOT NULL,
  count INTEGER NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY (memory_id, op));
";

/// Every approval before this column was a person's.
/// Feedback may name the use it answers, so a use shows what came of it.
const USE_FEEDBACK: &str = "
ALTER TABLE memory_feedback ADD COLUMN use_id TEXT NOT NULL DEFAULT '';
CREATE INDEX memory_feedback_use ON memory_feedback(use_id) WHERE use_id != '';
";

const APPROVER_KIND: &str = "
ALTER TABLE memories ADD COLUMN approved_kind TEXT NOT NULL DEFAULT '';
UPDATE memories SET approved_kind = 'person' WHERE approved_at > 0;
";

const APPROVAL: &str = "
ALTER TABLE memories ADD COLUMN approved_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memories ADD COLUMN approved_by TEXT NOT NULL DEFAULT '';
";

pub(crate) const SCHEMA: &str = "
CREATE TABLE memories (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL DEFAULT 'local',
  scope TEXT NOT NULL,
  title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active',
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human','agent')),
  author_agent TEXT NOT NULL DEFAULT '', author_session TEXT NOT NULL DEFAULT '', author_user TEXT NOT NULL DEFAULT '',
  visibility TEXT NOT NULL DEFAULT 'shared' CHECK (visibility IN ('shared','private')),
  props TEXT NOT NULL DEFAULT '{}',
  retired_at INTEGER NOT NULL DEFAULT 0, retired_by TEXT NOT NULL DEFAULT '', retired_reason TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX memories_scope ON memories(scope, status);
CREATE TABLE memory_paths (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, glob TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, glob));
CREATE TABLE memory_tags (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, tag TEXT NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (memory_id, tag));
CREATE INDEX memory_tags_tag ON memory_tags(tag COLLATE NOCASE);
CREATE TABLE memory_cites (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, path TEXT NOT NULL, quote TEXT NOT NULL, position INTEGER NOT NULL);
CREATE INDEX memory_cites_memory ON memory_cites(memory_id);
CREATE TABLE memory_links (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  rel TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, path TEXT NOT NULL DEFAULT '',
  by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_links_memory ON memory_links(memory_id);
CREATE INDEX memory_links_target ON memory_links(target);
CREATE TABLE memory_feedback (
  id TEXT PRIMARY KEY, memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  verdict TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', by_kind TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE INDEX memory_feedback_memory ON memory_feedback(memory_id);
CREATE TABLE memory_revisions (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, rev INTEGER NOT NULL,
  by TEXT NOT NULL DEFAULT '', before TEXT NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (memory_id, rev));
CREATE VIRTUAL TABLE memory_fts USING fts5(id UNINDEXED, title, body);
";

const COLUMNS: &str = "m.id, m.machine, m.scope, m.title, m.body, m.kind, m.status, m.author_kind, m.author_agent, m.author_session, m.author_user, m.props, m.retired_at, m.retired_by, m.retired_reason, m.created_at, m.updated_at, m.visibility, m.approved_at, m.approved_by, m.approved_kind";

/// accurate +1, wrong -2, outdated -1, anything else 0.
const SCORE: &str = "(SELECT COALESCE(SUM(CASE f.verdict WHEN 'accurate' THEN 1 WHEN 'wrong' THEN -2 WHEN 'outdated' THEN -1 ELSE 0 END), 0) FROM memory_feedback f WHERE f.memory_id = m.id)";

pub struct MemoryStore {
    conn: Connection,
    clock: Box<dyn Fn() -> Timestamp + Send>,
    ids: Box<dyn FnMut(&str) -> String + Send>,
}

impl MemoryStore {
    pub fn open(path: &Path) -> Result<Self, MemoryError> {
        let conn = Connection::open(path)?;
        // A newer database must be refused before any pragma or write touches it.
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let known = MIGRATIONS.len() as u32;
        if found > known {
            return Err(MemoryError::TooNew { found, known });
        }
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        Self::configure(conn)
    }

    pub fn open_in_memory() -> Result<Self, MemoryError> {
        Self::configure(Connection::open_in_memory()?)
    }

    fn configure(mut conn: Connection) -> Result<Self, MemoryError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(Duration::from_millis(5000))?;
        migrate(&mut conn)?;
        Ok(MemoryStore { conn, clock: Box::new(Timestamp::now), ids: Box::new(ktrlr_kernel::random_id) })
    }

    pub fn with_clock(mut self, clock: impl Fn() -> Timestamp + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// The closure receives the id prefix (`mem-`, `ml-` or `mf-`) and returns the full id.
    pub fn with_ids(mut self, ids: impl FnMut(&str) -> String + Send + 'static) -> Self {
        self.ids = Box::new(ids);
        self
    }

    #[cfg(test)]
    pub(crate) fn conn_for_test(&self) -> &Connection {
        &self.conn
    }

    /// Adds a memory. `id` is for a copy that keeps the original's id; None makes a new one.
    pub fn add(&mut self, new: NewMemory, id: Option<&str>) -> Result<(Memory, Change), MemoryError> {
        check_new(&new)?;
        let now = (self.clock)();
        let id = match id {
            Some(id) => id.to_owned(),
            None => (self.ids)(MEMORY_PREFIX),
        };
        let tx = self.conn.transaction()?;
        if exists(&tx, &id)? {
            return Err(MemoryError::Invalid(format!("memory {id} already exists on this machine")));
        }
        tx.execute(
            "INSERT INTO memories (id, scope, title, body, kind, status, author_kind, author_agent, author_session, author_user, props, created_at, updated_at, visibility)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13)",
            params![
                id,
                new.scope.trim(),
                new.title.trim(),
                new.body,
                new.kind.trim(),
                status_or_active(&new.status),
                new.author.kind.as_str(),
                new.author.agent,
                new.author.session,
                new.author.user,
                Value::Object(new.props).to_string(),
                now.0,
                new.visibility.as_str()
            ],
        )?;
        write_paths(&tx, &id, &new.paths)?;
        write_tags(&tx, &id, &ktrlr_kernel::tags::normalize(&new.tags))?;
        write_cites(&tx, &id, &new.cites)?;
        for link in &new.links {
            insert_link(&tx, &mut self.ids, &id, link, &author_name(&new.author), now)?;
        }
        write_fts(&tx, &id)?;
        let memory = get(&tx, &id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Created(memory)))
    }

    pub fn get(&self, id: &str) -> Result<Memory, MemoryError> {
        get(&self.conn, id)
    }

    /// Records that calls returned these memories, and answers each use's id in order. A show of a memory that the same session
    /// showed within `show_window` records nothing and answers None, so a client that reads one memory again and again counts
    /// once. A memory gone since the call records nothing either.
    /// Past `keep` rows of a memory, its oldest go, so one memory recalled in every session cannot grow the table without
    /// end; its totals keep the count.
    pub fn record_uses(&mut self, uses: &[NewUse], show_window: Duration, keep: usize) -> Result<Vec<Option<String>>, MemoryError> {
        let now = (self.clock)();
        let since = now.0.saturating_sub(i64::try_from(show_window.as_nanos()).unwrap_or(i64::MAX));
        let tx = self.conn.transaction()?;
        let mut ids = Vec::with_capacity(uses.len());
        for one in uses {
            let repeat = one.op == UseOp::Show
                && !one.session.is_empty()
                && tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM memory_uses WHERE memory_id = ?1 AND op = 'show' AND session = ?2 AND created_at > ?3)",
                    params![one.memory_id, one.session, since],
                    |row| row.get::<_, bool>(0),
                )?;
            if repeat || !exists(&tx, &one.memory_id)? {
                ids.push(None);
                continue;
            }
            let id = (self.ids)(USE_PREFIX);
            tx.execute(
                "INSERT INTO memory_uses (id, memory_id, op, session, repo, workspace, context, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, one.memory_id, one.op.as_str(), one.session, one.repo, one.workspace, one.context.to_string(), now.0],
            )?;
            tx.execute(
                "INSERT INTO memory_use_totals (memory_id, op, count, last_at) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT (memory_id, op) DO UPDATE SET count = count + 1, last_at = excluded.last_at",
                params![one.memory_id, one.op.as_str(), now.0],
            )?;
            ids.push(Some(id));
        }
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let mut touched: Vec<&str> = uses.iter().map(|one| one.memory_id.as_str()).collect();
        touched.sort_unstable();
        touched.dedup();
        for memory_id in touched {
            tx.execute(
                "DELETE FROM memory_uses WHERE memory_id = ?1 AND id NOT IN
                 (SELECT id FROM memory_uses WHERE memory_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2)",
                params![memory_id, keep],
            )?;
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Removes the use rows older than `retention` before `now`, and each memory's rows past its newest `keep`. The totals
    /// stay, so a memory's counts and last use do not drop. Answers how many rows went.
    pub fn prune_uses(&mut self, now: Timestamp, retention: Duration, keep: usize) -> Result<usize, MemoryError> {
        let before = now.0.saturating_sub(i64::try_from(retention.as_nanos()).unwrap_or(i64::MAX));
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let tx = self.conn.transaction()?;
        let old = tx.execute("DELETE FROM memory_uses WHERE created_at < ?1", [before])?;
        let surplus = tx.execute(
            "DELETE FROM memory_uses WHERE id IN (SELECT id FROM
             (SELECT id, ROW_NUMBER() OVER (PARTITION BY memory_id ORDER BY created_at DESC, id DESC) AS n FROM memory_uses) WHERE n > ?1)",
            [keep],
        )?;
        tx.commit()?;
        Ok(old + surplus)
    }

    /// The memory's uses, newest first: at most `limit`, older than `before` (the last row of the page before) when given.
    pub fn uses(&self, id: &str, limit: usize, before: Option<(Timestamp, &str)>) -> Result<Vec<MemoryUse>, MemoryError> {
        self.get(id)?;
        let (at, after_id) = before.map_or((i64::MAX, ""), |(at, use_id)| (at.0, use_id));
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, memory_id, op, session, repo, workspace, context, created_at FROM memory_uses
             WHERE memory_id = ?1 AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT ?4",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // An `after_id` of "" with i64::MAX leaves every row in: no id sorts below "" and no time reaches i64::MAX.
        let rows = stmt.query_map(params![id, at, after_id, limit], |row| {
            let op: String = row.get(2)?;
            let context: String = row.get(6)?;
            Ok(MemoryUse {
                id: row.get(0)?,
                memory_id: row.get(1)?,
                op: UseOp::parse(&op).unwrap_or(UseOp::Recall),
                session: row.get(3)?,
                repo: row.get(4)?,
                workspace: row.get(5)?,
                context: serde_json::from_str(&context).unwrap_or(Value::Null),
                created_at: Timestamp(row.get(7)?),
                acted: Vec::new(),
            })
        })?;
        let mut uses: Vec<MemoryUse> = rows.collect::<Result<_, _>>()?;
        let mut verdicts = self.conn.prepare_cached("SELECT verdict FROM memory_feedback WHERE use_id = ?1 ORDER BY created_at, id")?;
        for one in &mut uses {
            one.acted = verdicts.query_map([&one.id], |row| row.get(0))?.collect::<Result<_, _>>()?;
        }
        Ok(uses)
    }

    /// How often calls returned the memory. A memory no call returned has zero counts.
    pub fn usage(&self, id: &str) -> Result<Usage, MemoryError> {
        let mut stmt = self.conn.prepare_cached("SELECT op, count, last_at FROM memory_use_totals WHERE memory_id = ?1")?;
        let rows = stmt.query_map([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)))?;
        let mut usage = Usage::default();
        for row in rows {
            let (op, count, last_at) = row?;
            let count = u64::try_from(count).unwrap_or(0);
            match op.as_str() {
                "recall" => usage.uses.recall = count,
                "search" => usage.uses.search = count,
                "show" => usage.uses.show = count,
                _ => continue,
            }
            usage.recalled_count += count;
            if usage.last_recalled_at.as_ref().is_none_or(|at| at.0 < last_at) {
                usage.last_recalled_at = Some(Timestamp(last_at));
            }
        }
        Ok(usage)
    }

    /// The memory's links, oldest first.
    pub fn links(&self, id: &str) -> Result<Vec<Link>, MemoryError> {
        self.get(id)?;
        links(&self.conn, id)
    }

    /// The memory's feedback, oldest first.
    pub fn feedback(&self, id: &str) -> Result<Vec<Feedback>, MemoryError> {
        self.get(id)?;
        let mut stmt = self.conn.prepare("SELECT id, verdict, note, by_kind, by, created_at, use_id FROM memory_feedback WHERE memory_id = ?1 ORDER BY created_at, id")?;
        let rows = stmt.query_map([id], |row| {
            let by_kind: String = row.get(3)?;
            Ok(Feedback {
                id: row.get(0)?,
                verdict: row.get(1)?,
                note: row.get(2)?,
                by_kind: AuthorKind::parse(&by_kind).unwrap_or(AuthorKind::Human),
                by: row.get(4)?,
                created_at: Timestamp(row.get(5)?),
                use_id: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The memory's revisions, oldest first.
    pub fn revisions(&self, id: &str) -> Result<Vec<Revision>, MemoryError> {
        self.get(id)?;
        revisions(&self.conn, id, 0)
    }

    /// Newest change first.
    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Memory>, MemoryError> {
        self.query(filter, None).map(|rows| rows.into_iter().map(|(memory, _)| memory).collect())
    }

    /// The memories whose title or body hold every word of `query`, best match first, each with a snippet of the match.
    pub fn search(&self, query: &str, filter: &ListFilter) -> Result<Vec<(Memory, String)>, MemoryError> {
        let words = fts_query(query);
        if words.is_empty() {
            return Err(MemoryError::Invalid("the search has no words".into()));
        }
        self.query(filter, Some(&words))
    }

    fn query(&self, filter: &ListFilter, words: Option<&str>) -> Result<Vec<(Memory, String)>, MemoryError> {
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let bind = |values: &mut Vec<rusqlite::types::Value>, value: rusqlite::types::Value| {
            values.push(value);
            format!("?{}", values.len())
        };
        let (from, snippet, order) = match words {
            Some(words) => {
                let at = bind(&mut values, words.to_owned().into());
                clauses.push(format!("memory_fts MATCH {at}"));
                ("memory_fts JOIN memories m ON m.id = memory_fts.id", "snippet(memory_fts, 2, '[', ']', '...', 12)", "bm25(memory_fts), m.updated_at DESC, m.id")
            }
            None => ("memories m", "''", "m.updated_at DESC, m.id"),
        };
        if !filter.ids.is_empty() {
            let marks: Vec<String> = filter.ids.iter().map(|id| bind(&mut values, id.clone().into())).collect();
            clauses.push(format!("m.id IN ({})", marks.join(", ")));
        }
        if let Some(scope) = filter.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            match scope.strip_suffix('*').filter(|prefix| prefix.ends_with('/')) {
                Some(prefix) => {
                    let at = bind(&mut values, prefix.to_owned().into());
                    clauses.push(format!("substr(m.scope, 1, length({at})) = {at} COLLATE NOCASE"));
                }
                None => {
                    let at = bind(&mut values, scope.to_owned().into());
                    clauses.push(format!("m.scope = {at} COLLATE NOCASE"));
                }
            }
        }
        for (column, value) in [("m.kind", &filter.kind), ("m.status", &filter.status)] {
            if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
                let at = bind(&mut values, value.to_owned().into());
                clauses.push(format!("{column} = {at} COLLATE NOCASE"));
            }
        }
        if let Some(kind) = filter.author_kind {
            let at = bind(&mut values, kind.as_str().to_owned().into());
            clauses.push(format!("m.author_kind = {at}"));
        }
        if let Some(tag) = filter.tag.as_deref().filter(|t| !t.trim().is_empty()) {
            let at = bind(&mut values, tag.trim().to_owned().into());
            let mut either = format!("(EXISTS (SELECT 1 FROM memory_tags t WHERE t.memory_id = m.id AND t.tag = {at} COLLATE NOCASE) OR m.scope = {at} COLLATE NOCASE");
            if !filter.tag_repos.is_empty() {
                let marks: Vec<String> = filter.tag_repos.iter().map(|repo| bind(&mut values, repo_scope(repo).into())).collect();
                either.push_str(&format!(" OR m.scope COLLATE NOCASE IN ({})", marks.join(", ")));
            }
            either.push(')');
            clauses.push(either);
        }
        if let Some(viewer) = &filter.viewer {
            let at = bind(&mut values, viewer.clone().into());
            clauses.push(format!("(m.visibility = 'shared' OR m.author_user = {at})"));
        }
        if let Some(owner) = &filter.owner {
            let at = bind(&mut values, owner.clone().into());
            clauses.push(format!("m.author_user = {at}"));
        }
        if let Some(approved) = filter.approved {
            clauses.push(format!("m.approved_at {} 0", if approved { "!=" } else { "=" }));
        }
        if let Some(below) = filter.score_below {
            let at = bind(&mut values, below.into());
            clauses.push(format!("{SCORE} < {at}"));
        }
        let mut sql = format!("SELECT {COLUMNS}, {SCORE}, {snippet} FROM {from}");
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY ");
        sql.push_str(order);
        // A path filter runs on the globs after the query, so the limit has to wait for it.
        if filter.limit > 0 && filter.path.is_none() {
            sql.push_str(&format!(" LIMIT {}", filter.limit));
        }
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| Ok((row_memory(row)?, row.get::<_, String>(22)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (mut memory, snippet) = row?;
            fill(&self.conn, &mut memory)?;
            if let Some(path) = filter.path.as_deref()
                && !covers(&memory.paths, path)
            {
                continue;
            }
            out.push((memory, snippet));
            if filter.limit > 0 && out.len() == filter.limit {
                break;
            }
        }
        Ok(out)
    }

    /// Applies `update` and records the old values as a revision by `by`.
    pub fn update(&mut self, id: &str, by: &str, update: MemoryUpdate) -> Result<(Memory, Change), MemoryError> {
        if update.is_empty() {
            return Err(MemoryError::Invalid("nothing to change".into()));
        }
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = get(&tx, id)?;
        let mut old = Map::new();
        apply(&tx, &mut self.ids, &before, by, &update, now, &mut old)?;
        finish(&tx, id, by, now, old)?;
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    /// Whether any memory, live or retired, has the scope `scope` exactly as stored.
    pub fn holds_scope(&self, scope: &str) -> Result<bool, MemoryError> {
        Ok(self.conn.query_row("SELECT EXISTS (SELECT 1 FROM memories WHERE scope = ?1)", [scope], |row| row.get(0))?)
    }

    /// Moves every memory in scope `from` to scope `to`, in one transaction, each with a revision so its history shows the move.
    /// Used when the piece a scope names is renamed (`workspace/<key>`). Memories already in `to` stay: a memory is its own record,
    /// so the two sets join without duplicates.
    pub fn rename_scope(&mut self, from: &str, to: &str, by: &str) -> Result<Vec<Change>, MemoryError> {
        let to = parse_scope(to)?;
        if from == to {
            return Ok(Vec::new());
        }
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let ids: Vec<String> = tx.prepare("SELECT id FROM memories WHERE scope = ?1 ORDER BY id")?.query_map([from], |row| row.get(0))?.collect::<Result<_, _>>()?;
        let update = MemoryUpdate { scope: Some(to), ..MemoryUpdate::default() };
        let mut changes = Vec::with_capacity(ids.len());
        for id in &ids {
            let before = get(&tx, id)?;
            let mut old = Map::new();
            apply(&tx, &mut self.ids, &before, by, &update, now, &mut old)?;
            finish(&tx, id, by, now, old)?;
            changes.push(Change::Updated(get(&tx, id)?));
        }
        tx.commit()?;
        Ok(changes)
    }

    /// Undoes every revision from `rev` on, newest first, as one new revision.
    pub fn revert(&mut self, id: &str, by: &str, rev: u32) -> Result<(Memory, Change), MemoryError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        get(&tx, id)?;
        let undone = revisions(&tx, id, rev)?;
        if undone.is_empty() {
            return Err(MemoryError::NotFound(format!("memory {id} has no revision {rev} or later")));
        }
        let mut old = Map::new();
        for revision in undone.iter().rev() {
            undo(&tx, &mut self.ids, id, by, revision, now, &mut old)?;
        }
        finish(&tx, id, by, now, old)?;
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    /// Sets the status to retired and records why. The memory and its links stay, so evidence that names it still resolves.
    pub fn retire(&mut self, id: &str, by: &str, reason: &str) -> Result<(Memory, Change), MemoryError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(MemoryError::Invalid("give a reason to retire the memory".into()));
        }
        check_text("reason", reason, limits::NOTE)?;
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = get(&tx, id)?;
        let mut old = Map::new();
        old.insert("status".into(), json!(before.status));
        old.insert("retired".into(), json!(before.retired));
        tx.execute("UPDATE memories SET status = ?2, retired_at = ?3, retired_by = ?4, retired_reason = ?5 WHERE id = ?1", params![id, RETIRED, now.0, by, reason])?;
        finish(&tx, id, by, now, old)?;
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    /// Sets a retired memory active again.
    pub fn restore(&mut self, id: &str, by: &str) -> Result<(Memory, Change), MemoryError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = get(&tx, id)?;
        if before.status == ACTIVE && before.retired.is_none() {
            return Err(MemoryError::Invalid(format!("memory {id} is already active")));
        }
        let mut old = Map::new();
        old.insert("status".into(), json!(before.status));
        old.insert("retired".into(), json!(before.retired));
        tx.execute("UPDATE memories SET status = ?2, retired_at = 0, retired_by = '', retired_reason = '' WHERE id = ?1", params![id, ACTIVE])?;
        finish(&tx, id, by, now, old)?;
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    pub fn add_feedback(&mut self, id: &str, feedback: NewFeedback) -> Result<(Memory, Change), MemoryError> {
        check_word("verdict", &feedback.verdict)?;
        check_text("note", &feedback.note, limits::NOTE)?;
        secret_free("the note", &feedback.note)?;
        let now = (self.clock)();
        let feedback_id = (self.ids)(FEEDBACK_PREFIX);
        let tx = self.conn.transaction()?;
        get(&tx, id)?;
        let use_id = feedback.use_id.trim();
        if !use_id.is_empty() {
            let of: Option<String> = tx.query_row("SELECT memory_id FROM memory_uses WHERE id = ?1", [use_id], |row| row.get(0)).optional()?;
            if of.as_deref() != Some(id) {
                return Err(MemoryError::Invalid(format!("{use_id} is not a use of memory {id}: give the use id that a recall, search or show of it answered")));
            }
        }
        tx.execute(
            "INSERT INTO memory_feedback (id, memory_id, verdict, note, by_kind, by, created_at, use_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![feedback_id, id, feedback.verdict.trim(), feedback.note.trim(), feedback.by_kind.as_str(), feedback.by, now.0, use_id],
        )?;
        tx.execute("UPDATE memories SET updated_at = ?2 WHERE id = ?1", params![id, now.0])?;
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    /// Sets or clears an approval by a person or an agent. It takes no revision and leaves the score alone: an approval is its own signal.
    pub fn approve(&mut self, id: &str, by: &str, kind: ApproverKind, approve: bool) -> Result<(Memory, Change), MemoryError> {
        let now = (self.clock)();
        let tx = self.conn.transaction()?;
        let before = get(&tx, id)?;
        match (before.approved.is_some(), approve) {
            (true, true) => return Err(MemoryError::Invalid(format!("memory {id} is already approved"))),
            (false, false) => return Err(MemoryError::Invalid(format!("memory {id} is not approved"))),
            _ => {}
        }
        if approve {
            tx.execute("UPDATE memories SET approved_at = ?2, approved_by = ?3, approved_kind = ?4, updated_at = ?2 WHERE id = ?1", params![id, now.0, by, kind.as_str()])?;
        } else {
            tx.execute("UPDATE memories SET approved_at = 0, approved_by = '', approved_kind = '', updated_at = ?2 WHERE id = ?1", params![id, now.0])?;
        }
        let memory = get(&tx, id)?;
        tx.commit()?;
        Ok((memory.clone(), Change::Updated(memory)))
    }

    /// Removes the memory with its links, feedback and revisions.
    pub fn delete(&mut self, id: &str) -> Result<Change, MemoryError> {
        let tx = self.conn.transaction()?;
        let memory = get(&tx, id)?;
        tx.execute("DELETE FROM memory_fts WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM memories WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(Change::Deleted(memory))
    }
}

/// Whether a memory with these globs covers `path`. No globs covers every path.
pub fn covers(globs: &[String], path: &str) -> bool {
    globs.is_empty() || globs.iter().any(|glob| glob_match(glob, path, false))
}

fn migrate(conn: &mut Connection) -> Result<(), MemoryError> {
    let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (at, migration) in MIGRATIONS.iter().enumerate().skip(found as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(migration)?;
        tx.pragma_update(None, "user_version", at as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

fn status_or_active(status: &str) -> &str {
    match status.trim() {
        "" => ACTIVE,
        status => status,
    }
}

fn author_name(author: &Author) -> String {
    [&author.session, &author.user, &author.agent].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
}

fn check_text(what: &str, text: &str, max: usize) -> Result<(), MemoryError> {
    let length = text.chars().count();
    if length > max {
        return Err(MemoryError::Invalid(format!("{what} is {length} characters; the maximum is {max}")));
    }
    Ok(())
}

/// A word of an open vocabulary: kind, status, verdict, rel.
fn check_word(what: &str, word: &str) -> Result<(), MemoryError> {
    let word = word.trim();
    if word.is_empty() {
        return Err(MemoryError::Invalid(format!("{what} is empty")));
    }
    check_text(what, word, limits::WORD)?;
    if word.chars().any(|c| c.is_control() || c == ',') {
        return Err(MemoryError::Invalid(format!("{what} {word:?} contains a comma or a control character")));
    }
    Ok(())
}

fn check_title(title: &str) -> Result<(), MemoryError> {
    if title.trim().is_empty() {
        return Err(MemoryError::Invalid("title is empty".into()));
    }
    check_text("title", title.trim(), limits::TITLE)
}

fn check_paths(paths: &[String]) -> Result<(), MemoryError> {
    if paths.len() > limits::PATHS {
        return Err(MemoryError::Invalid(format!("a memory has at most {} paths", limits::PATHS)));
    }
    for glob in paths {
        let glob = glob.trim();
        if glob.is_empty() || glob.starts_with('/') || glob.starts_with('~') || glob.split('/').any(|part| part == "..") || glob.chars().any(char::is_control) {
            return Err(MemoryError::Invalid(format!("path {glob:?} must be a glob relative to the repository root that stays inside it")));
        }
        check_text("a path", glob, 500)?;
    }
    Ok(())
}

/// Globs are relative to a repository root, so only a `repo/` scope has them.
fn check_paths_fit_scope(scope: &str, paths: &[String]) -> Result<(), MemoryError> {
    if !paths.is_empty() && scope_kind(scope) != "repo" {
        return Err(MemoryError::Invalid(format!("paths are globs relative to a repository root, so scope {scope:?} cannot have them: use a repo/<owner>/<name> scope or drop the paths")));
    }
    Ok(())
}

fn check_cites(cites: &[Cite]) -> Result<(), MemoryError> {
    if cites.len() > limits::CITES {
        return Err(MemoryError::Invalid(format!("a memory has at most {} cites", limits::CITES)));
    }
    for cite in cites {
        check_paths(std::slice::from_ref(&cite.path))?;
        if cite.quote.trim().is_empty() {
            return Err(MemoryError::Invalid(format!("the cite of {} has no quote", cite.path)));
        }
        check_text("a quote", &cite.quote, limits::QUOTE)?;
        secret_free("a quote", &cite.quote)?;
    }
    Ok(())
}

fn check_link(link: &NewLink) -> Result<(), MemoryError> {
    check_word("rel", &link.rel)?;
    if link.target.trim().is_empty() {
        return Err(MemoryError::Invalid("a link has no target".into()));
    }
    check_text("a link target", &link.target, 2000)?;
    if link.kind == LinkKind::Drive && link.path.trim().is_empty() {
        return Err(MemoryError::Invalid("a drive link names its document in path".into()));
    }
    secret_free("a link", &link.target)
}

fn check_props(props: &Map<String, Value>) -> Result<(), MemoryError> {
    let text = Value::Object(props.clone()).to_string();
    if text.len() > limits::PROPS_BYTES {
        return Err(MemoryError::Invalid(format!("props are {} bytes; the maximum is {}", text.len(), limits::PROPS_BYTES)));
    }
    secret_free("props", &text)
}

fn secret_free(what: &str, text: &str) -> Result<(), MemoryError> {
    match secrets::suspect(text) {
        Some(rule) => Err(MemoryError::SecretSuspected(what.to_owned(), rule)),
        None => Ok(()),
    }
}

fn check_tags(tags: &[String]) -> Result<(), MemoryError> {
    for tag in tags.iter().filter(|t| !t.trim().is_empty()) {
        ktrlr_kernel::tags::validate(tag).map_err(|e| MemoryError::Invalid(e.to_string()))?;
    }
    Ok(())
}

fn check_new(new: &NewMemory) -> Result<(), MemoryError> {
    check_title(&new.title)?;
    check_text("body", &new.body, limits::BODY)?;
    check_word("kind", &new.kind)?;
    check_word("status", status_or_active(&new.status))?;
    let scope = parse_scope(&new.scope)?;
    check_paths(&new.paths)?;
    check_paths_fit_scope(&scope, &new.paths)?;
    check_tags(&new.tags)?;
    check_cites(&new.cites)?;
    new.links.iter().try_for_each(check_link)?;
    check_owner(new.visibility, &new.author.user)?;
    check_props(&new.props)?;
    secret_free("the title", &new.title)?;
    secret_free("the body", &new.body)
}

/// A private memory belongs to a user, so it needs one.
fn check_owner(visibility: Visibility, user: &str) -> Result<(), MemoryError> {
    if visibility == Visibility::Private && user.trim().is_empty() {
        return Err(MemoryError::Invalid("a private memory needs an author user: set user in the daemon's daemon.json".into()));
    }
    Ok(())
}

fn exists(conn: &Connection, id: &str) -> Result<bool, MemoryError> {
    Ok(conn.query_row("SELECT 1 FROM memories WHERE id = ?1", [id], |_| Ok(())).optional()?.is_some())
}

fn row_memory(row: &Row) -> rusqlite::Result<Memory> {
    let author_kind: String = row.get(7)?;
    let raw_props: String = row.get(11)?;
    let props = match serde_json::from_str::<Value>(&raw_props) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let retired_at: i64 = row.get(12)?;
    let approved_at: i64 = row.get(18)?;
    let retired = (retired_at != 0).then(|| -> rusqlite::Result<Retired> { Ok(Retired { at: Timestamp(retired_at), by: row.get(13)?, reason: row.get(14)? }) }).transpose()?;
    Ok(Memory {
        id: row.get(0)?,
        machine: row.get(1)?,
        scope: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        kind: row.get(5)?,
        status: row.get(6)?,
        paths: Vec::new(),
        tags: Vec::new(),
        cites: Vec::new(),
        author: Author { kind: AuthorKind::parse(&author_kind).unwrap_or(AuthorKind::Human), agent: row.get(8)?, session: row.get(9)?, user: row.get(10)? },
        visibility: Visibility::parse(&row.get::<_, String>(17)?).unwrap_or_default(),
        approved: (approved_at != 0)
            .then(|| -> rusqlite::Result<Approval> { Ok(Approval { at: Timestamp(approved_at), by: row.get(19)?, kind: ApproverKind::parse(&row.get::<_, String>(20)?) }) })
            .transpose()?,
        props,
        retired,
        score: row.get(21)?,
        created_at: Timestamp(row.get(15)?),
        updated_at: Timestamp(row.get(16)?),
    })
}

/// Reads the memory's globs, tags and cites into it.
fn fill(conn: &Connection, memory: &mut Memory) -> Result<(), MemoryError> {
    let strings = |sql: &str| -> Result<Vec<String>, MemoryError> {
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt.query_map([&memory.id], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    };
    memory.paths = strings("SELECT glob FROM memory_paths WHERE memory_id = ?1 ORDER BY position")?;
    memory.tags = strings("SELECT tag FROM memory_tags WHERE memory_id = ?1 ORDER BY position")?;
    let mut stmt = conn.prepare_cached("SELECT path, quote FROM memory_cites WHERE memory_id = ?1 ORDER BY position")?;
    memory.cites = stmt.query_map([&memory.id], |row| Ok(Cite { path: row.get(0)?, quote: row.get(1)? }))?.collect::<Result<_, _>>()?;
    Ok(())
}

fn get(conn: &Connection, id: &str) -> Result<Memory, MemoryError> {
    let sql = format!("SELECT {COLUMNS}, {SCORE} FROM memories m WHERE m.id = ?1");
    let mut memory = conn.query_row(&sql, [id], row_memory).optional()?.ok_or_else(|| MemoryError::NotFound(format!("no memory {id}")))?;
    fill(conn, &mut memory)?;
    Ok(memory)
}

fn links(conn: &Connection, id: &str) -> Result<Vec<Link>, MemoryError> {
    let mut stmt = conn.prepare_cached("SELECT id, rel, kind, target, path, by, created_at FROM memory_links WHERE memory_id = ?1 ORDER BY created_at, id")?;
    let rows = stmt.query_map([id], |row| {
        let kind: String = row.get(2)?;
        Ok(Link {
            id: row.get(0)?,
            rel: row.get(1)?,
            kind: LinkKind::parse(&kind).unwrap_or(LinkKind::Url),
            target: row.get(3)?,
            path: row.get(4)?,
            by: row.get(5)?,
            created_at: Timestamp(row.get(6)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn revisions(conn: &Connection, id: &str, from: u32) -> Result<Vec<Revision>, MemoryError> {
    let mut stmt = conn.prepare_cached("SELECT rev, by, before, created_at FROM memory_revisions WHERE memory_id = ?1 AND rev >= ?2 ORDER BY rev")?;
    let rows = stmt.query_map(params![id, from], |row| {
        let before: String = row.get(2)?;
        let before = match serde_json::from_str::<Value>(&before) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Ok(Revision { rev: row.get(0)?, by: row.get(1)?, before, created_at: Timestamp(row.get(3)?) })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn write_paths(tx: &Transaction, id: &str, paths: &[String]) -> Result<(), MemoryError> {
    tx.execute("DELETE FROM memory_paths WHERE memory_id = ?1", [id])?;
    let mut seen: Vec<&str> = Vec::new();
    for glob in paths.iter().map(|g| g.trim()) {
        if !seen.contains(&glob) {
            tx.execute("INSERT INTO memory_paths (memory_id, glob, position) VALUES (?1, ?2, ?3)", params![id, glob, seen.len() as i64])?;
            seen.push(glob);
        }
    }
    Ok(())
}

fn write_tags(tx: &Transaction, id: &str, tags: &[String]) -> Result<(), MemoryError> {
    tx.execute("DELETE FROM memory_tags WHERE memory_id = ?1", [id])?;
    for (position, tag) in tags.iter().enumerate() {
        tx.execute("INSERT INTO memory_tags (memory_id, tag, position) VALUES (?1, ?2, ?3)", params![id, tag, position as i64])?;
    }
    Ok(())
}

fn write_cites(tx: &Transaction, id: &str, cites: &[Cite]) -> Result<(), MemoryError> {
    tx.execute("DELETE FROM memory_cites WHERE memory_id = ?1", [id])?;
    for (position, cite) in cites.iter().enumerate() {
        tx.execute("INSERT INTO memory_cites (memory_id, path, quote, position) VALUES (?1, ?2, ?3, ?4)", params![id, cite.path.trim(), cite.quote, position as i64])?;
    }
    Ok(())
}

fn write_fts(tx: &Transaction, id: &str) -> Result<(), MemoryError> {
    tx.execute("DELETE FROM memory_fts WHERE id = ?1", [id])?;
    tx.execute("INSERT INTO memory_fts (id, title, body) SELECT id, title, body FROM memories WHERE id = ?1", [id])?;
    Ok(())
}

fn insert_link(tx: &Transaction, ids: &mut Box<dyn FnMut(&str) -> String + Send>, memory_id: &str, link: &NewLink, by: &str, now: Timestamp) -> Result<String, MemoryError> {
    let id = ids(LINK_PREFIX);
    tx.execute(
        "INSERT INTO memory_links (id, memory_id, rel, kind, target, path, by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, memory_id, link.rel.trim(), link.kind.as_str(), link.target.trim(), link.path.trim(), by, now.0],
    )?;
    Ok(id)
}

/// Writes the fields `update` sets and puts each one's old value into `old`.
fn apply(tx: &Transaction, ids: &mut Box<dyn FnMut(&str) -> String + Send>, before: &Memory, by: &str, update: &MemoryUpdate, now: Timestamp, old: &mut Map<String, Value>) -> Result<(), MemoryError> {
    let id = before.id.as_str();
    let text_fields: [(&str, &Option<String>, &str); 5] = [
        ("scope", &update.scope, &before.scope),
        ("title", &update.title, &before.title),
        ("body", &update.body, &before.body),
        ("kind", &update.kind, &before.kind),
        ("status", &update.status, &before.status),
    ];
    for (field, value, was) in text_fields {
        let Some(value) = value else { continue };
        let value = if field == "body" { value.clone() } else { value.trim().to_owned() };
        match field {
            "title" => check_title(&value).and_then(|()| secret_free("the title", &value))?,
            "body" => check_text("body", &value, limits::BODY).and_then(|()| secret_free("the body", &value))?,
            "kind" | "status" => check_word(field, &value)?,
            _ => {
                parse_scope(&value)?;
                let paths = update.paths.as_deref().unwrap_or(&before.paths);
                check_paths_fit_scope(&value, paths)?;
            }
        }
        if value != was {
            old.insert(field.into(), json!(was));
            tx.execute(&format!("UPDATE memories SET {field} = ?2 WHERE id = ?1"), params![id, value])?;
        }
    }
    if let Some(visibility) = update.visibility.filter(|v| *v != before.visibility) {
        check_owner(visibility, &before.author.user)?;
        old.insert("visibility".into(), json!(before.visibility));
        tx.execute("UPDATE memories SET visibility = ?2 WHERE id = ?1", params![id, visibility.as_str()])?;
    }
    if let Some(paths) = &update.paths {
        check_paths(paths)?;
        check_paths_fit_scope(update.scope.as_deref().map_or(&before.scope, |s| s.trim()), paths)?;
        old.insert("paths".into(), json!(before.paths));
        write_paths(tx, id, paths)?;
    }
    if !update.add_tags.is_empty() || !update.remove_tags.is_empty() {
        check_tags(&update.add_tags)?;
        let mut tags = before.tags.clone();
        for tag in ktrlr_kernel::tags::normalize(&update.add_tags) {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
        tags.retain(|t| !update.remove_tags.iter().any(|r| r.trim().eq_ignore_ascii_case(t)));
        if tags != before.tags {
            old.insert("tags".into(), json!(before.tags));
            write_tags(tx, id, &tags)?;
        }
    }
    if let Some(cites) = &update.cites {
        check_cites(cites)?;
        old.insert("cites".into(), json!(before.cites));
        write_cites(tx, id, cites)?;
    }
    if let Some(props) = &update.props {
        let mut merged = before.props.clone();
        for (key, value) in props {
            if value.is_null() {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
        check_props(&merged)?;
        if merged != before.props {
            old.insert("props".into(), Value::Object(before.props.clone()));
            tx.execute("UPDATE memories SET props = ?2 WHERE id = ?1", params![id, Value::Object(merged).to_string()])?;
        }
    }
    if !update.remove_links.is_empty() {
        let existing = links(tx, id)?;
        let mut removed = Vec::new();
        for link_id in &update.remove_links {
            let Some(link) = existing.iter().find(|l| l.id == *link_id) else {
                return Err(MemoryError::NotFound(format!("memory {id} has no link {link_id}")));
            };
            tx.execute("DELETE FROM memory_links WHERE id = ?1", [link_id])?;
            removed.push(json!(link));
        }
        old.insert("links_removed".into(), Value::Array(removed));
    }
    if !update.add_links.is_empty() {
        update.add_links.iter().try_for_each(check_link)?;
        let mut added = Vec::new();
        for link in &update.add_links {
            added.push(json!(insert_link(tx, ids, id, link, by, now)?));
        }
        old.insert("links_added".into(), Value::Array(added));
    }
    Ok(())
}

/// Puts back the values `revision` recorded, and records what it replaces in `old` (the first value seen per field wins, which is the newest).
fn undo(tx: &Transaction, ids: &mut Box<dyn FnMut(&str) -> String + Send>, id: &str, by: &str, revision: &Revision, now: Timestamp, old: &mut Map<String, Value>) -> Result<(), MemoryError> {
    let current = get(tx, id)?;
    let mut update = MemoryUpdate::default();
    let text = |key: &str| revision.before.get(key).and_then(Value::as_str).map(str::to_owned);
    update.scope = text("scope");
    update.title = text("title");
    update.body = text("body");
    update.kind = text("kind");
    update.status = text("status");
    update.visibility = text("visibility").as_deref().and_then(Visibility::parse);
    update.paths = revision.before.get("paths").and_then(|v| serde_json::from_value(v.clone()).ok());
    update.cites = revision.before.get("cites").and_then(|v| serde_json::from_value(v.clone()).ok());
    if let Some(Value::Object(props)) = revision.before.get("props") {
        // Replaces the whole map: keys added since are removed.
        let mut replace: Map<String, Value> = current.props.keys().map(|k| (k.clone(), Value::Null)).collect();
        replace.extend(props.clone());
        update.props = Some(replace);
    }
    if let Some(tags) = revision.before.get("tags").and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok()) {
        update.remove_tags = current.tags.clone();
        update.add_tags = tags;
    }
    if let Some(Value::Array(added)) = revision.before.get("links_added") {
        let present: Vec<String> = links(tx, id)?.into_iter().map(|l| l.id).collect();
        update.remove_links = added.iter().filter_map(Value::as_str).filter(|l| present.iter().any(|p| p == l)).map(str::to_owned).collect();
    }
    if let Some(Value::Array(removed)) = revision.before.get("links_removed") {
        update.add_links = removed.iter().filter_map(|v| serde_json::from_value::<Link>(v.clone()).ok()).map(|l| NewLink { rel: l.rel, kind: l.kind, target: l.target, path: l.path }).collect();
    }
    if revision.before.contains_key("retired") {
        let retired: Option<Retired> = revision.before.get("retired").and_then(|v| serde_json::from_value(v.clone()).ok());
        old.entry("retired").or_insert_with(|| json!(current.retired));
        match retired {
            Some(r) => tx.execute("UPDATE memories SET retired_at = ?2, retired_by = ?3, retired_reason = ?4 WHERE id = ?1", params![id, r.at.0, r.by, r.reason])?,
            None => tx.execute("UPDATE memories SET retired_at = 0, retired_by = '', retired_reason = '' WHERE id = ?1", [id])?,
        };
    }
    let mut step = Map::new();
    apply(tx, ids, &current, by, &update, now, &mut step)?;
    for (key, value) in step {
        old.entry(key).or_insert(value);
    }
    Ok(())
}

/// Stamps the change and records its revision when something changed.
fn finish(tx: &Transaction, id: &str, by: &str, now: Timestamp, old: Map<String, Value>) -> Result<(), MemoryError> {
    if old.is_empty() {
        return Ok(());
    }
    let rev: u32 = tx.query_row("SELECT COALESCE(MAX(rev), 0) + 1 FROM memory_revisions WHERE memory_id = ?1", [id], |row| row.get(0))?;
    tx.execute("INSERT INTO memory_revisions (memory_id, rev, by, before, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, rev, by, Value::Object(old).to_string(), now.0])?;
    tx.execute("UPDATE memories SET updated_at = ?2 WHERE id = ?1", params![id, now.0])?;
    write_fts(tx, id)
}

/// Each word of the person's text as an FTS5 string, so quotes, colons and operators in it are plain text.
fn fts_query(query: &str) -> String {
    query.split_whitespace().map(|word| format!("\"{}\"", word.replace('"', "\"\""))).collect::<Vec<_>>().join(" ")
}
