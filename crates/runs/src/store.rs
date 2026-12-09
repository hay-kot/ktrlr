use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::model::{Links, LogLine, Run, RunError, Status, Step, StepStatus, Stream, Timestamp};

const ID_PREFIX: &str = "r-";

/// A run's log stops growing here; one `system` line says it was cut.
pub const LOG_CAP_BYTES: usize = 8 << 20;

/// Finished runs kept after a prune, newest first. Logs go with their run.
pub const RETAINED_RUNS: usize = 200;

/// The most text one `lines` call returns, so a reply stays far below the wire's line limit.
const PAGE_BYTES: usize = 4 << 20;

/// Each entry upgrades the schema by one `user_version`.
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE runs (
  id TEXT PRIMARY KEY, machine TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled')),
  session_id TEXT, task_id TEXT, retry_of TEXT, error TEXT,
  created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER,
  log_bytes INTEGER NOT NULL DEFAULT 0, log_cut INTEGER NOT NULL DEFAULT 0);
CREATE INDEX runs_created ON runs(created_at);
CREATE INDEX runs_session ON runs(session_id);
CREATE TABLE steps (
  run_id TEXT NOT NULL, idx INTEGER NOT NULL, title TEXT NOT NULL,
  command TEXT, cwd TEXT, env TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled','skipped')),
  exit_code INTEGER, started_at INTEGER, ended_at INTEGER,
  PRIMARY KEY (run_id, idx));
CREATE TABLE log_lines (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, step INTEGER NOT NULL,
  stream TEXT NOT NULL CHECK (stream IN ('stdout','stderr','system')),
  text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX log_lines_run ON log_lines(run_id, id);
",
    "
ALTER TABLE runs ADD COLUMN batch_id TEXT;
CREATE INDEX runs_batch ON runs(batch_id);
",
    // Adds the foreign keys by a rebuild, which drops the steps and log lines of runs that no longer exist. The
    // database is backed up before this runs (ktrlr_kernel::db::open). The sequence carries over, so a log line id
    // is never handed out twice.
    "
CREATE TABLE steps_next (
  run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE, idx INTEGER NOT NULL, title TEXT NOT NULL,
  command TEXT, cwd TEXT, env TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','cancelled','skipped')),
  exit_code INTEGER, started_at INTEGER, ended_at INTEGER,
  PRIMARY KEY (run_id, idx));
INSERT INTO steps_next (run_id, idx, title, command, cwd, env, status, exit_code, started_at, ended_at)
  SELECT run_id, idx, title, command, cwd, env, status, exit_code, started_at, ended_at FROM steps WHERE run_id IN (SELECT id FROM runs);
DROP TABLE steps;
ALTER TABLE steps_next RENAME TO steps;
CREATE TABLE log_lines_next (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE, step INTEGER NOT NULL,
  stream TEXT NOT NULL CHECK (stream IN ('stdout','stderr','system')),
  text TEXT NOT NULL, at INTEGER NOT NULL);
INSERT INTO log_lines_next (id, run_id, step, stream, text, at)
  SELECT id, run_id, step, stream, text, at FROM log_lines WHERE run_id IN (SELECT id FROM runs);
DELETE FROM sqlite_sequence WHERE name = 'log_lines_next';
INSERT INTO sqlite_sequence (name, seq) SELECT 'log_lines_next', seq FROM sqlite_sequence WHERE name = 'log_lines';
DROP TABLE log_lines;
ALTER TABLE log_lines_next RENAME TO log_lines;
CREATE INDEX log_lines_run ON log_lines(run_id, id);
",
];

const RUN_COLUMNS: &str = "id, machine, kind, title, status, session_id, task_id, retry_of, batch_id, error, created_at, started_at, ended_at";
const STEP_COLUMNS: &str = "run_id, idx, title, command, cwd, env, status, exit_code, started_at, ended_at";
const LINE_COLUMNS: &str = "id, run_id, step, stream, text, at";

/// A line to append: the store gives it an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewLine {
    pub step: u32,
    pub stream: Stream,
    pub text: String,
    pub at: Timestamp,
}

