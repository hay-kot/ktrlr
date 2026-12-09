//! Idempotency keys for writes (remote-machines design, Decision 7).
//!
//! A write may carry `op_id` in its params. The daemon that runs the write keeps the key and the
//! reply for an hour, and a repeat with the same key and the same call gets the first reply
//! without running the op again. A hub that forwards a write to a machine whose reply does not
//! arrive cannot know whether the write ran; it names the key in the error, and the caller
//! retries with it.
//!
//! Only a successful reply is kept. A failed write changed nothing, so running it again is the
//! retry the caller asked for.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::{Catalog, Effect};
use ktrlr_proto::{ErrorKind, RpcError};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::lock;

/// The params key every write accepts. It is not part of an op's input: the daemon removes it before the op reads its params.
pub const KEY: &str = "op_id";
/// How long a key and its reply are kept.
pub const RETENTION: Duration = Duration::from_secs(3600);
/// The longest key. A UUID is 36 characters.
const MAX_LEN: usize = 128;
/// How long a repeat waits for the first call with the same key to finish.
const IN_FLIGHT_WAIT: Duration = Duration::from_secs(120);

/// The ops that carry keys: the writes that session, run, task, kv, repo, review, workspace, schedule and branch routing forwards, and
/// the Drive file writes. Without the key a retry of a write whose reply was lost reports a false error: a Drive or
/// workspace delete says `not_found`, a workspace create says its folder exists, a schedule's or a workflow node's Run now says `conflict`.
pub fn takes_key(method: &str) -> bool {
    static WRITES: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    let writes = WRITES.get_or_init(|| {
        Catalog::all()
            .iter()
            .filter(|op| op.spec.effect == Effect::Write)
            .map(|op| op.spec.name)
            .filter(|name| {
                ["session.", "conversation.", "run.", "task.", "task_group.", "memory.", "kv.", "repo.", "workspace.", "schedule.", "review.", "branch."].iter().any(|prefix| name.starts_with(prefix))
                    || ["drive.upload", "drive.mkdir", "drive.move", "drive.delete", "workflow.run"].contains(name)
            })
            .collect()
    });
    writes.contains(method)
}

/// Removes `op_id` from `params` and returns it. A key that is not a short string is invalid.
pub fn take_key(params: &mut Value) -> Result<Option<String>, RpcError> {
    let Some(taken) = params.as_object_mut().and_then(|object| object.remove(KEY)) else { return Ok(None) };
    match taken {
        Value::Null => Ok(None),
        Value::String(key) if !key.is_empty() && key.len() <= MAX_LEN && !key.chars().any(char::is_control) => Ok(Some(key)),
        _ => Err(RpcError::new(ErrorKind::Invalid, format!("{KEY} must be a string of 1 to {MAX_LEN} characters")).hint("a UUID works")),
    }
}

pub struct OpIds {
    db: Mutex<Connection>,
    running: Mutex<HashSet<String>>,
    finished: Condvar,
    retention: Duration,
}

impl OpIds {
    pub fn open(path: &Path) -> rusqlite::Result<OpIds> {
        OpIds::with(Connection::open(path)?, RETENTION)
    }

    fn with(db: Connection, retention: Duration) -> rusqlite::Result<OpIds> {
        if db.prepare("SELECT 1 FROM op_ids LIMIT 0").is_err() {
            // `machine` names the daemon that ran the write: always this one, as in every other table.
            db.execute_batch("CREATE TABLE op_ids (op_id TEXT PRIMARY KEY, machine TEXT NOT NULL, method TEXT NOT NULL, params TEXT NOT NULL, reply TEXT NOT NULL, at INTEGER NOT NULL)")?;
        }
        Ok(OpIds { db: Mutex::new(db), running: Mutex::default(), finished: Condvar::new(), retention })
    }

