//! Asks: questions an agent puts to the person. Each daemon keeps the asks of its own machine's sessions in memory: a
//! pending ask belongs to a live call, which a restart ends anyway. Every change goes out as `ask.changed` on the
//! sessions topic. A pending ask raises a `needs` notification here; the hub raises its own for a linked machine's ask
//! when the event comes in (`remote_event`), so the bell of the app the person sits at shows it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_kernel::notifications::KEEP;
use ktrlr_ops::agent::asks::{
    Ask, AskAnswer, AskAnswerIn, AskAnswered, AskCancel, AskCancelIn, AskCreate, AskCreateIn, AskList, AskListIn, AskListOut, AskQuestion, AskQuestionIn, AskStatus, AskWait, DEFAULT_WAIT_S,
    question_id,
};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::Value;
use sessions::view::SessionAgent;
use sessions::{AgentState, LOCAL_MACHINE, NewNotification, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich, Session};

use crate::{Caller, Inner, Router, State};

/// How long a settled ask stays for `ask.wait` and `ask.list --all`.
const KEEP_SETTLED: Duration = Duration::from_secs(3600);
pub(crate) const SOURCE: &str = "ask";
/// What the asks that wait may take together. An ask past it is refused: dropping one that waits would leave its agent without an answer.
const MAX_WAITING_BYTES: usize = 4 << 20;
/// What all kept asks may take together, so that `ask.list` stays under half of `ktrlr_proto::MAX_LINE`: 8 MiB less room for the reply around them.
const MAX_KEPT_BYTES: usize = (8 << 20) - (64 << 10);
/// What a reply adds to an ask at most: the machine's name before its ids.
const QUALIFIED_BYTES: usize = 128;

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
    /// What the ask takes of a line.
    bytes: usize,
}

fn bytes_of(ask: &Ask) -> usize {
    serde_json::to_string(ask).expect("an ask is JSON").len() + QUALIFIED_BYTES
}

#[derive(Default)]
pub(crate) struct Asks {
    by_id: BTreeMap<String, Entry>,
    wake: Arc<Wake>,
}

impl Asks {
    fn prune(&mut self) {
        let cutoff = Timestamp::now().0.saturating_sub(i64::try_from(KEEP_SETTLED.as_nanos()).unwrap_or(i64::MAX));
        self.by_id.retain(|_, entry| entry.ask.settled_at.is_none_or(|at| at.0 > cutoff));
        let mut kept: usize = self.by_id.values().map(|entry| entry.bytes).sum();
        if kept <= MAX_KEPT_BYTES {
            return;
        }
        let mut settled: Vec<(Timestamp, String)> = self.by_id.iter().filter_map(|(id, entry)| Some((entry.ask.settled_at?, id.clone()))).collect();
        settled.sort_by_key(|(at, _)| at.0);
        for (_, id) in settled {
            if kept <= MAX_KEPT_BYTES {
                break;
            }
            kept -= self.by_id.remove(&id).map_or(0, |entry| entry.bytes);
        }
    }

    /// Whether an ask of `bytes` more may wait.
    fn check_room(&self, bytes: usize) -> Result<(), RpcError> {
        let waiting = self.by_id.values().filter(|entry| entry.ask.status == AskStatus::Pending);
        let (count, held) = waiting.fold((0, 0), |(count, held), entry| (count + 1, held + entry.bytes));
        if held + bytes <= MAX_WAITING_BYTES {
            return Ok(());
        }
        Err(RpcError::new(ErrorKind::Conflict, format!("no room for this ask: {count} asks wait already, and together they may take {} MiB", MAX_WAITING_BYTES >> 20))
            .hint("the person has to answer some first: ask again later, or put the question in your message. Asks of other agents are not yours to cancel"))
    }
}

/// An ask's id as this daemon keeps it: a hub forwards `local/<id>`.
fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL_MACHINE}/")).unwrap_or(id)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no ask {id}")).hint("an ask is kept an hour after it settles, less when many large ones do, and a daemon restart drops every ask")
}

fn publish(state: &mut State, ask: &Ask) {
    state.hub.publish(Topic::Sessions, "ask.changed", serde_json::to_value(ask).expect("an ask is JSON"));
}

