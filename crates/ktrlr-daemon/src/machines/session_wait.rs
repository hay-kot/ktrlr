//! `session.wait`: block until watched sessions reach an agent status.
//!
//! The hub answers it for every machine. It never forwards the wait, because
//! a call holds a machine's call stream for as long as it runs. A remote
//! session is looked up once with a forwarded `session.show`; after that, the
//! hub reads its own copy of that machine's sessions, which it updates from
//! the machine's events before it relays them to this subscription.

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use ktrlr_ops::agent::sessions::{DEFAULT_WAIT_TIMEOUT, SessionWaitIn, SessionWaitOut};
use ktrlr_ops::core::machines::LinkState;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::view::SessionView;

use super::qualify;
use super::remote::cached_sessions;
use super::route::{Target, forward, split};
use crate::agent_sessions::{refresh_if_cold, resolve, view};
use crate::{Inner, State};

const QUEUE: usize = 256;

struct Watched {
    /// None for this daemon's own session.
    machine: Option<String>,
    /// The id on its own machine.
    id: String,
    /// The view as last seen: the baseline until an event says otherwise.
    last: Option<Value>,
    start_status: Option<String>,
}

impl Watched {
    fn qualified_id(&self) -> String {
        match &self.machine {
            Some(machine) => qualify::qualify(machine, &self.id),
            None => self.id.clone(),
        }
    }

    /// Reads the session's view from this daemon's store, or from the hub's copy of its machine. None: it was deleted.
    fn refresh(&mut self, state: &State) {
        self.last = match &self.machine {
            None => state.sessions.get(&self.id).ok().and_then(|s| serde_json::to_value(view(state, &s)).ok()),
            Some(machine) => match cached_sessions(state, machine) {
                Some((_, rows)) => rows.into_iter().find(|row| row["id"].as_str() == Some(&self.id)).map(|mut row| {
                    qualify::session_view(machine, &mut row);
                    row
                }),
                // No copy yet: keep what session.show answered.
                None => self.last.take(),
            },
        };
    }

    fn status(&self) -> Option<&str> {
        self.last.as_ref().and_then(|v| v["status"].as_str())
    }

    /// Whether the session can still change: a stopped, recycled or deleted one cannot.
    fn ended(&self) -> bool {
        self.last.as_ref().is_none_or(|v| !matches!(v["state"].as_str(), Some("active" | "creating")))
    }

    fn matches(&self, until: &[String]) -> bool {
        if self.ended() {
            return true;
        }
        let status = self.status();
        if until.is_empty() {
            return status != self.start_status.as_deref();
        }
        status.is_some_and(|s| until.iter().any(|u| u == s || (u == "ready" && matches!(s, "idle" | "done"))))
    }
}

pub(crate) fn wait(inner: &Arc<Inner>, input: SessionWaitIn) -> Result<SessionWaitOut, RpcError> {
    refresh_if_cold(inner);
    let timeout = Duration::from_secs_f64(input.timeout.unwrap_or(DEFAULT_WAIT_TIMEOUT));
    // `split` reads the link table under the state lock, and a remote lookup is a call to another machine: both go before the lock below.
    let targets: Vec<(Target, String)> = input
        .sessions
        .iter()
        .map(|r| {
            let (target, id) = split(inner, r);
            (target, id.to_owned())
        })
        .collect();
    let mut remote = Vec::new();
    // A machine that cannot answer the lookup is the same news as one whose link drops during the wait: the answer names it in offline.
    let mut offline: Vec<String> = Vec::new();
    for (target, id) in &targets {
        if let Target::There(machine) = target {
            let shown = match forward(inner, machine, "session.show", json!({ "session": qualify::qualify(sessions::LOCAL_MACHINE, id) }), Duration::ZERO) {
                Ok(shown) => shown,
                Err(e) if e.kind() == ErrorKind::Unavailable => {
                    if !offline.contains(machine) {
                        offline.push(machine.clone());
                    }
                    remote.push(None);
                    continue;
                }
                Err(e) => return Err(e),
            };
            let bare = shown["id"].as_str().and_then(|q| q.strip_prefix(&format!("{machine}/"))).unwrap_or_default().to_owned();
            remote.push(Some(Watched { machine: Some(machine.clone()), id: bare, last: Some(shown), start_status: None }));
        }
    }
    offline.sort();
    let mut remote = remote.into_iter();
    let mut watched: Vec<Watched> = Vec::new();
    let subscription = {
        let mut state = inner.state();
        for (target, id) in &targets {
            let entry = match target {
                Target::Here => {
                    let session = resolve(&state, id)?;
                    let last = serde_json::to_value(view(&state, &session)).ok();
                    Watched { machine: None, id: session.id, last, start_status: None }
                }
                Target::There(_) => match remote.next().expect("one lookup per remote reference") {
                    Some(found) => found,
                    None => continue,
                },
            };
            if !watched.iter().any(|w| w.machine == entry.machine && w.id == entry.id) {
                watched.push(entry);
            }
        }
        for w in &mut watched {
            w.start_status = w.status().map(str::to_owned);
        }
        state.hub.subscribe(vec![Topic::Sessions, Topic::Machines], QUEUE)
    };

    let deadline = Instant::now() + timeout;
    loop {
        let matched: Vec<String> = watched.iter().filter(|w| w.matches(&input.until)).map(Watched::qualified_id).collect();
        let left = deadline.saturating_duration_since(Instant::now());
        if !matched.is_empty() || !offline.is_empty() || left.is_zero() {
            let timed_out = matched.is_empty() && offline.is_empty();
            return Ok(SessionWaitOut { matched, sessions: views(&watched), timed_out, offline });
        }
        match subscription.rx.recv_timeout(left) {
            Ok(_) => {
                while subscription.rx.try_recv().is_ok() {}
                let state = inner.state();
                watched.iter_mut().for_each(|w| w.refresh(&state));
                offline = down(&state, &watched);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(RpcError::new(ErrorKind::Unavailable, "the daemon is stopping")),
        }
    }
}

fn views(watched: &[Watched]) -> Vec<SessionView> {
    watched.iter().filter_map(|w| w.last.clone()).filter_map(|v| serde_json::from_value(v).ok()).collect()
}

/// The machines of watched sessions whose link is not connected: their events stopped, so the copy can no longer change.
fn down(state: &State, watched: &[Watched]) -> Vec<String> {
    let mut machines: Vec<String> =
        watched.iter().filter_map(|w| w.machine.clone()).filter(|m| state.links.entries.get(m).is_none_or(|entry| super::view(m, entry).link != LinkState::Connected)).collect();
    machines.sort();
    machines.dedup();
    machines
}
