//! Asks: questions an agent puts to the person. Each daemon keeps the asks of its own machine's sessions in memory: a
//! pending ask belongs to a live call, which a restart ends anyway. Every change goes out as `ask.changed` on the
//! sessions topic. A pending ask raises a `needs` notification here; the hub raises its own for a linked machine's ask
//! when the event comes in (`remote_event`), so the bell of the app the person sits at shows it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::asks::{Ask, AskAnswer, AskAnswerIn, AskCancel, AskCancelIn, AskCreate, AskCreateIn, AskList, AskListIn, AskListOut, AskStatus, AskWait, DEFAULT_WAIT_S};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::Value;
use sessions::{LOCAL_MACHINE, NewNotification, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich};

use crate::{Caller, Inner, Router, State};

/// How long a settled ask stays for `ask.wait` and `ask.list --all`.
const KEEP_SETTLED: Duration = Duration::from_secs(3600);
const SOURCE: &str = "ask";

/// Wakes every `ask.wait` when any ask changes: a generation, so a waiter that read it before a change never misses it.
#[derive(Default)]
struct Wake {
    generation: Mutex<u64>,
    condvar: Condvar,
}

impl Wake {
    fn generation(&self) -> u64 {
        *crate::lock(&self.generation)
    }

    fn notify(&self) {
        *crate::lock(&self.generation) += 1;
        self.condvar.notify_all();
    }

    fn wait_past(&self, seen: u64, until: Instant) {
        let mut generation = crate::lock(&self.generation);
        while *generation == seen {
            let Some(left) = until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) else { return };
            generation = self.condvar.wait_timeout(generation, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

struct Entry {
    ask: Ask,
    /// The `needs` row this daemon raised for it.
    notification: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Asks {
    by_id: BTreeMap<String, Entry>,
    wake: Arc<Wake>,
    /// The rows this hub raised for linked machines' asks, by the ask's qualified id.
    remote_rows: HashMap<String, i64>,
}

impl Asks {
    fn prune(&mut self) {
        let cutoff = Timestamp::now().0.saturating_sub(i64::try_from(KEEP_SETTLED.as_nanos()).unwrap_or(i64::MAX));
        self.by_id.retain(|_, entry| entry.ask.settled_at.is_none_or(|at| at.0 > cutoff));
    }
}

/// An ask's id as this daemon keeps it: a hub forwards `local/<id>`.
fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL_MACHINE}/")).unwrap_or(id)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no ask {id}")).hint("an ask is kept an hour after it settles, and a daemon restart drops every ask")
}

fn publish(state: &mut State, ask: &Ask) {
    state.hub.publish(Topic::Sessions, "ask.changed", serde_json::to_value(ask).expect("an ask is JSON"));
}

fn raise(state: &mut State, machine: &str, ask: &Ask, asker: &str) -> Option<i64> {
    let title = format!("{asker} asks: {}", ask.header.as_deref().unwrap_or("a question"));
    let target = ask.session.clone().map(NotificationTarget::session).unwrap_or_default();
    let new = NewNotification::raised(machine, NotificationKind::Agent, NotificationLevel::Needs, title, Some(ask.question.clone()), Some(SOURCE.to_owned()), target);
    match crate::notifications::append(state, &new) {
        Ok(row) => Some(row.id),
        Err(e) => {
            tracing::warn!(ask = %ask.id, error = %e.message, "cannot raise the notification of an ask");
            None
        }
    }
}

fn mark_read(state: &mut State, row: Option<i64>) {
    let Some(id) = row else { return };
    if let Err(e) = crate::notifications::mark_read(state, ReadWhich::Ids(&[id])) {
        tracing::warn!(row = id, error = %e.message, "cannot mark an ask's notification read");
    }
}