fn raise(state: &mut State, machine: &str, ask: &Ask, asker: &str) -> Option<i64> {
    let title = match ask.questions.len() {
        0 | 1 => format!("{asker} asks: {}", ask.header.as_deref().unwrap_or("a question")),
        several => format!("{asker} asks {several} questions"),
    };
    let target = NotificationTarget { agent: ask.agent.clone().filter(|_| ask.session.is_some()), ..ask.session.clone().map(NotificationTarget::session).unwrap_or_default() };
    let mut new = NewNotification::raised(machine, NotificationKind::Agent, NotificationLevel::Needs, title, Some(ask.question.clone()), Some(SOURCE.to_owned()), target);
    new.wait = Some(ask.id.clone());
    match crate::notifications::append(state, &new) {
        Ok(row) => Some(row.id),
        Err(e) => {
            tracing::warn!(ask = %ask.id, error = %e.message, "cannot raise the notification of an ask");
            None
        }
    }
}

fn mark_read(state: &mut State, rows: &[i64]) {
    if let Err(e) = crate::notifications::mark_read(state, ReadWhich::Ids(rows)) {
        tracing::warn!(?rows, error = %e.message, "cannot mark the notifications of asks read");
    }
}

/// The history rows of a machine's asks: the row, the ask's id there and whether nobody has read it.
fn rows_of(state: &State, machine: &str) -> Vec<(i64, String, bool)> {
    state.sessions.waits_of(machine, SOURCE).unwrap_or_else(|error| {
        tracing::warn!(machine, %error, "cannot read the notifications of asks");
        Vec::new()
    })
}

/// Marks the rows of this machine's asks read when the daemon starts: the asks ended with the last daemon.
pub(crate) fn end_lost(state: &mut State) {
    let lost: Vec<i64> = rows_of(state, LOCAL_MACHINE).into_iter().filter(|(_, _, unread)| *unread).map(|(row, ..)| row).collect();
    mark_read(state, &lost);
}

/// What the waiting asks may take of a snapshot, which carries sessions, runs and more in the same line. A line over the protocol's limit ends the link.
const MAX_SNAPSHOT_BYTES: usize = 1 << 20;

/// What a hub needs to alert for an ask: who asks, how the question starts and how many there are. The person reads and answers the whole one from `ask.list`.
fn shortened(ask: &Ask) -> Ask {
    let start = |text: &str| text.chars().take(200).collect::<String>();
    let header = |text: &Option<String>| text.as_deref().map(start);
    let questions = ask.questions.iter().map(|q| AskQuestion { id: q.id.clone(), question: start(&q.question), header: header(&q.header), options: Vec::new(), multi: q.multi, other: q.other });
    Ask { question: start(&ask.question), header: header(&ask.header), options: Vec::new(), questions: questions.collect(), ..ask.clone() }
}

/// This machine's asks that still wait, oldest first, for a hub that did not hear of them. The newest go in first. One that no longer fits
/// goes in short (`shortened`), since a hub takes an ask that is not listed for ended.
pub(crate) fn pending(state: &State) -> Vec<Value> {
    let mut asks: Vec<&Ask> = state.asks.by_id.values().map(|entry| &entry.ask).filter(|ask| ask.status == AskStatus::Pending).collect();
    asks.sort_by_key(|ask| std::cmp::Reverse(ask.created_at.0));
    let mut left = MAX_SNAPSHOT_BYTES;
    let listed = |ask: &Ask| {
        let row = serde_json::to_value(ask).expect("an ask is JSON");
        let size = row.to_string().len();
        if size > left {
            return serde_json::to_value(shortened(ask)).expect("an ask is JSON");
        }
        left -= size;
        row
    };
    let mut rows: Vec<Value> = asks.into_iter().map(listed).collect();
    rows.reverse();
    rows
}

/// The asks a snapshot of a linked machine lists as waiting: one this hub has no row for raises it, and the unread row of one that is not listed is
/// marked read, since that ask ended.
pub(crate) fn remote_snapshot(state: &mut State, machine: &str, waiting: &[Value]) {
    let waits: HashSet<&str> = waiting.iter().filter_map(|ask| ask["id"].as_str()).collect();
    let known = rows_of(state, machine);
    let ended: Vec<i64> = known.iter().filter(|(_, id, unread)| *unread && !waits.contains(id.as_str())).map(|(row, ..)| *row).collect();
    mark_read(state, &ended);
    if let Some(raised) = state.linked_agents.raised_asks.get_mut(machine) {
        raised.retain(|id| waits.contains(id.as_str()));
    }
    let row_of: HashMap<&str, i64> = known.iter().map(|(row, id, _)| (id.as_str(), *row)).collect();
    for ask in crate::agent_alerts::newest_kept(waiting) {
        let row = ask["id"].as_str().and_then(|id| row_of.get(id)).copied();
        take_remote(state, machine, ask, row);
    }
}