#[derive(Clone, Debug, Default)]
pub struct RunFilter {
    pub session: Option<String>,
    pub batch: Option<String>,
    pub kind: Option<String>,
    pub status: Option<Status>,
    pub machine: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogPage {
    pub lines: Vec<LogLine>,
    /// More lines follow the last one.
    pub more: bool,
}

/// The runs of one machine.
pub struct RunStore {
    conn: Connection,
    log_cap: usize,
}

impl RunStore {
    pub fn open(path: &Path) -> Result<Self, RunError> {
        let conn = ktrlr_kernel::db::open(path, MIGRATIONS)?;
        Ok(RunStore { conn, log_cap: LOG_CAP_BYTES })
    }

    pub fn open_in_memory() -> Result<Self, RunError> {
        let conn = ktrlr_kernel::db::open_in_memory(MIGRATIONS)?;
        Ok(RunStore { conn, log_cap: LOG_CAP_BYTES })
    }

    /// Lowers the per-run log cap. Tests use it to reach the cut without writing megabytes.
    pub fn set_log_cap(&mut self, bytes: usize) {
        self.log_cap = bytes;
    }

    pub fn insert_run(&mut self, run: &Run) -> Result<(), RunError> {
        self.conn.execute(
            &format!("INSERT INTO runs ({RUN_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                run.id,
                run.machine,
                run.kind,
                run.title,
                run.status.as_str(),
                run.links.session_id,
                run.links.task_id,
                run.links.retry_of,
                run.links.batch_id,
                run.error,
                run.created_at.0,
                run.started_at.map(|t| t.0),
                run.ended_at.map(|t| t.0)
            ],
        )?;
        Ok(())
    }

    /// Writes the fields that change after creation: status, error and the times.
    pub fn update_run(&mut self, run: &Run) -> Result<(), RunError> {
        let changed = self.conn.execute(
            "UPDATE runs SET status = ?, error = ?, started_at = ?, ended_at = ? WHERE id = ?",
            params![run.status.as_str(), run.error, run.started_at.map(|t| t.0), run.ended_at.map(|t| t.0), run.id],
        )?;
        if changed == 0 {
            return Err(RunError::NotFound(format!("no run {}", run.id)));
        }
        Ok(())
    }

