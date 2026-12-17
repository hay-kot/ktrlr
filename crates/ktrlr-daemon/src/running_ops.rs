//! The ops that run now, so the log names one that hangs. `server::log_op` writes a slow op only once it answered, and
//! one that never answers left nothing (t-j330meef).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::lock;

/// How long an op runs before the log says so, past the time it may take on purpose (`held_reply`, `slow_reply`).
const STILL_RUNNING: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct RunningOps {
    ops: Mutex<(u64, BTreeMap<u64, RunningOp>)>,
}

#[derive(Clone, Debug)]
struct RunningOp {
    method: String,
    /// The session's id. A session given by its name stays out of the log: a name is the person's words.
    session: Option<String>,
    request: String,
    client: String,
    began: Instant,
    due: Duration,
    told: bool,
}

/// An op that runs until this drops.
pub(crate) struct Running<'a> {
    ops: &'a RunningOps,
    id: u64,
}

impl RunningOps {
    pub(crate) fn begin(&self, method: &str, params: &Value, request: &Value, client: Option<&str>) -> Running<'_> {
        let allowed = ktrlr_proto::held_reply(method, params).or_else(|| ktrlr_proto::slow_reply(method)).unwrap_or_default();
        let op = RunningOp {
            method: method.to_owned(),
            session: params["session"].as_str().filter(|session| is_id(session)).map(str::to_owned),
            request: request.to_string(),
            client: client.unwrap_or("-").to_owned(),
            began: Instant::now(),
            due: STILL_RUNNING + allowed,
            told: false,
        };
        let mut ops = lock(&self.ops);
        ops.0 += 1;
        let id = ops.0;
        ops.1.insert(id, op);
        Running { ops: self, id }
    }

    /// Logs each op that has run too long by `now`, once.
    pub(crate) fn report(&self, now: Instant) {
        for op in self.overdue(now) {
            let took_ms = now.saturating_duration_since(op.began).as_millis() as u64;
            tracing::warn!(op = op.method, request = op.request, client = op.client, session = op.session.as_deref().unwrap_or("-"), took_ms, "op still running");
        }
    }

    fn overdue(&self, now: Instant) -> Vec<RunningOp> {
        let mut ops = lock(&self.ops);
        let late = ops.1.values_mut().filter(|op| !op.told && now.saturating_duration_since(op.began) >= op.due);
        late.map(|op| {
            op.told = true;
            op.clone()
        })
        .collect()
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        lock(&self.ops.ops).1.remove(&self.id);
    }
}

/// Whether `session` is an id (`s-1a2b`, `box/s-1a2b`) and not a name.
fn is_id(session: &str) -> bool {
    let bare = session.rsplit('/').next().unwrap_or(session);
    bare.split_once('-').is_some_and(|(kind, rest)| kind.len() == 1 && rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_op_that_still_runs_is_told_once_and_one_that_ended_never() {
        let ops = RunningOps::default();
        let stuck = ops.begin("conversation.send", &json!({"session": "s-1lcj6n91", "text": "secret"}), &json!(7), Some("app"));
        drop(ops.begin("session.list", &json!({}), &json!(8), None));
        let now = Instant::now();
        assert!(ops.overdue(now).is_empty(), "not yet");
        let late = ops.overdue(now + STILL_RUNNING);
        assert_eq!(late.iter().map(|op| (op.method.as_str(), op.session.as_deref())).collect::<Vec<_>>(), [("conversation.send", Some("s-1lcj6n91"))]);
        assert!(!format!("{late:?}").contains("secret"), "never the params");
        assert!(ops.overdue(now + STILL_RUNNING * 2).is_empty(), "once");
        drop(stuck);
        assert!(lock(&ops.ops).1.is_empty());
    }

    #[test]
    fn an_op_that_waits_on_purpose_gets_that_time_too() {
        let ops = RunningOps::default();
        let _wait = ops.begin("session.wait", &json!({"timeout": 900}), &json!(1), None);
        let now = Instant::now();
        assert!(ops.overdue(now + Duration::from_secs(900)).is_empty());
        assert_eq!(ops.overdue(now + Duration::from_secs(900) + STILL_RUNNING).len(), 1);
    }

    #[test]
    fn a_sessions_name_stays_out_of_the_log() {
        assert!(is_id("s-1lcj6n91") && is_id("box/s-1lcj6n91"));
        assert!(!is_id("fix the login") && !is_id("a-long-name"));
    }
}