/// Marks the rows of a linked machine's asks read that ended while this hub did not hear it. The machine just connected, and an older ktrl there
/// lists no asks in its snapshot (`remote_snapshot`).
pub(crate) fn end_missed(inner: &Arc<Inner>, machine: &str) {
    // Read before the machine answers: an ask it makes after that is not in the answer, and it waits.
    let mut unread = rows_of(&inner.state(), machine);
    unread.retain(|(_, _, unread)| *unread);
    if unread.is_empty() {
        return;
    }
    let (inner, machine) = (Arc::clone(inner), machine.to_owned());
    // The link's own thread delivers the answer, so it cannot wait for it.
    std::thread::spawn(move || {
        let listed = crate::machines::forward(&inner, &machine, "ask.list", serde_json::json!({}), Duration::ZERO);
        let asks = match &listed {
            Ok(listed) => listed["asks"].as_array(),
            Err(error) => {
                tracing::debug!(%machine, error = %error.message, "cannot ask a machine which asks still wait");
                None
            }
        };
        let Some(asks) = asks else { return };
        let waits = |id: &str| asks.iter().filter_map(|ask| ask["id"].as_str()).any(|listed| listed.rsplit('/').next() == Some(id));
        let ended: Vec<i64> = unread.iter().filter(|(_, id, _)| !waits(id)).map(|(row, ..)| *row).collect();
        mark_read(&mut inner.state(), &ended);
    });
}

fn kept_question(index: usize, asked: AskQuestionIn) -> AskQuestion {
    AskQuestion {
        id: question_id(index),
        question: asked.question.trim().to_owned(),
        header: asked.header.map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()),
        options: asked
            .options
            .into_iter()
            .map(|mut o| {
                o.label = o.label.trim().to_owned();
                o
            })
            .collect(),
        multi: asked.multi,
        other: asked.other.unwrap_or(true),
    }
}

/// The agent that puts a question: the one the call names, else the one `agent_address` takes when a call names none (the caller itself when it
/// is an agent of the session, else the session's only agent). A session with no agent that is not closed has no asking agent.
fn asking_agent(inner: &Arc<Inner>, caller: Option<&Caller>, session: &Session, given: Option<&str>) -> Result<Option<SessionAgent>, RpcError> {
    let rows = crate::agent_sessions::session_agent_rows(inner, session);
    let given = given.map(str::trim).filter(|g| !g.is_empty());
    // An ask that names no agent and comes from no agent of a session with several (a person's shell, an outside client, an agent
    // started before KTRLR_AGENT) is the session's, for the bell: the design keeps it out of the "pass --agent" error other ops raise.
    let own = caller.filter(|c| c.foreign_machine.is_none() && c.id == session.id).and_then(|c| c.agent.clone());
    let open = || rows.iter().filter(|a| a.state != AgentState::Closed);
    let name = match given {
        Some(given) => crate::agent_address::resolve(inner, caller, &session.id, Some(given))?.name,
        None => own.filter(|own| open().any(|a| &a.name == own)).or_else(|| (open().count() == 1).then(|| open().next().map(|a| a.name.clone())).flatten()),
    };
    let found = name.and_then(|name| rows.into_iter().find(|a| a.name == name));
    match (given, found) {
        (Some(given), None) => Err(RpcError::new(ErrorKind::Invalid, format!("session {} has no agent {given:?}", session.id)).hint("`ktrl session show` lists its agents")),
        (_, found) => Ok(found),
    }
}