    /// Runs `call`, or returns the reply of the first call with this key.
    /// The same key for another method or other params is a `conflict`: a key names one call.
    pub fn run(&self, key: &str, method: &str, params: &Value, call: impl FnOnce() -> Result<Value, RpcError>) -> Result<Value, RpcError> {
        let mut running = lock(&self.running);
        let deadline = std::time::Instant::now() + IN_FLIGHT_WAIT;
        loop {
            if let Some(known) = self.known(key, method, params)? {
                return Ok(known);
            }
            if !running.contains(key) {
                break;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(RpcError::new(ErrorKind::Unavailable, format!("the call with {KEY} {key} is still running")).hint("retry with the same op_id"));
            }
            running = self.finished.wait_timeout(running, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        running.insert(key.to_owned());
        drop(running);

        let result = call();
        if let Ok(reply) = &result {
            self.keep(key, method, params, reply);
        }
        lock(&self.running).remove(key);
        self.finished.notify_all();
        result
    }

    fn known(&self, key: &str, method: &str, params: &Value) -> Result<Option<Value>, RpcError> {
        let db = lock(&self.db);
        let found: Option<(String, String, String, i64)> =
            db.query_row("SELECT method, params, reply, at FROM op_ids WHERE op_id = ?1", params![key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).optional().map_err(internal)?;
        let Some((kept_method, kept_params, reply, at)) = found else { return Ok(None) };
        if self.expired(at) {
            return Ok(None);
        }
        let same_call = kept_method == method && serde_json::from_str::<Value>(&kept_params).is_ok_and(|kept| kept == *params);
        if !same_call {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{KEY} {key} was used for another call")).hint("make a new op_id for a new call").detail(json!({ KEY: key })));
        }
        serde_json::from_str(&reply).map(Some).map_err(|e| internal(e.to_string()))
    }

    fn expired(&self, at: i64) -> bool {
        Timestamp::now().0.saturating_sub(at) > i64::try_from(self.retention.as_nanos()).unwrap_or(i64::MAX)
    }

    fn keep(&self, key: &str, method: &str, params: &Value, reply: &Value) {
        let db = lock(&self.db);
        let now = Timestamp::now().0;
        let cutoff = now.saturating_sub(i64::try_from(self.retention.as_nanos()).unwrap_or(i64::MAX));
        let kept = db.execute("DELETE FROM op_ids WHERE at < ?1", params![cutoff]).and_then(|_| {
            db.execute(
                "INSERT OR REPLACE INTO op_ids (op_id, machine, method, params, reply, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![key, LOCAL, method, params.to_string(), reply.to_string(), now],
            )
        });
        if let Err(e) = kept {
            tracing::error!(op_id = key, method, error = %e, "cannot keep an op_id");
        }
    }
}

fn internal(e: impl ToString) -> RpcError {
    RpcError::new(ErrorKind::Internal, format!("cannot read the op_id store: {}", e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn store(retention: Duration) -> OpIds {
        OpIds::with(Connection::open_in_memory().unwrap(), retention).unwrap()
    }

    #[test]
    fn a_repeat_gets_the_first_reply_and_runs_nothing() {
        let ids = store(RETENTION);
        let runs = AtomicUsize::new(0);
        let call = || {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "n": runs.load(Ordering::SeqCst) }))
        };
        let first = ids.run("k1", "task.create", &json!({"title": "a"}), call).unwrap();
        let again = ids.run("k1", "task.create", &json!({"title": "a"}), call).unwrap();
        assert_eq!((first, again), (json!({"n": 1}), json!({"n": 1})));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_key_names_one_call() {
        let ids = store(RETENTION);
        ids.run("k1", "task.create", &json!({"title": "a"}), || Ok(json!({}))).unwrap();
        let other_params = ids.run("k1", "task.create", &json!({"title": "b"}), || Ok(json!({}))).unwrap_err();
        let other_method = ids.run("k1", "task.delete", &json!({"title": "a"}), || Ok(json!({}))).unwrap_err();
        assert_eq!((other_params.kind(), other_method.kind()), (ErrorKind::Conflict, ErrorKind::Conflict));
    }

    #[test]
    fn a_failed_call_is_not_kept_so_the_retry_runs() {
        let ids = store(RETENTION);
        let failed = ids.run("k1", "task.create", &json!({}), || Err(RpcError::new(ErrorKind::Invalid, "no"))).unwrap_err();
        assert_eq!(failed.kind(), ErrorKind::Invalid);
        assert_eq!(ids.run("k1", "task.create", &json!({}), || Ok(json!({"ok": true}))).unwrap(), json!({"ok": true}));
    }

    #[test]
    fn a_key_past_its_retention_runs_again() {
        let ids = store(Duration::ZERO);
        ids.run("k1", "task.create", &json!({}), || Ok(json!({"n": 1}))).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(ids.run("k1", "task.create", &json!({}), || Ok(json!({"n": 2}))).unwrap(), json!({"n": 2}));
    }

    #[test]
    fn a_repeat_that_arrives_while_the_first_runs_waits_for_it() {
        let ids = store(RETENTION);
        let runs = AtomicUsize::new(0);
        let call = || {
            runs.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(100));
            Ok(json!({"n": 1}))
        };
        let (a, b) = std::thread::scope(|scope| {
            let first = scope.spawn(|| ids.run("k1", "task.create", &json!({}), call));
            std::thread::sleep(Duration::from_millis(20));
            let second = ids.run("k1", "task.create", &json!({}), call);
            (first.join().unwrap(), second)
        });
        assert_eq!((a.unwrap(), b.unwrap()), (json!({"n": 1}), json!({"n": 1})));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_key_is_taken_out_of_the_params_and_checked() {
        let mut params = json!({"op_id": "abc", "title": "a"});
        assert_eq!(take_key(&mut params).unwrap().as_deref(), Some("abc"));
        assert_eq!(params, json!({"title": "a"}));
        assert_eq!(take_key(&mut json!({"op_id": 5})).unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(take_key(&mut json!({"op_id": ""})).unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(take_key(&mut json!({})).unwrap(), None);
    }

    #[test]
    fn writes_of_sessions_runs_and_tasks_take_keys_and_reads_do_not() {
        assert!(
            takes_key("task.create")
                && takes_key("session.update")
                && takes_key("run.cancel")
                && takes_key("run.exec")
                && takes_key("repo.commit")
                && takes_key("review.put")
                && takes_key("drive.upload")
                && takes_key("drive.mkdir")
                && takes_key("drive.move")
                && takes_key("drive.delete")
        );
        assert!(["workspace.create", "workspace.update", "workspace.delete"].into_iter().all(takes_key));
        assert!(!takes_key("workspace.show") && !takes_key("workspace.list"));
        assert!(["schedule.pause", "schedule.resume", "schedule.run", "workflow.run"].into_iter().all(takes_key) && !takes_key("schedule.list") && !takes_key("workflow.refresh"));
        assert!(
            !takes_key("review.list")
                && !takes_key("task.list")
                && !takes_key("session.show")
                && !takes_key("machine.add")
                && !takes_key("terminal.send")
                && !takes_key("drive.read")
                && !takes_key("drive.show")
        );
    }
}