fn create(inner: &Arc<Inner>, caller: Option<&Caller>, input: AskCreateIn) -> Result<Ask, RpcError> {
    let wait = input.wait;
    let id = {
        let mut state = inner.state();
        // An agent asks for its own session; a person's shell or an outside client may name one, or none.
        let session = match (&input.session, caller) {
            (Some(reference), _) => Some(crate::agent_sessions::resolve(&state, reference)?),
            (None, Some(caller)) if caller.foreign_machine.is_none() => state.sessions.get(&caller.id).ok(),
            _ => None,
        };
        let asker = session.as_ref().map_or_else(|| "An agent".to_owned(), |s| s.name.clone());
        // Another session's ask can't come from this caller's terminal: that terminal is in the caller's own session.
        let terminal = input.terminal.filter(|t| input.session.is_none() && session.is_some() && !t.trim().is_empty());
        let ask = Ask {
            id: ktrlr_kernel::random_id("ask-"),
            machine: LOCAL_MACHINE.to_owned(),
            session: session.map(|s| s.id),
            terminal,
            question: input.question.trim().to_owned(),
            header: input.header.map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()),
            options: input
                .options
                .into_iter()
                .map(|mut o| {
                    o.label = o.label.trim().to_owned();
                    o
                })
                .collect(),
            multi: input.multi,
            other: input.other.unwrap_or(true),
            status: AskStatus::Pending,
            answer: Vec::new(),
            note: None,
            created_at: Timestamp::now(),
            settled_at: None,
        };
        state.asks.prune();
        let notification = raise(&mut state, LOCAL_MACHINE, &ask, &asker);
        publish(&mut state, &ask);
        let id = ask.id.clone();
        state.asks.by_id.insert(id.clone(), Entry { ask, notification });
        state.asks.wake.notify();
        id
    };
    wait_for(inner, &id, wait)
}

/// The ask once it settles, or as it stands after `wait` seconds.
fn wait_for(inner: &Arc<Inner>, id: &str, wait: Option<f64>) -> Result<Ask, RpcError> {
    let until = Instant::now() + Duration::from_secs_f64(wait.unwrap_or(DEFAULT_WAIT_S).max(0.0));
    let wake = Arc::clone(&inner.state().asks.wake);
    loop {
        // The generation before the ask: a change made after this read makes `wait_past` return at once.
        let seen = wake.generation();
        let ask = inner.state().asks.by_id.get(id).map(|entry| entry.ask.clone()).ok_or_else(|| not_found(id))?;
        if ask.status != AskStatus::Pending || Instant::now() >= until {
            return Ok(ask);
        }
        wake.wait_past(seen, until);
    }
}