/// The core terminal the strip over a terminal shows an ask on. An agent in the conversation view has none, and a core address the call
/// carries is the caller's own: it is the asking agent's only when no other agent was named.
fn asking_terminal(inner: &Arc<Inner>, caller: Option<&Caller>, session: &Session, agent: Option<&SessionAgent>, input: &AskCreateIn) -> Option<String> {
    let carried = input.terminal.clone().filter(|t| input.session.is_none() && !t.trim().is_empty());
    let Some(agent) = agent else { return carried };
    if agent.view == AgentView::Conversation.as_str() {
        return None;
    }
    let names_another = input.agent.as_deref().is_some_and(|given| caller.and_then(|c| c.agent.as_deref()) != Some(given.trim()));
    if !names_another {
        return carried;
    }
    let live = crate::agent_sessions::live_terminals(inner, session);
    crate::agent_sessions::agent_terminal(&live, &agent.name).map(|t| t.address.clone())
}

fn create(inner: &Arc<Inner>, caller: Option<&Caller>, input: AskCreateIn) -> Result<Ask, RpcError> {
    let wait = input.wait;
    let questions: Vec<AskQuestion> = input.asked().into_iter().enumerate().map(|(n, asked)| kept_question(n, asked)).collect();
    let first = questions.first().cloned().ok_or_else(|| RpcError::new(ErrorKind::Invalid, "give a question"))?;
    // An agent asks for its own session; a person's shell or an outside client may name one, or none.
    let session = {
        let state = inner.state();
        match (&input.session, caller) {
            (Some(reference), _) => Some(crate::agent_sessions::resolve(&state, reference)?),
            (None, Some(caller)) if caller.foreign_machine.is_none() => state.sessions.get(&caller.id).ok(),
            _ => None,
        }
    };
    let agent = match &session {
        Some(session) => asking_agent(inner, caller, session, input.agent.as_deref())?,
        None if input.agent.as_deref().is_some_and(|a| !a.trim().is_empty()) => return Err(RpcError::new(ErrorKind::Invalid, "an agent belongs to a session").hint("give the session too")),
        None => None,
    };
    // Another session's ask can't come from this caller's terminal: that terminal is in the caller's own session.
    let terminal = session.as_ref().and_then(|session| asking_terminal(inner, caller, session, agent.as_ref(), &input));
    let id = {
        let mut state = inner.state();
        let asker = session.as_ref().map_or_else(|| "An agent".to_owned(), |s| s.name.clone());
        let ask = Ask {
            id: ktrlr_kernel::random_id("ask-"),
            machine: LOCAL_MACHINE.to_owned(),
            session: session.map(|s| s.id),
            agent: agent.map(|a| a.name),
            terminal,
            question: first.question,
            header: first.header,
            options: first.options,
            multi: first.multi,
            other: first.other,
            questions,
            status: AskStatus::Pending,
            answer: Vec::new(),
            answers: Vec::new(),
            note: None,
            created_at: Timestamp::now(),
            settled_at: None,
        };
        state.asks.prune();
        let bytes = bytes_of(&ask);
        state.asks.check_room(bytes)?;
        let notification = raise(&mut state, LOCAL_MACHINE, &ask, &asker);
        publish(&mut state, &ask);
        let id = ask.id.clone();
        state.asks.by_id.insert(id.clone(), Entry { ask, notification, bytes });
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
        crate::server::waiting(|| wake.wait_past(seen, until));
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
    entry.bytes = bytes_of(&entry.ask);
    let (ask, row) = (entry.ask.clone(), entry.notification.take());
    mark_read(state, row.as_slice());
    publish(state, &ask);
    state.asks.wake.notify();
    Ok(ask)
}

/// The questions of an ask. One a linked daemon older than `questions` made holds only the first.
fn questions_of(ask: &Ask) -> Vec<AskQuestion> {
    if !ask.questions.is_empty() {
        return ask.questions.clone();
    }
    vec![AskQuestion { id: question_id(0), question: ask.question.clone(), header: ask.header.clone(), options: ask.options.clone(), multi: ask.multi, other: ask.other }]
}

/// Splits the answer to one question into picked labels and typed text, and checks it against the question. `place`
/// names the question in an error.
fn checked_answer(place: &str, question: &AskQuestion, answer: &[String]) -> Result<(Vec<String>, Vec<String>), RpcError> {
    let answer: Vec<String> = answer.iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
    let (picked, typed): (Vec<String>, Vec<String>) = answer.into_iter().partition(|a| question.options.iter().any(|o| &o.label == a));
    if !typed.is_empty() && !question.other {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{:?} is not an option of {place}", typed[0])).hint("it takes only its options' labels"));
    }
    if !question.multi && picked.len() + typed.len() > 1 {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{place} takes one answer")));
    }
    Ok((picked, typed))
}

/// The answer to every question of `ask`, in the order asked, from either shape of `ask.answer`: `answer` for the one
/// question of an ask, `answers` by question id. A question `answers` leaves out has no picks and no typed text.
fn checked_answers(ask: &Ask, input: &AskAnswerIn) -> Result<Vec<AskAnswered>, RpcError> {
    let questions = questions_of(ask);
    let mut given: Vec<Vec<String>> = vec![Vec::new(); questions.len()];
    if input.answers.is_empty() {
        if questions.len() > 1 {
            return Err(RpcError::new(ErrorKind::Invalid, format!("ask {} has {} questions", ask.id, questions.len()))
                .hint("give answers, one entry per question with its id (q1, q2) and answer; on the command line --to q1=Yes --to q2=No"));
        }
        given[0] = input.answer.clone();
    }
    for to in &input.answers {
        let Some(index) = questions.iter().position(|q| q.id == to.id.trim()) else {
            let ids = questions.iter().map(|q| q.id.as_str()).collect::<Vec<_>>().join(", ");
            return Err(RpcError::new(ErrorKind::Invalid, format!("ask {} has no question {:?}", ask.id, to.id)).hint(format!("its questions are {ids}")));
        };
        given[index].extend(to.answer.iter().cloned());
    }
    questions
        .into_iter()
        .zip(given)
        .map(|(question, answer)| {
            let place = if ask.questions.len() > 1 { format!("question {} of ask {}", question.id, ask.id) } else { format!("ask {}", ask.id) };
            let (picked, typed) = checked_answer(&place, &question, &answer)?;
            Ok(AskAnswered { id: question.id, question: question.question, header: question.header, picked, other: Some(typed.join("\n")).filter(|t| !t.is_empty()) })
        })
        .collect()
}

fn answer(inner: &Arc<Inner>, input: AskAnswerIn) -> Result<Ask, RpcError> {
    let id = own_id(&input.id).to_owned();
    let mut state = inner.state();
    settle(&mut state, &id, |ask| {
        let answers = checked_answers(ask, &input)?;
        ask.answer = answers.iter().flat_map(|a| a.picked.iter().cloned().chain(a.other.clone())).collect();
        ask.answers = answers;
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
    let agent = input.agent.as_deref().map(str::trim);
    let asks = state
        .asks
        .by_id
        .values()
        .map(|entry| &entry.ask)
        .filter(|ask| input.all || ask.status == AskStatus::Pending)
        .filter(|ask| session.is_none_or(|s| ask.session.as_deref() == Some(s)))
        .filter(|ask| agent.is_none_or(|a| ask.agent.as_deref() == Some(a)))
        .cloned()
        .collect::<Vec<_>>();
    let mut asks = asks;
    asks.sort_by_key(|ask| ask.created_at.0);
    Ok(AskListOut { asks })
}

/// Cancels the pending asks of a session that stopped or went away: no agent waits on them any more.
pub(crate) fn session_ended(inner: &Inner, session: &str) {
    cancel_pending(inner, session, None, "the session stopped");
}

/// Cancels the pending asks of one agent that closed. The other agents of its session wait on theirs still.
pub(crate) fn agent_closed(inner: &Inner, session: &str, agent: &str) {
    cancel_pending(inner, session, Some(agent), "the agent closed");
}

fn cancel_pending(inner: &Inner, session: &str, agent: Option<&str>, note: &str) {
    let mut state = inner.state();
    let ids: Vec<String> = state
        .asks
        .by_id
        .values()
        .filter(|e| e.ask.status == AskStatus::Pending && e.ask.session.as_deref() == Some(session) && agent.is_none_or(|a| e.ask.agent.as_deref() == Some(a)))
        .map(|e| e.ask.id.clone())
        .collect();
    for id in ids {
        let _ = settle(&mut state, &id, |ask| {
            ask.status = AskStatus::Cancelled;
            ask.note = Some(note.to_owned());
            Ok(())
        });
    }
}

/// A linked machine's `ask.changed`, before the hub qualifies it: a new pending ask raises a row in this hub's history,
/// and a settled one marks it read.
pub(crate) fn remote_event(state: &mut State, machine: &str, data: &Value) {
    let row = rows_of(state, machine).into_iter().find(|(_, id, _)| data["id"].as_str() == Some(id)).map(|(row, ..)| row);
    take_remote(state, machine, data, row);
}

/// `row` is the ask's row in this hub's history.
fn take_remote(state: &mut State, machine: &str, data: &Value, row: Option<i64>) {
    let Ok(ask) = serde_json::from_value::<Ask>(data.clone()) else { return };
    let raised = state.linked_agents.raised_asks.entry(machine.to_owned()).or_default();
    let known = match ask.status {
        // The machine names the ids, so what the hub remembers of them has an end.
        AskStatus::Pending if raised.len() < KEEP as usize => !raised.insert(ask.id.clone()),
        AskStatus::Pending => raised.contains(&ask.id),
        AskStatus::Answered | AskStatus::Cancelled => raised.remove(&ask.id),
    };
    match ask.status {
        AskStatus::Pending if row.is_none() && !known => {
            let asker = ask.session.as_deref().and_then(|id| crate::machines::cached_session_name(state, machine, id)).unwrap_or_else(|| "An agent".to_owned());
            raise(state, machine, &ask, &asker);
        }
        AskStatus::Pending => {}
        AskStatus::Answered | AskStatus::Cancelled => mark_read(state, row.as_slice()),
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
    use ktrlr_ops::Validate;
    use ktrlr_ops::agent::asks::{AskAnswerTo, AskOption};
    use serde_json::json;

    /// An agent that cancels another agent's ask makes it read as one that the person skipped.
    #[test]
    fn a_full_queue_does_not_tell_an_agent_to_cancel_the_asks_of_others() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let options: Vec<serde_json::Value> = (0..8).map(|n| json!({"label": n.to_string(), "description": "d".repeat(4000)})).collect();
        let put = || create(&daemon.inner, None, serde_json::from_value(json!({"question": "Go?", "options": options, "wait": 0})).unwrap());
        let refused = loop {
            if let Err(error) = put() {
                break error;
            }
        };
        assert!(!refused.data.hint.contains("ask cancel"), "{}", refused.data.hint);
    }

    fn question(id: &str, text: &str, labels: &[&str], multi: bool, other: bool) -> AskQuestion {
        AskQuestion { id: id.into(), question: text.into(), header: None, options: labels.iter().map(|label| AskOption { label: (*label).into(), description: None }).collect(), multi, other }
    }

    fn ask_of(questions: Vec<AskQuestion>) -> Ask {
        let first = questions[0].clone();
        Ask {
            id: "ask-1".into(),
            machine: "local".into(),
            session: None,
            agent: None,
            terminal: None,
            question: first.question,
            header: first.header,
            options: first.options,
            multi: first.multi,
            other: first.other,
            questions,
            status: AskStatus::Pending,
            answer: Vec::new(),
            answers: Vec::new(),
            note: None,
            created_at: Timestamp(0),
            settled_at: None,
        }
    }

    fn ask(multi: bool, other: bool) -> Ask {
        ask_of(vec![question("q1", "Which store?", &["Join table", "JSON column"], multi, other)])
    }

    fn three() -> Ask {
        ask_of(vec![
            question("q1", "Which store?", &["Join table", "JSON column"], false, true),
            question("q2", "Which checks?", &["Unit", "Box", "iOS"], true, true),
            question("q3", "Ship today?", &["Yes", "No"], false, false),
        ])
    }

    fn flat(answer: &[&str]) -> AskAnswerIn {
        AskAnswerIn { id: "ask-1".into(), answer: answer.iter().map(|a| (*a).to_owned()).collect(), answers: Vec::new() }
    }

    fn each(answers: &[(&str, &[&str])]) -> AskAnswerIn {
        AskAnswerIn {
            id: "ask-1".into(),
            answer: Vec::new(),
            answers: answers.iter().map(|(id, answer)| AskAnswerTo { id: (*id).into(), answer: answer.iter().map(|a| (*a).to_owned()).collect() }).collect(),
        }
    }

    fn flat_of(answers: &[AskAnswered]) -> Vec<String> {
        answers.iter().flat_map(|a| a.picked.iter().cloned().chain(a.other.clone())).collect()
    }

    #[test]
    fn an_answer_puts_labels_before_typed_text_and_keeps_to_what_the_ask_takes() {
        let both = checked_answers(&ask(true, true), &flat(&[" mine ", "JSON column"])).unwrap();
        assert_eq!(flat_of(&both), ["JSON column", "mine"]);
        assert_eq!((both[0].picked.as_slice(), both[0].other.as_deref()), (["JSON column".to_owned()].as_slice(), Some("mine")));
        assert_eq!(checked_answers(&ask(false, true), &flat(&["Join table", "JSON column"])).unwrap_err().kind(), ErrorKind::Invalid, "one pick");
        assert_eq!(checked_answers(&ask(true, false), &flat(&["mine"])).unwrap_err().kind(), ErrorKind::Invalid, "labels only");
    }

    #[test]
    fn an_ask_of_several_questions_takes_one_answer_with_each_question() {
        let answers = checked_answers(&three(), &each(&[("q2", &["Unit", "iOS", "the gate too"]), ("q1", &["a view"]), ("q3", &["No"])])).unwrap();
        let read: Vec<(&str, &str, Vec<&str>, Option<&str>)> =
            answers.iter().map(|a| (a.id.as_str(), a.question.as_str(), a.picked.iter().map(String::as_str).collect(), a.other.as_deref())).collect();
        assert_eq!(read, [("q1", "Which store?", vec![], Some("a view")), ("q2", "Which checks?", vec!["Unit", "iOS"], Some("the gate too")), ("q3", "Ship today?", vec!["No"], None)]);
        assert_eq!(flat_of(&answers), ["a view", "Unit", "iOS", "the gate too", "No"], "the flat answer follows the questions");
    }

    #[test]
    fn a_question_left_out_has_no_answer_and_a_wrong_one_is_refused() {
        let answers = checked_answers(&three(), &each(&[("q3", &["Yes"])])).unwrap();
        assert_eq!(answers.len(), 3, "every question is in the answer");
        assert!(answers[0].picked.is_empty() && answers[0].other.is_none() && answers[1].picked.is_empty());
        assert_eq!(answers[2].picked, ["Yes"]);
        let flat_only = checked_answers(&three(), &flat(&["Join table"])).unwrap_err();
        assert_eq!(flat_only.kind(), ErrorKind::Invalid, "answer alone would answer one question of three");
        assert!(flat_only.message.contains("3 questions"), "{}", flat_only.message);
        assert_eq!(checked_answers(&three(), &each(&[("q9", &["Yes"])])).unwrap_err().kind(), ErrorKind::Invalid, "an unknown question");
        assert_eq!(checked_answers(&three(), &each(&[("q3", &["Maybe"])])).unwrap_err().kind(), ErrorKind::Invalid, "q3 takes labels only");
        assert_eq!(checked_answers(&three(), &each(&[("q1", &["Join table"]), ("q1", &["JSON column"])])).unwrap_err().kind(), ErrorKind::Invalid, "q1 takes one pick");
    }

    #[test]
    fn an_ask_of_one_question_takes_either_answer_shape() {
        assert_eq!(flat_of(&checked_answers(&ask(false, true), &each(&[("q1", &["Join table"])])).unwrap()), ["Join table"]);
        assert_eq!(flat_of(&checked_answers(&ask(false, true), &flat(&["Join table"])).unwrap()), ["Join table"]);
        let mut old = ask(false, true);
        old.questions.clear();
        assert_eq!(flat_of(&checked_answers(&old, &flat(&["JSON column"])).unwrap()), ["JSON column"], "an ask from a daemon without questions");
    }

    #[test]
    fn the_input_of_one_question_and_of_several_both_become_questions() {
        let one: AskCreateIn =
            serde_json::from_value(json!({"question": " Which store? ", "header": "Storage", "options": [{"label": "Join table"}, {"label": "JSON column"}], "other": false})).unwrap();
        one.validate().unwrap();
        let kept: Vec<AskQuestion> = one.asked().into_iter().enumerate().map(|(n, q)| kept_question(n, q)).collect();
        assert_eq!(kept, [AskQuestion { header: Some("Storage".into()), ..question("q1", "Which store?", &["Join table", "JSON column"], false, false) }]);

        let several: AskCreateIn = serde_json::from_value(json!({"questions": [
            {"question": "Which store?", "options": [{"label": "Join table"}, {"label": "JSON column"}]},
            {"question": "Which checks?", "multi": true, "options": [{"label": "Unit"}, {"label": "Box"}]}]}))
        .unwrap();
        several.validate().unwrap();
        let kept: Vec<AskQuestion> = several.asked().into_iter().enumerate().map(|(n, q)| kept_question(n, q)).collect();
        assert_eq!(kept, [question("q1", "Which store?", &["Join table", "JSON column"], false, true), question("q2", "Which checks?", &["Unit", "Box"], true, true)]);

        let invalid = |input: serde_json::Value| serde_json::from_value::<AskCreateIn>(input).unwrap().validate().unwrap_err().message;
        assert!(invalid(json!({})).contains("give a question"));
        assert!(invalid(json!({"question": "Go?", "questions": [{"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}]}]})).contains("not both"));
        assert!(
            invalid(json!({"questions": [{"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}]}, {"question": "Sure?", "options": [{"label": "Yes"}]}]}))
                .starts_with("question 2: give 2 to")
        );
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

    fn ask_with(daemon: &crate::Daemon, question: &str, text: usize) -> Ask {
        let input = json!({"question": question, "options": [{"label": "Yes", "description": "x".repeat(text)}, {"label": "No"}], "wait": 0});
        create(&daemon.inner, None, serde_json::from_value(input).unwrap()).unwrap()
    }

    #[test]
    fn a_very_large_ask_goes_into_a_snapshot_shortened_and_still_alerts_a_hub() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let huge = ask_with(&daemon, &format!("Go? {}", "ä".repeat(1 << 19)), 1 << 19);
        let later = ask_with(&daemon, "And?", 1);
        let listed = pending(&daemon.inner.state());
        let size = serde_json::to_string(&listed).unwrap().len();
        assert!(size < MAX_SNAPSHOT_BYTES, "{size} bytes");
        assert_eq!(listed[1], serde_json::to_value(later).unwrap());

        let hub_dir = tempfile::tempdir().unwrap();
        let hub = crate::Daemon::open_for_test(hub_dir.path());
        remote_snapshot(&mut hub.inner.state(), "box", &listed);
        let rows = hub.inner.state().sessions.notifications(None, 100, true, None, Some("box")).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].body.as_deref().unwrap().starts_with("Go? "));
        assert_eq!(rows_of(&hub.inner.state(), "box")[0].1, huge.id);
    }

    #[test]
    fn a_shortened_ask_of_several_questions_keeps_their_number_in_the_alert() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let question = |text: &str| json!({"question": text.repeat(1 << 18), "options": [{"label": "Yes", "description": "x".repeat(1 << 17)}, {"label": "No"}]});
        let input = json!({"questions": [question("a"), question("b"), question("c")], "wait": 0});
        create(&daemon.inner, None, serde_json::from_value(input).unwrap()).unwrap();
        let listed = pending(&daemon.inner.state());
        assert!(serde_json::to_string(&listed).unwrap().len() < 8192);

        let hub_dir = tempfile::tempdir().unwrap();
        let hub = crate::Daemon::open_for_test(hub_dir.path());
        remote_snapshot(&mut hub.inner.state(), "box", &listed);
        let rows = hub.inner.state().sessions.notifications(None, 100, true, None, Some("box")).unwrap();
        assert_eq!(rows[0].title, "An agent asks 3 questions");
    }

    #[test]
    fn the_asks_of_a_snapshot_share_its_limit_and_the_newest_come_whole() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ids: Vec<String> = (0..10).map(|_| ask_with(&daemon, "Go?", 150 << 10).id).collect();
        let listed = pending(&daemon.inner.state());
        assert!(serde_json::to_string(&listed).unwrap().len() < MAX_SNAPSHOT_BYTES + 8192);
        assert_eq!(listed.iter().map(|ask| ask["id"].as_str().unwrap()).collect::<Vec<_>>(), ids, "oldest first");
        let whole: Vec<bool> = listed.iter().map(|ask| ask["options"].as_array().is_some_and(|options| !options.is_empty())).collect();
        assert!(!whole[0] && whole[9], "{whole:?}");
    }
}
