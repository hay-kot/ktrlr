//! What a session shows while a stop, recycle or delete runs, and after one
//! fails. The daemon's own state lags the call, so the tree reads this layer
//! first: the session leaves (recycle, delete) or dims (stop) at once, and a
//! failed call puts it back with a marker instead of leaving it half gone.

use super::{Note, Session};
use std::collections::HashMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Stop,
    Recycle,
    Delete,
}

impl Verb {
    pub fn from_command(name: &str) -> Option<Verb> {
        match name {
            "session.stop" => Some(Verb::Stop),
            "session.recycle" => Some(Verb::Recycle),
            "session.delete" => Some(Verb::Delete),
            _ => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Verb::Stop => "session.stop",
            Verb::Recycle => "session.recycle",
            Verb::Delete => "session.delete",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Verb::Stop => "stop",
            Verb::Recycle => "recycle",
            Verb::Delete => "delete",
        }
    }

    /// Whether the session leaves the tree while this runs.
    pub fn removes(self) -> bool {
        self != Verb::Stop
    }
}

/// A call in flight for one session.
#[derive(Clone, Debug)]
pub struct Pending {
    pub verb: Verb,
    pub since: Instant,
}

/// A call that failed. Kept until the session changes state or the person tries again.
#[derive(Clone, Debug)]
pub struct Failure {
    pub verb: Verb,
    /// The session's daemon state when the call failed.
    pub state: String,
    /// The failed run, when the daemon recorded one (`run_id` on the session).
    pub run_id: Option<String>,
    /// Set when the machine did not answer and the call may have applied: the key a retry repeats.
    pub op_id: Option<String>,
}

/// `sessions` as the tree shows them while calls run or after they failed.
/// `run_id` reads a session's current `run_id` from the daemon's view.
pub fn apply(
    sessions: Vec<Session>,
    pending: &HashMap<String, Pending>,
    failures: &HashMap<String, Failure>,
    run_id: impl Fn(&str) -> Option<String>,
) -> Vec<Session> {
    sessions
        .into_iter()
        .filter_map(|mut s| {
            if let Some(p) = pending.get(&s.id) {
                if p.verb.removes() {
                    return None;
                }
                s.terminals.clear();
                s.note = Some(Note { text: "stopping\u{2026}".into(), ..Note::default() });
            } else if let Some(f) = failures.get(&s.id) {
                let run_id = run_id(&s.id).or_else(|| f.run_id.clone());
                s.note = Some(match &f.op_id {
                    Some(_) => Note { text: format!("{} unanswered", f.verb.word()), failed: true, tip: Some(format!("The machine did not answer, and the {} may have applied. Click to retry; a repeat is safe.", f.verb.word())), retry: Some(f.verb.command()), ..Note::default() },
                    None => Note { text: format!("{} failed", f.verb.word()), failed: true, run_id, ..Note::default() },
                });
            }
            Some(s)
        })
        .collect()
}