/// Settles a pending ask and tells everyone who waits on it.
fn settle(state: &mut State, id: &str, change: impl FnOnce(&mut Ask) -> Result<(), RpcError>) -> Result<Ask, RpcError> {
    let entry = state.asks.by_id.get_mut(id).ok_or_else(|| not_found(id))?;
    if entry.ask.status != AskStatus::Pending {
        let status = serde_json::to_value(entry.ask.status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        return Err(RpcError::new(ErrorKind::Conflict, format!("ask {id} is {status} already")));
    }
    change(&mut entry.ask)?;
    entry.ask.settled_at = Some(Timestamp::now());
    let (ask, row) = (entry.ask.clone(), entry.notification.take());
    mark_read(state, row);
    publish(state, &ask);
    state.asks.wake.notify();
    Ok(ask)
}

/// Splits an answer into picked labels and typed text, and checks it against the ask.
fn checked_answer(ask: &Ask, answer: &[String]) -> Result<Vec<String>, RpcError> {
    let answer: Vec<String> = answer.iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
    let (picked, typed): (Vec<&String>, Vec<&String>) = answer.iter().partition(|a| ask.options.iter().any(|o| &o.label == *a));
    if !typed.is_empty() && !ask.other {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{:?} is not an option of ask {}", typed[0], ask.id)).hint("this ask takes only its options' labels"));
    }
    if !ask.multi && picked.len() + typed.len() > 1 {
        return Err(RpcError::new(ErrorKind::Invalid, format!("ask {} takes one answer", ask.id)));
    }
    Ok(picked.into_iter().chain(typed).cloned().collect())
}

fn answer(inner: &Arc<Inner>, input: AskAnswerIn) -> Result<Ask, RpcError> {
    let id = own_id(&input.id).to_owned();
    let mut state = inner.state();
    settle(&mut state, &id, |ask| {
        ask.answer = checked_answer(ask, &input.answer)?;
        ask.status = AskStatus::Answered;
        Ok(())
    })
}

fn cancel(inner: &Arc<Inner>, input: AskCancelIn, note: &str) -> Result<Ask, RpcError> {
    let id = own_id(&input.id).to_owned();
    let mut state = inner.state();
    settle(&mut state, &id, |ask| {
        ask.status = AskStatus::Cancelled;
        ask.note = Some(note.to_owned());
        Ok(())
    })
}

fn list(inner: &Arc<Inner>, input: AskListIn) -> Result<AskListOut, RpcError> {
    let mut state = inner.state();
    state.asks.prune();
    let session = input.session.as_deref().map(own_id);
    let asks = state
        .asks
        .by_id
        .values()
        .map(|entry| &entry.ask)
        .filter(|ask| input.all || ask.status == AskStatus::Pending)
        .filter(|ask| session.is_none_or(|s| ask.session.as_deref() == Some(s)))
        .cloned()
        .collect::<Vec<_>>();
    let mut asks = asks;
    asks.sort_by_key(|ask| ask.created_at.0);
    Ok(AskListOut { asks })
}

/// Cancels the pending asks of a session that stopped or went away: no agent waits on them any more.
pub(crate) fn session_ended(inner: &Inner, session: &str) {
    let mut state = inner.state();
    let ids: Vec<String> = state.asks.by_id.values().filter(|e| e.ask.status == AskStatus::Pending && e.ask.session.as_deref() == Some(session)).map(|e| e.ask.id.clone()).collect();
    for id in ids {
        let _ = settle(&mut state, &id, |ask| {
            ask.status = AskStatus::Cancelled;
            ask.note = Some("the session stopped".to_owned());
            Ok(())
        });
    }
}

/// A linked machine's `ask.changed`, before the hub qualifies it: a new pending ask raises a row in this hub's history,
/// and a settled one marks it read.
pub(crate) fn remote_event(state: &mut State, machine: &str, data: &Value) {
    let Ok(ask) = serde_json::from_value::<Ask>(data.clone()) else { return };
    let key = crate::machines::qualify::qualify(machine, &ask.id);
    match ask.status {
        AskStatus::Pending if !state.asks.remote_rows.contains_key(&key) => {
            let asker = ask.session.as_deref().and_then(|id| crate::machines::cached_session_name(state, machine, id)).unwrap_or_else(|| "An agent".to_owned());
            if let Some(row) = raise(state, machine, &ask, &asker) {
                state.asks.remote_rows.insert(key, row);
            }
        }
        AskStatus::Pending => {}
        AskStatus::Answered | AskStatus::Cancelled => {
            let row = state.asks.remote_rows.remove(&key);
            mark_read(state, row);
        }
    }
}

pub fn ask_handlers(router: &mut Router) {
    router.bind_free::<AskCreate>(create);
    router.bind_free::<AskWait>(|inner, _, input| wait_for(inner, own_id(&input.id), input.wait));
    router.bind_free::<AskAnswer>(|inner, _, input| answer(inner, input));
    router.bind_free::<AskCancel>(|inner, _, input| cancel(inner, input, "skipped"));
    router.bind_free::<AskList>(|inner, _, input| list(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::asks::AskOption;

    fn ask(multi: bool, other: bool) -> Ask {
        Ask {
            id: "ask-1".into(),
            machine: "local".into(),
            session: None,
            terminal: None,
            question: "Which store?".into(),
            header: None,
            options: ["Join table", "JSON column"].map(|label| AskOption { label: label.into(), description: None }).to_vec(),
            multi,
            other,
            status: AskStatus::Pending,
            answer: Vec::new(),
            note: None,
            created_at: Timestamp(0),
            settled_at: None,
        }
    }

    #[test]
    fn an_answer_puts_labels_before_typed_text_and_keeps_to_what_the_ask_takes() {
        let both = ask(true, true);
        assert_eq!(checked_answer(&both, &[" mine ".into(), "JSON column".into()]).unwrap(), ["JSON column", "mine"]);
        assert_eq!(checked_answer(&ask(false, true), &["Join table".into(), "JSON column".into()]).unwrap_err().kind(), ErrorKind::Invalid, "one pick");
        assert_eq!(checked_answer(&ask(true, false), &["mine".into()]).unwrap_err().kind(), ErrorKind::Invalid, "labels only");
    }

    #[test]
    fn a_waiter_wakes_on_a_change_and_never_misses_one_made_before_it_waits() {
        let wake = Arc::new(Wake::default());
        let seen = wake.generation();
        wake.notify();
        let started = Instant::now();
        wake.wait_past(seen, Instant::now() + Duration::from_secs(60));
        assert!(started.elapsed() < Duration::from_secs(30), "a change before the wait returns at once");
        let seen = wake.generation();
        let other = Arc::clone(&wake);
        let notifier = std::thread::spawn(move || other.notify());
        wake.wait_past(seen, Instant::now() + Duration::from_secs(60));
        notifier.join().unwrap();
        assert!(wake.generation() > seen);
    }
}