    pub fn get_run(&self, id: &str) -> Result<Run, RunError> {
        self.conn.query_row(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id = ?"), params![id], row_to_run).optional()?.ok_or_else(|| RunError::NotFound(format!("no run {id}")))
    }

    /// Runs that match, newest first.
    pub fn list(&self, filter: &RunFilter) -> Result<Vec<Run>, RunError> {
        let mut clauses = Vec::new();
        let mut args: Vec<String> = Vec::new();
        for (column, value) in [("session_id", &filter.session), ("batch_id", &filter.batch), ("kind", &filter.kind), ("machine", &filter.machine)] {
            if let Some(value) = value {
                clauses.push(format!("{column} = ?"));
                args.push(value.clone());
            }
        }
        if let Some(status) = filter.status {
            clauses.push("status = ?".to_owned());
            args.push(status.as_str().to_owned());
        }
        let wher = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
        let limit = filter.limit.map(|n| format!("LIMIT {n}")).unwrap_or_default();
        let mut stmt = self.conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs {wher} ORDER BY created_at DESC, id DESC {limit}"))?;
        let rows = stmt.query_map(params_from_iter(args), row_to_run)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The id of the newest run of one of `kinds` linked to the session. One indexed lookup, cheap enough for every session view.
    pub fn latest_for_session(&self, session_id: &str, kinds: &[&str]) -> Result<Option<String>, RunError> {
        let marks = vec!["?"; kinds.len()].join(",");
        let mut stmt = self.conn.prepare_cached(&format!("SELECT id FROM runs WHERE session_id = ? AND kind IN ({marks}) ORDER BY created_at DESC, id DESC LIMIT 1"))?;
        let args = std::iter::once(session_id).chain(kinds.iter().copied());
        Ok(stmt.query_row(params_from_iter(args), |row| row.get(0)).optional()?)
    }

    /// Runs that have not ended, oldest first.
    pub fn active(&self) -> Result<Vec<Run>, RunError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE status IN ('queued','running') ORDER BY created_at ASC, id ASC"))?;
        let rows = stmt.query_map([], row_to_run)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Inserts the step, or replaces the one with its run and idx.
    pub fn save_step(&mut self, step: &Step) -> Result<(), RunError> {
        let command = step.command.as_ref().map(|c| serde_json::to_string(c).expect("an argv serializes"));
        let env = serde_json::to_string(&step.env).expect("a string map serializes");
        self.conn.execute(
            &format!("INSERT OR REPLACE INTO steps ({STEP_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![step.run_id, step.idx, step.title, command, step.cwd, env, step.status.as_str(), step.exit_code, step.started_at.map(|t| t.0), step.ended_at.map(|t| t.0)],
        )?;
        Ok(())
    }

    /// The run's steps in order.
    pub fn steps(&self, run_id: &str) -> Result<Vec<Step>, RunError> {
        let mut stmt = self.conn.prepare(&format!("SELECT {STEP_COLUMNS} FROM steps WHERE run_id = ? ORDER BY idx ASC"))?;
        let rows = stmt.query_map(params![run_id], row_to_step)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Appends lines in order and returns them with their ids. Once the run's
    /// log reaches the cap, one `system` line says so and later lines are dropped.
    pub fn append_lines(&mut self, run_id: &str, lines: &[NewLine]) -> Result<Vec<LogLine>, RunError> {
        let cap = self.log_cap;
        let tx = self.conn.transaction()?;
        let (mut bytes, mut cut): (usize, bool) = tx
            .query_row("SELECT log_bytes, log_cut FROM runs WHERE id = ?", params![run_id], |row| Ok((row.get::<_, i64>(0)? as usize, row.get::<_, bool>(1)?)))
            .optional()?
            .ok_or_else(|| RunError::NotFound(format!("no run {run_id}")))?;
        let mut written = Vec::with_capacity(lines.len());
        for line in lines {
            if cut {
                break;
            }
            let (stream, text) = if bytes + line.text.len() > cap {
                cut = true;
                (Stream::System, format!("the log reached {} MiB and is cut here", cap >> 20))
            } else {
                bytes += line.text.len();
                (line.stream, line.text.clone())
            };
            tx.execute("INSERT INTO log_lines (run_id, step, stream, text, at) VALUES (?, ?, ?, ?, ?)", params![run_id, line.step, stream.as_str(), text, line.at.0])?;
            written.push(LogLine { id: tx.last_insert_rowid(), run_id: run_id.to_owned(), step: line.step, stream, text, at: line.at });
        }
        tx.execute("UPDATE runs SET log_bytes = ?, log_cut = ? WHERE id = ?", params![bytes as i64, cut, run_id])?;
        tx.commit()?;
        Ok(written)
    }

    /// Lines with an id above `after`, oldest first: at most `limit`, and
    /// stopping once their text passes a few MiB (always at least one line).
    pub fn lines(&self, run_id: &str, after: i64, limit: usize) -> Result<LogPage, RunError> {
        self.get_run(run_id)?;
        let mut stmt = self.conn.prepare(&format!("SELECT {LINE_COLUMNS} FROM log_lines WHERE run_id = ? AND id > ? ORDER BY id ASC LIMIT ?"))?;
        let rows = stmt.query_map(params![run_id, after, limit as i64 + 1], row_to_line)?;
        let mut lines = Vec::new();
        let mut bytes = 0;
        let mut more = false;
        for row in rows {
            let line = row?;
            if lines.len() == limit || (!lines.is_empty() && bytes + line.text.len() > PAGE_BYTES) {
                more = true;
                break;
            }
            bytes += line.text.len();
            lines.push(line);
        }
        Ok(LogPage { lines, more })
    }

    /// Marks every run that has not ended as failed with `reason`, and the
    /// steps that had not ended with it. Each run's last step gets a `system`
    /// line with the reason. Returns the runs as they are now.
    pub fn fail_unfinished(&mut self, reason: &str, now: Timestamp) -> Result<Vec<Run>, RunError> {
        let mut failed = Vec::new();
        for mut run in self.active()? {
            let steps = self.steps(&run.id)?;
            for mut step in steps.iter().filter(|s| !s.status.is_final()).cloned() {
                step.status = StepStatus::Failed;
                step.ended_at = Some(now);
                self.save_step(&step)?;
            }
            if let Some(last) = steps.last() {
                self.append_lines(&run.id, &[NewLine { step: last.idx, stream: Stream::System, text: reason.to_owned(), at: now }])?;
            }
            run.status = Status::Failed;
            run.error = Some(reason.to_owned());
            run.ended_at = Some(now);
            self.update_run(&run)?;
            failed.push(run);
        }
        Ok(failed)
    }

    /// Deletes finished runs beyond the newest `keep`, with their steps and
    /// lines. Runs that have not ended are never deleted. Returns the ids that went.
    pub fn prune(&mut self, keep: usize) -> Result<Vec<String>, RunError> {
        let tx = self.conn.transaction()?;
        let doomed: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM runs WHERE status NOT IN ('queued','running') ORDER BY created_at DESC, id DESC LIMIT -1 OFFSET ?")?;
            let rows = stmt.query_map(params![keep as i64], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for id in &doomed {
            tx.execute("DELETE FROM log_lines WHERE run_id = ?", params![id])?;
            tx.execute("DELETE FROM steps WHERE run_id = ?", params![id])?;
            tx.execute("DELETE FROM runs WHERE id = ?", params![id])?;
        }
        tx.commit()?;
        Ok(doomed)
    }
}

/// A new run id: `r-` and eight base-36 characters.
pub fn new_id() -> String {
    ktrlr_kernel::random_id(ID_PREFIX)
}

fn bad(column: usize, what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, what.into())
}

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    let status: String = row.get(4)?;
    Ok(Run {
        id: row.get(0)?,
        machine: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        status: Status::parse(&status).ok_or_else(|| bad(4, format!("unknown status {status:?}")))?,
        links: Links { session_id: row.get(5)?, task_id: row.get(6)?, retry_of: row.get(7)?, batch_id: row.get(8)? },
        error: row.get(9)?,
        created_at: Timestamp(row.get(10)?),
        started_at: row.get::<_, Option<i64>>(11)?.map(Timestamp),
        ended_at: row.get::<_, Option<i64>>(12)?.map(Timestamp),
        tags: Vec::new(),
    })
}

fn row_to_step(row: &rusqlite::Row<'_>) -> rusqlite::Result<Step> {
    let command: Option<String> = row.get(3)?;
    let env: String = row.get(5)?;
    let status: String = row.get(6)?;
    Ok(Step {
        run_id: row.get(0)?,
        idx: row.get(1)?,
        title: row.get(2)?,
        command: command.map(|c| serde_json::from_str(&c).map_err(|e| bad(3, e.to_string()))).transpose()?,
        cwd: row.get(4)?,
        env: serde_json::from_str::<BTreeMap<String, String>>(&env).map_err(|e| bad(5, e.to_string()))?,
        status: StepStatus::parse(&status).ok_or_else(|| bad(6, format!("unknown status {status:?}")))?,
        exit_code: row.get(7)?,
        started_at: row.get::<_, Option<i64>>(8)?.map(Timestamp),
        ended_at: row.get::<_, Option<i64>>(9)?.map(Timestamp),
    })
}

fn row_to_line(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogLine> {
    let stream: String = row.get(3)?;
    Ok(LogLine {
        id: row.get(0)?,
        run_id: row.get(1)?,
        step: row.get(2)?,
        stream: Stream::parse(&stream).ok_or_else(|| bad(3, format!("unknown stream {stream:?}")))?,
        text: row.get(4)?,
        at: Timestamp(row.get(5)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_opens_through_the_shared_path_with_foreign_keys_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = RunStore::open(&dir.path().join("runs.db")).unwrap();
        let on: bool = store.conn.pragma_query_value(None, "foreign_keys", |row| row.get(0)).unwrap();
        let mode: String = store.conn.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
        assert_eq!((on, mode.as_str()), (true, "wal"));
    }

    fn run(id: &str, status: Status, at: i64) -> Run {
        Run {
            id: id.into(),
            machine: "local".into(),
            kind: "command".into(),
            title: format!("run {id}"),
            status,
            links: Links::default(),
            error: None,
            created_at: Timestamp(at),
            started_at: None,
            ended_at: None,
            tags: Vec::new(),
        }
    }

    fn step(run_id: &str, idx: u32, status: StepStatus) -> Step {
        Step { run_id: run_id.into(), idx, title: format!("step {idx}"), command: None, cwd: None, env: BTreeMap::new(), status, exit_code: None, started_at: None, ended_at: None }
    }

    fn line(step: u32, stream: Stream, text: &str) -> NewLine {
        NewLine { step, stream, text: text.into(), at: Timestamp(1) }
    }

    #[test]
    fn a_run_and_its_steps_round_trip() {
        let mut store = RunStore::open_in_memory().unwrap();
        let mut r = run("r-a", Status::Running, 5);
        r.links = Links { session_id: Some("s-1".into()), task_id: Some("t-1".into()), retry_of: Some("r-0".into()), batch_id: Some("r-b".into()) };
        r.started_at = Some(Timestamp(6));
        store.insert_run(&r).unwrap();
        assert_eq!(store.get_run("r-a").unwrap(), r);

        let mut s = step("r-a", 0, StepStatus::Succeeded);
        s.command = Some(vec!["git".into(), "clone".into()]);
        s.cwd = Some("/work".into());
        s.env.insert("A".into(), "1".into());
        s.exit_code = Some(0);
        s.started_at = Some(Timestamp(7));
        s.ended_at = Some(Timestamp(8));
        store.save_step(&step("r-a", 1, StepStatus::Queued)).unwrap();
        store.save_step(&s).unwrap();
        assert_eq!(store.steps("r-a").unwrap(), [s.clone(), step("r-a", 1, StepStatus::Queued)]);

        let mut done = step("r-a", 1, StepStatus::Failed);
        done.exit_code = Some(3);
        store.save_step(&done).unwrap();
        assert_eq!(store.steps("r-a").unwrap()[1], done, "saving a step again replaces it");

        r.status = Status::Failed;
        r.error = Some("boom".into());
        r.ended_at = Some(Timestamp(9));
        store.update_run(&r).unwrap();
        assert_eq!(store.get_run("r-a").unwrap(), r);
        assert!(matches!(store.get_run("r-zz"), Err(RunError::NotFound(_))));
        assert!(matches!(store.update_run(&run("r-zz", Status::Failed, 1)), Err(RunError::NotFound(_))));
    }

    #[test]
    fn lines_come_back_in_order_with_an_after_cursor() {
        let mut store = RunStore::open_in_memory().unwrap();
        store.insert_run(&run("r-a", Status::Running, 1)).unwrap();
        store.insert_run(&run("r-b", Status::Running, 2)).unwrap();
        let first = store.append_lines("r-a", &[line(0, Stream::Stdout, "one"), line(0, Stream::Stderr, "two"), line(1, Stream::System, "three")]).unwrap();
        store.append_lines("r-b", &[line(0, Stream::Stdout, "other run")]).unwrap();
        let later = store.append_lines("r-a", &[line(1, Stream::Stdout, "four")]).unwrap();
        assert!(first.windows(2).all(|w| w[0].id < w[1].id) && first[2].id < later[0].id);

        let all = store.lines("r-a", 0, 100).unwrap();
        let text: Vec<&str> = all.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(text, ["one", "two", "three", "four"]);
        assert_eq!((all.lines[1].stream, all.lines[2].step, all.more), (Stream::Stderr, 1, false));

        let tail = store.lines("r-a", first[1].id, 100).unwrap();
        assert_eq!(tail.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["three", "four"]);

        let page = store.lines("r-a", 0, 3).unwrap();
        assert_eq!((page.lines.len(), page.more), (3, true));
        let rest = store.lines("r-a", page.lines[2].id, 3).unwrap();
        assert_eq!((rest.lines.len(), rest.more), (1, false));
        assert!(matches!(store.lines("r-zz", 0, 1), Err(RunError::NotFound(_))));
    }

    #[test]
    fn a_run_log_is_cut_once_with_one_system_line() {
        let mut store = RunStore::open_in_memory().unwrap();
        store.set_log_cap(10);
        store.insert_run(&run("r-a", Status::Running, 1)).unwrap();
        store.append_lines("r-a", &[line(0, Stream::Stdout, "123456"), line(0, Stream::Stdout, "7890"), line(0, Stream::Stdout, "x")]).unwrap();
        store.append_lines("r-a", &[line(0, Stream::Stdout, "dropped")]).unwrap();
        let lines = store.lines("r-a", 0, 100).unwrap().lines;
        assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>()[..2], ["123456", "7890"]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[2].stream, Stream::System);
        assert!(lines[2].text.contains("cut"), "{}", lines[2].text);
    }

    #[test]
    fn list_filters_and_orders_newest_first() {
        let mut store = RunStore::open_in_memory().unwrap();
        let mut a = run("r-a", Status::Succeeded, 1);
        a.links.session_id = Some("s-1".into());
        let mut b = run("r-b", Status::Failed, 2);
        b.kind = "session.create".into();
        b.links.session_id = Some("s-1".into());
        let mut c = run("r-c", Status::Running, 3);
        c.machine = "box".into();
        c.links.batch_id = Some("r-batch".into());
        for r in [&a, &b, &c] {
            store.insert_run(r).unwrap();
        }
        let ids = |filter: RunFilter| store.list(&filter).unwrap().into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(RunFilter::default()), ["r-c", "r-b", "r-a"]);
        assert_eq!(ids(RunFilter { session: Some("s-1".into()), ..Default::default() }), ["r-b", "r-a"]);
        assert_eq!(ids(RunFilter { kind: Some("session.create".into()), ..Default::default() }), ["r-b"]);
        assert_eq!(ids(RunFilter { status: Some(Status::Running), ..Default::default() }), ["r-c"]);
        assert_eq!(ids(RunFilter { machine: Some("box".into()), ..Default::default() }), ["r-c"]);
        assert_eq!(ids(RunFilter { batch: Some("r-batch".into()), ..Default::default() }), ["r-c"]);
        assert_eq!(ids(RunFilter { limit: Some(2), ..Default::default() }), ["r-c", "r-b"]);
        assert_eq!(store.active().unwrap().len(), 1);
    }

    #[test]
    fn the_newest_run_of_the_given_kinds_for_a_session_is_found_by_index() {
        let mut store = RunStore::open_in_memory().unwrap();
        let linked = |id: &str, kind: &str, session: &str, at: i64| {
            let mut r = run(id, Status::Succeeded, at);
            r.kind = kind.into();
            r.links.session_id = Some(session.into());
            r
        };
        for r in [linked("r-a", "session.create", "s-1", 1), linked("r-b", "session.recycle", "s-1", 2), linked("r-c", "command", "s-1", 3), linked("r-d", "session.create", "s-2", 4)] {
            store.insert_run(&r).unwrap();
        }
        let kinds = ["session.create", "session.recycle"];
        assert_eq!(store.latest_for_session("s-1", &kinds).unwrap().as_deref(), Some("r-b"));
        assert_eq!(store.latest_for_session("s-2", &kinds).unwrap().as_deref(), Some("r-d"));
        assert_eq!(store.latest_for_session("s-9", &kinds).unwrap(), None);
    }

    #[test]
    fn retention_keeps_the_newest_finished_runs_and_deletes_their_lines() {
        let mut store = RunStore::open_in_memory().unwrap();
        for n in 1..=5 {
            let id = format!("r-{n}");
            store.insert_run(&run(&id, Status::Succeeded, n)).unwrap();
            store.save_step(&step(&id, 0, StepStatus::Succeeded)).unwrap();
            store.append_lines(&id, &[line(0, Stream::Stdout, "x")]).unwrap();
        }
        store.insert_run(&run("r-old-live", Status::Running, 0)).unwrap();
        store.append_lines("r-old-live", &[line(0, Stream::Stdout, "live")]).unwrap();

        assert_eq!(store.prune(2).unwrap().len(), 3);
        let left: Vec<String> = store.list(&RunFilter::default()).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(left, ["r-5", "r-4", "r-old-live"]);
        assert!(store.steps("r-1").unwrap().is_empty());
        assert!(matches!(store.lines("r-1", 0, 10), Err(RunError::NotFound(_))));
        assert_eq!(store.lines("r-5", 0, 10).unwrap().lines.len(), 1);
        assert_eq!(store.lines("r-old-live", 0, 10).unwrap().lines.len(), 1);
        let count: i64 = store.conn.query_row("SELECT COUNT(*) FROM log_lines", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 3);
        assert!(store.prune(2).unwrap().is_empty());
    }

    #[test]
    fn unfinished_runs_fail_with_a_reason_and_a_log_line() {
        let mut store = RunStore::open_in_memory().unwrap();
        store.insert_run(&run("r-a", Status::Running, 1)).unwrap();
        store.save_step(&step("r-a", 0, StepStatus::Succeeded)).unwrap();
        store.save_step(&step("r-a", 1, StepStatus::Running)).unwrap();
        store.insert_run(&run("r-b", Status::Queued, 2)).unwrap();
        store.insert_run(&run("r-c", Status::Succeeded, 3)).unwrap();

        let failed = store.fail_unfinished("the daemon restarted", Timestamp(50)).unwrap();
        assert_eq!(failed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r-a", "r-b"]);
        let a = store.get_run("r-a").unwrap();
        assert_eq!((a.status, a.error.as_deref(), a.ended_at), (Status::Failed, Some("the daemon restarted"), Some(Timestamp(50))));
        let steps = store.steps("r-a").unwrap();
        assert_eq!((steps[0].status, steps[1].status), (StepStatus::Succeeded, StepStatus::Failed));
        let lines = store.lines("r-a", 0, 10).unwrap().lines;
        assert_eq!((lines[0].step, lines[0].stream, lines[0].text.as_str()), (1, Stream::System, "the daemon restarted"));
        assert_eq!(store.get_run("r-c").unwrap().status, Status::Succeeded);
        assert!(store.active().unwrap().is_empty());
    }

    #[test]
    fn ids_have_the_prefix_and_length() {
        let id = new_id();
        assert!(id.starts_with("r-") && id.len() == 10, "{id}");
    }

    #[test]
    fn a_database_on_disk_reopens_and_a_newer_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runs.db");
        RunStore::open(&path).unwrap().insert_run(&run("r-a", Status::Failed, 1)).unwrap();
        assert_eq!(RunStore::open(&path).unwrap().list(&RunFilter::default()).unwrap().len(), 1);

        Connection::open(&path).unwrap().pragma_update(None, "user_version", MIGRATIONS.len() as u32 + 1).unwrap();
        assert!(matches!(RunStore::open(&path), Err(RunError::Open(ktrlr_kernel::db::OpenError::TooNew { .. }))));
    }

    #[test]
    fn the_foreign_key_migration_drops_orphan_steps_and_lines_after_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runs.db");
        {
            let conn = Connection::open(&path).unwrap();
            let before_keys = 2;
            for (index, sql) in MIGRATIONS[..before_keys].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", index as u32 + 1).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO runs (id, machine, kind, title, status, created_at) VALUES ('r-a', 'local', 'task', 'A', 'failed', 1);
                 INSERT INTO steps (run_id, idx, title, status) VALUES ('r-a', 0, 'kept', 'failed'), ('r-gone', 0, 'orphan', 'failed');
                 INSERT INTO log_lines (id, run_id, step, stream, text, at) VALUES (1, 'r-a', 0, 'stdout', 'kept', 1), (2, 'r-gone', 0, 'stdout', 'orphan', 1), (3, 'r-gone', 0, 'stdout', 'orphan', 1);",
            )
            .unwrap();
        }
        let store = RunStore::open(&path).unwrap();
        let count = |conn: &Connection, sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count(&store.conn, "SELECT count(*) FROM steps WHERE run_id = 'r-a'"), 1);
        assert_eq!(count(&store.conn, "SELECT count(*) FROM steps"), 1, "the orphan step is gone");
        assert_eq!(count(&store.conn, "SELECT count(*) FROM log_lines"), 1, "the orphan lines are gone");

        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups")).unwrap().map(|e| e.unwrap().path().join("runs.db")).collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert_eq!(count(&Connection::open(&backups[0]).unwrap(), "SELECT count(*) FROM log_lines WHERE run_id = 'r-gone'"), 2, "the backup keeps the orphans");

        store.conn.execute("INSERT INTO log_lines (run_id, step, stream, text, at) VALUES ('r-a', 0, 'stdout', 'new', 2)", []).unwrap();
        assert_eq!(store.conn.last_insert_rowid(), 4, "a dropped line's id is not handed out again");
        assert!(store.conn.execute("INSERT INTO steps (run_id, idx, title, status) VALUES ('r-none', 0, 'x', 'queued')", []).is_err(), "the key is enforced");
        store.conn.execute("DELETE FROM runs WHERE id = 'r-a'", []).unwrap();
        assert_eq!(count(&store.conn, "SELECT count(*) FROM steps") + count(&store.conn, "SELECT count(*) FROM log_lines"), 0, "and cascades");
    }
}

#[cfg(test)]
mod migration_ledger_tests {
    #[test]
    fn landed_migrations_are_unchanged() {
        ktrlr_kernel::migration_ledger::check("runs", super::MIGRATIONS);
    }
}