/// Drops what the daemon's state has caught up with: a recycled or deleted
/// session that is gone, a stopped one that now says so, and a failure whose
/// session moved on. `state_of` is the session's daemon state, None when gone.
/// Returns the sessions a recycle or delete removed, which the spaces list
/// keeps hiding until the window drops their leftover space.
pub fn settle(
    pending: &mut HashMap<String, Pending>,
    failures: &mut HashMap<String, Failure>,
    state_of: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut removed = Vec::new();
    pending.retain(|id, p| {
        let state = state_of(id);
        let keep = match p.verb {
            Verb::Stop => state.as_deref().is_some_and(|s| s != "stopped"),
            _ => state.is_some(),
        };
        if !keep && p.verb.removes() {
            removed.push(id.clone());
        }
        keep
    });
    failures.retain(|id, f| state_of(id).is_some_and(|state| state == f.state));
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SessionTerminal;

    fn session(id: &str) -> Session {
        Session {
            id: id.into(),
            name: id.into(),
            terminals: vec![SessionTerminal {
                address: "t1".into(),
                pane: "p1".into(),
                label: "claude".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn pending(verb: Verb) -> Pending {
        Pending {
            verb,
            since: Instant::now(),
        }
    }

    #[test]
    fn a_recycle_or_delete_hides_the_session_and_its_terminals_at_once() {
        for verb in [Verb::Recycle, Verb::Delete] {
            let shown = apply(
                vec![session("s-1"), session("s-2")],
                &HashMap::from([("s-1".into(), pending(verb))]),
                &HashMap::new(),
                |_| None,
            );
            assert_eq!(
                shown.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                ["s-2"]
            );
        }
    }

    #[test]
    fn a_stop_dims_the_row_and_hides_its_terminals() {
        let shown = apply(
            vec![session("s-1")],
            &HashMap::from([("s-1".into(), pending(Verb::Stop))]),
            &HashMap::new(),
            |_| None,
        );
        assert!(shown[0].terminals.is_empty() && !shown[0].stopped);
        assert_eq!(
            shown[0].note,
            Some(Note {
                text: "stopping\u{2026}".into(),
                ..Note::default()
            })
        );
    }

    #[test]
    fn a_failure_marks_the_row_and_carries_the_run() {
        let failures = HashMap::from([(
            "s-1".into(),
            Failure {
                verb: Verb::Recycle,
                state: "active".into(),
                run_id: Some("r-old".into()),
                op_id: None,
            },
        )]);
        let shown = apply(vec![session("s-1")], &HashMap::new(), &failures, |_| {
            Some("r-9".into())
        });
        assert_eq!(
            shown[0].note,
            Some(Note {
                text: "recycle failed".into(),
                failed: true,
                run_id: Some("r-9".into()),
                ..Note::default()
            })
        );
        assert_eq!(
            shown[0].terminals.len(),
            1,
            "a failed call gives the terminals back"
        );
        let shown = apply(vec![session("s-1")], &HashMap::new(), &failures, |_| None);
        assert_eq!(
            shown[0].note.as_ref().unwrap().run_id.as_deref(),
            Some("r-old")
        );
    }

    #[test]
    fn a_call_that_may_have_applied_offers_a_retry_instead_of_the_run() {
        let failures = HashMap::from([(
            "s-1".into(),
            Failure {
                verb: Verb::Stop,
                state: "active".into(),
                run_id: Some("r-old".into()),
                op_id: Some("k-1".into()),
            },
        )]);
        let shown = apply(vec![session("s-1")], &HashMap::new(), &failures, |_| {
            Some("r-9".into())
        });
        let note = shown[0].note.as_ref().unwrap();
        assert_eq!(
            (
                note.text.as_str(),
                note.failed,
                note.retry,
                note.run_id.as_deref()
            ),
            ("stop unanswered", true, Some("session.stop"), None)
        );
    }

    #[test]
    fn the_daemons_state_settles_what_it_caught_up_with() {
        let mut pend = HashMap::from([
            ("gone".to_owned(), pending(Verb::Delete)),
            ("kept".to_owned(), pending(Verb::Recycle)),
            ("off".to_owned(), pending(Verb::Stop)),
            ("on".to_owned(), pending(Verb::Stop)),
        ]);
        let mut fails = HashMap::from([
            (
                "moved".to_owned(),
                Failure {
                    verb: Verb::Stop,
                    state: "active".into(),
                    run_id: None,
                    op_id: None,
                },
            ),
            (
                "same".to_owned(),
                Failure {
                    verb: Verb::Stop,
                    state: "active".into(),
                    run_id: None,
                    op_id: None,
                },
            ),
        ]);
        let state = |id: &str| match id {
            "gone" => None,
            "off" | "moved" => Some("stopped".to_owned()),
            _ => Some("active".to_owned()),
        };
        let mut removed = settle(&mut pend, &mut fails, state);
        removed.sort();
        assert_eq!(removed, ["gone"]);
        let mut left: Vec<_> = pend.keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["kept", "on"]);
        assert_eq!(fails.keys().collect::<Vec<_>>(), ["same"]);
    }
}
