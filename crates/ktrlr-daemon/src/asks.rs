//! Asks: questions an agent puts to the person. Each daemon keeps the asks of its own machine's sessions in its sessions
//! database, so one that waits outlives a restart: its agent's process does too. Every change goes out as `ask.changed` on
//! the sessions topic. A pending ask raises a `needs` notification here; the hub raises its own for a linked machine's ask
//! when the event comes in (`remote_event`), so the bell of the app the person sits at shows it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_kernel::notifications::KEEP;
use ktrlr_ops::agent::asks::{
    Ask, AskActor, AskActorKind, AskAnswer, AskAnswerIn, AskAnswered, AskCancel, AskCancelIn, AskCreate, AskCreateIn, AskLink, AskList, AskListIn, AskListOut, AskQuestion, AskQuestionIn, AskReply,
    AskReplyIn, AskStatus, AskWait, AskWaitIn, AskWithdraw, AskWithdrawIn, DEFAULT_EXPIRES_S, DEFAULT_WAIT_S, bad_link, is_web_link, question_id,
};
use ktrlr_ops::agent::conversation::AgentView;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sessions::asks::{AskFilter, AskRow, Delivery};
use sessions::view::SessionAgent;
use sessions::{AgentState, LOCAL_MACHINE, NewNotification, NotificationKind, NotificationLevel, NotificationTarget, ReadWhich, Session, SessionError};

use crate::errors::store_error;
use crate::{Caller, Inner, Router, State};

/// How long a settled ask stays for `ask.wait` and `ask.list --all`: an agent that did not wait may read the answer days later.
const KEEP_SETTLED: Duration = Duration::from_secs(90 * 24 * 3600);
/// The longest the expiry thread sleeps: its wait does not count the time the computer slept.
const EXPIRY_CHECK: Duration = Duration::from_secs(60);
pub(crate) const SOURCE: &str = "ask";
/// What the asks that wait may take together. An ask past it is refused: dropping one that waits would leave its agent without an answer.
const MAX_WAITING_BYTES: usize = 4 << 20;
/// What one `ask.list` reply may hold, so that it stays under half of `ktrlr_proto::MAX_LINE`: 8 MiB less room for the reply around them.
const MAX_LIST_BYTES: usize = (8 << 20) - (64 << 10);
/// What a reply adds to an ask at most: the machine's name before its ids.
const QUALIFIED_BYTES: usize = 128;

/// Wakes every `ask.wait` and the expiry thread when any ask changes: a generation, so a waiter that read it before a change never misses it.
#[derive(Default)]
pub(crate) struct Wake {
    generation: Mutex<u64>,
    condvar: Condvar,
}

impl Wake {
    pub(crate) fn generation(&self) -> u64 {
        *crate::lock(&self.generation)
    }

    pub(crate) fn notify(&self) {
        *crate::lock(&self.generation) += 1;
        self.condvar.notify_all();
    }

    pub(crate) fn wait_past(&self, seen: u64, until: Instant) {
        let mut generation = crate::lock(&self.generation);
        while *generation == seen {
            let Some(left) = until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) else { return };
            generation = self.condvar.wait_timeout(generation, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

#[derive(Default)]
pub(crate) struct Asks {
    pub(crate) wake: Arc<Wake>,
    /// By ask: the answers that went to a process of an agent between its turns, which may wake the agent (`late_answers`).
    pub(crate) taken: HashMap<String, crate::late_answers::TakenBetweenTurns>,
}

fn bytes_of(ask: &Ask) -> usize {
    json_of(ask).len() + QUALIFIED_BYTES
}

fn json_of(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("an ask is JSON")
}

fn read_json<T: DeserializeOwned>(id: &str, text: &str) -> Result<T, RpcError> {
    serde_json::from_str(text).map_err(|e| RpcError::new(ErrorKind::Internal, format!("ask {id} is stored as bad JSON: {e}")))
}

/// The fields of an ask that have no column of their own.
#[derive(Serialize, Deserialize)]
struct Details {
    session_name: Option<String>,
    body: Option<String>,
    links: Vec<AskLink>,
    outlives_session: bool,
    #[serde(default)]
    answer_follows: bool,
}

fn row_of(ask: &Ask) -> AskRow {
    AskRow {
        id: ask.id.clone(),
        machine: ask.machine.clone(),
        session: ask.session.clone(),
        agent: ask.agent.clone(),
        terminal: ask.terminal.clone(),
        questions: json_of(&ask.questions),
        status: ask.status.as_str().to_owned(),
        answers: json_of(&ask.answers),
        settled_by: ask.settled_by.as_ref().map(json_of),
        note: ask.note.clone(),
        created_at: ask.created_at,
        expires_at: ask.expires_at,
        settled_at: ask.settled_at,
        details: json_of(&Details {
            session_name: ask.session_name.clone(),
            body: ask.body.clone(),
            links: ask.links.clone(),
            outlives_session: ask.outlives_session,
            answer_follows: ask.answer_follows,
        }),
        nonblocking: ask.nonblocking,
        delivery: crate::late_answers::is_owed(ask).then_some(Delivery::Owed),
    }
}

fn ask_of(row: AskRow) -> Result<Ask, RpcError> {
    let Details { session_name, body, links, outlives_session, answer_follows } = read_json(&row.id, &row.details)?;
    Ok(Ask {
        session_name,
        body,
        links,
        outlives_session,
        status: read_json(&row.id, &json_of(&row.status))?,
        questions: read_json(&row.id, &row.questions)?,
        answers: read_json(&row.id, &row.answers)?,
        settled_by: row.settled_by.as_deref().map(|by| read_json(&row.id, by)).transpose()?,
        id: row.id,
        machine: row.machine,
        session: row.session,
        agent: row.agent,
        terminal: row.terminal,
        note: row.note,
        created_at: row.created_at,
        expires_at: row.expires_at,
        settled_at: row.settled_at,
        nonblocking: row.nonblocking,
        answer_follows,
    })
}

fn load(state: &State, id: &str) -> Result<Ask, RpcError> {
    state.sessions.ask(id).map_err(store_error)?.map(ask_of).transpose()?.ok_or_else(|| not_found(id))
}

/// The ask as `ask.list` answers it, for the card that points at it. None when it is gone or this build cannot read it.
pub(crate) fn as_json(state: &State, id: &str) -> Option<Value> {
    load(state, id).ok().map(|ask| serde_json::to_value(ask).expect("an ask is JSON"))
}

/// Oldest first. A row this build cannot read is left out, so it does not hide the others.
fn stored(state: &State, filter: AskFilter<'_>) -> Result<Vec<Ask>, RpcError> {
    let rows = state.sessions.asks(filter).map_err(store_error)?;
    let read = |row| ask_of(row).map_err(|e| tracing::warn!(error = %e.message, "cannot read an ask")).ok();
    Ok(rows.into_iter().filter_map(read).collect())
}

/// The asks whose agent is still to get the answer it did not wait for, the first that settled first.
pub(crate) fn undelivered(state: &State) -> Vec<(Ask, Delivery)> {
    let rows = state.sessions.undelivered_asks().unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the answers that wait for their agents");
        Vec::new()
    });
    let read = |row: AskRow| {
        let delivery = row.delivery?;
        ask_of(row).map_err(|e| tracing::warn!(error = %e.message, "cannot read an ask")).ok().map(|ask| (ask, delivery))
    };
    rows.into_iter().filter_map(read).collect()
}

fn before(now: Timestamp, age: Duration) -> Timestamp {
    Timestamp(now.0.saturating_sub(i64::try_from(age.as_nanos()).unwrap_or(i64::MAX)))
}

fn after(now: Timestamp, wait: Duration) -> Timestamp {
    Timestamp(now.0.saturating_add(i64::try_from(wait.as_nanos()).unwrap_or(i64::MAX)))
}

fn prune(state: &mut State, now: Timestamp) {
    match state.sessions.prune_asks(before(now, KEEP_SETTLED)) {
        Ok(pruned) => pruned.iter().for_each(|ask| crate::inbox::drop_question_card(state, ask)),
        Err(error) => tracing::warn!(%error, "cannot drop old asks"),
    }
}

/// Whether an ask of `bytes` more may wait.
fn check_room(state: &State, bytes: usize) -> Result<(), RpcError> {
    let waiting = stored(state, AskFilter { pending: true, ..AskFilter::default() })?;
    let held: usize = waiting.iter().map(bytes_of).sum();
    if held + bytes <= MAX_WAITING_BYTES {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Conflict, format!("no room for this ask: {} asks wait already, and together they may take {} MiB", waiting.len(), MAX_WAITING_BYTES >> 20))
        .hint("the person has to answer some first: ask again later, or put the question in your message. Asks of other agents are not yours to cancel"))
}

/// An ask's id as this daemon keeps it: a hub forwards `local/<id>`.
pub(crate) fn own_id(id: &str) -> &str {
    id.strip_prefix(&format!("{LOCAL_MACHINE}/")).unwrap_or(id)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no ask {id}")).hint("an ask is kept 90 days after it settles")
}

fn publish(state: &mut State, ask: &Ask) {
    state.hub.publish(Topic::Sessions, "ask.changed", serde_json::to_value(ask).expect("an ask is JSON"));
}

/// The longest question in a title, in characters.
const MAX_TITLE: usize = 80;

/// `text` on one line, cut to `MAX_TITLE`.
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TITLE) {
        Some(_) => format!("{}…", line.chars().take(MAX_TITLE - 1).collect::<String>().trim_end()),
        None => line,
    }
}

fn raise(state: &mut State, machine: &str, ask: &Ask, asker: &str) {
    let Some(first) = ask.questions.first() else { return };
    let title = match ask.questions.len() {
        1 => format!("{asker} asks: {}", first.header.clone().unwrap_or_else(|| one_line(&first.question))),
        several => format!("{asker} asks {several} questions"),
    };
    let target = NotificationTarget { agent: ask.agent.clone().filter(|_| ask.session.is_some()), ..ask.session.clone().map(NotificationTarget::session).unwrap_or_default() };
    let mut new = NewNotification::raised(machine, NotificationKind::Agent, NotificationLevel::Needs, title, Some(first.question.clone()), Some(SOURCE.to_owned()), target);
    new.wait = Some(ask.id.clone());
    if let Err(e) = crate::notifications::append(state, &new) {
        tracing::warn!(ask = %ask.id, error = %e.message, "cannot raise the notification of an ask");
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

/// Catches up on what ended while no daemon ran: asks that expired, asks whose agent no longer waits, and the unread rows of asks
/// that wait no more. An end found later comes through `session_ended` and `agent_closed`.
pub(crate) fn at_start(state: &mut State) {
    let now = Timestamp::now();
    prune(state, now);
    expire_due(state, now);
    for ask in waiting(state) {
        if let Some(note) = gone(state, &ask) {
            cancel_ended(state, &ask.id, note, now);
        }
    }
    let waiting: HashSet<String> = waiting(state).into_iter().map(|ask| ask.id).collect();
    let lost: Vec<i64> = rows_of(state, LOCAL_MACHINE).into_iter().filter(|(_, id, unread)| *unread && !waiting.contains(id)).map(|(row, ..)| row).collect();
    mark_read(state, &lost);
}

pub(crate) fn waiting(state: &State) -> Vec<Ask> {
    stored(state, AskFilter { pending: true, ..AskFilter::default() }).unwrap_or_else(|error| {
        tracing::warn!(error = %error.message, "cannot read the asks that wait");
        Vec::new()
    })
}

/// Why nobody waits on the ask any more, going by the stored session and agent.
fn gone(state: &State, ask: &Ask) -> Option<&'static str> {
    let session = ask.session.as_deref().filter(|_| !ask.outlives_session)?;
    match state.sessions.get(session) {
        Err(SessionError::NotFound(_)) => return Some(SESSION_STOPPED),
        // A start brings the agent back, and its late answer with it.
        Ok(session) if ask.nonblocking && session.state == sessions::State::Stopped => {}
        Ok(session) if !matches!(session.state, sessions::State::Active | sessions::State::Creating) => return Some(SESSION_STOPPED),
        _ => {}
    }
    let closed = ask.agent.as_deref().is_some_and(|name| state.sessions.agent(session, name).is_ok_and(|agent| agent.state == AgentState::Closed));
    closed.then_some(AGENT_CLOSED)
}

/// What the waiting asks may take of a snapshot, which carries sessions, runs and more in the same line. A line over the protocol's limit ends the link.
const MAX_SNAPSHOT_BYTES: usize = 1 << 20;

/// What a hub needs to alert for an ask: who asks, how the question starts and how many there are. The person reads and answers the whole one from `ask.list`.
fn shortened(ask: &Ask) -> Ask {
    let start = |text: &str| text.chars().take(200).collect::<String>();
    let header = |text: &Option<String>| text.as_deref().map(start);
    let questions = ask.questions.iter().map(|q| AskQuestion { id: q.id.clone(), question: start(&q.question), header: header(&q.header), options: Vec::new(), multi: q.multi, other: q.other });
    Ask { questions: questions.collect(), body: None, links: Vec::new(), ..ask.clone() }
}

/// This machine's asks that still wait, oldest first, for a hub that did not hear of them. The newest go in first. One that no longer fits
/// goes in short (`shortened`), since a hub takes an ask that is not listed for ended.
pub(crate) fn pending(state: &State) -> Vec<Value> {
    let mut asks = waiting(state);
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
    let mut rows: Vec<Value> = asks.iter().map(listed).collect();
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

/// Whether a path is absolute is this machine's to say: the call was checked where it was made.
fn kept_links(links: Vec<AskLink>) -> Result<Vec<AskLink>, RpcError> {
    links
        .into_iter()
        .map(|link| {
            let url = link.url.trim().to_owned();
            if !is_web_link(&url) && !std::path::Path::new(&url).is_absolute() {
                return Err(bad_link(&url));
            }
            Ok(AskLink { url, title: trimmed(link.title.as_deref()) })
        })
        .collect()
}

fn trimmed(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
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

/// Whether the ask is stored under the agent that puts it, so that the late answer reaches who asked. An agent that asks about another
/// session, or for another agent, is not that one, and neither is a person's shell that names no agent.
fn is_from_its_agent(caller: Option<&Caller>, session: &Session, agent: &SessionAgent, given: Option<&str>) -> bool {
    match caller.and_then(|c| c.agent.as_deref().map(|name| (c, name))) {
        Some((caller, name)) => caller.foreign_machine.is_none() && caller.id == session.id && name == agent.name,
        None => given.is_some_and(|given| !given.trim().is_empty()),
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
    if questions.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "give a question"));
    }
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
    let nonblocking = wait == Some(0.0);
    let answer_follows = session.as_ref().zip(agent.as_ref()).is_some_and(|(session, agent)| is_from_its_agent(caller, session, agent, input.agent.as_deref()));
    // Another session's ask can't come from this caller's terminal: that terminal is in the caller's own session.
    let terminal = session.as_ref().and_then(|session| asking_terminal(inner, caller, session, agent.as_ref(), &input));
    if input.outlives_session && session.is_none() {
        return Err(RpcError::new(ErrorKind::Invalid, "an ask that outlives its session needs one").hint("give the session too"));
    }
    let links = kept_links(input.links)?;
    let id = {
        let mut state = inner.state();
        let session_name = session.as_ref().map(|s| s.name.clone());
        let asker = session_name.clone().unwrap_or_else(|| "An agent".to_owned());
        let now = Timestamp::now();
        let expires = input.expires.or_else(|| session.is_none().then_some(DEFAULT_EXPIRES_S));
        let ask = Ask {
            id: ktrlr_kernel::random_id("ask-"),
            machine: LOCAL_MACHINE.to_owned(),
            session: session.map(|s| s.id),
            agent: agent.map(|a| a.name),
            terminal,
            questions,
            status: AskStatus::Pending,
            answers: Vec::new(),
            settled_by: None,
            note: None,
            created_at: now,
            expires_at: expires.map(|seconds| after(now, Duration::from_secs(seconds))),
            settled_at: None,
            session_name,
            body: input.body.filter(|body| !body.trim().is_empty()),
            links,
            outlives_session: input.outlives_session,
            nonblocking,
            answer_follows,
        };
        prune(&mut state, now);
        check_room(&state, bytes_of(&ask))?;
        state.sessions.put_ask(&row_of(&ask)).map_err(store_error)?;
        raise(&mut state, LOCAL_MACHINE, &ask, &asker);
        publish(&mut state, &ask);
        if let (Some(session), Some(first)) = (&ask.session, ask.questions.first()) {
            crate::inbox::add_question_card(&mut state, &ask.id, session, &first.question);
        }
        state.asks.wake.notify();
        ask.id
    };
    wait_for(inner, &id, wait)
}

fn wait(inner: &Arc<Inner>, caller: Option<&Caller>, input: AskWaitIn) -> Result<Ask, RpcError> {
    let id = own_id(&input.id);
    let only_reads = input.wait == Some(0.0);
    if !only_reads {
        note_waiting(inner, caller, id)?;
    }
    wait_for(inner, id, input.wait)
}

/// An ask made with `wait` 0 blocks from the first wait of the agent that asked on. It never turns back: nobody can tell the pause between
/// two waits from the end of the last one, and a card that folds in between moves under the person's hands. `answer_follows` brings the
/// answer to an agent that stopped waiting, whatever this says.
fn note_waiting(inner: &Arc<Inner>, caller: Option<&Caller>, id: &str) -> Result<(), RpcError> {
    let Some(caller) = caller.filter(|caller| caller.foreign_machine.is_none() && caller.agent.is_some()) else { return Ok(()) };
    let mut state = inner.state();
    let ask = load(&state, id)?;
    let is_its_own = ask.session.as_ref() == Some(&caller.id) && ask.agent == caller.agent;
    if is_its_own && state.sessions.block_on_ask(id).map_err(store_error)? {
        publish(&mut state, &Ask { nonblocking: false, ..ask });
    }
    Ok(())
}

/// The ask once it settles, or as it stands after `wait` seconds.
fn wait_for(inner: &Arc<Inner>, id: &str, wait: Option<f64>) -> Result<Ask, RpcError> {
    let until = Instant::now() + Duration::from_secs_f64(wait.unwrap_or(DEFAULT_WAIT_S).max(0.0));
    let wake = Arc::clone(&inner.state().asks.wake);
    loop {
        // The generation before the ask: a change made after this read makes `wait_past` return at once.
        let seen = wake.generation();
        let ask = load(&inner.state(), id)?;
        if ask.status != AskStatus::Pending || Instant::now() >= until {
            return Ok(ask);
        }
        crate::server::waiting(|| wake.wait_past(seen, until));
    }
}

fn is_due(ask: &Ask, now: Timestamp) -> bool {
    ask.status == AskStatus::Pending && ask.expires_at.is_some_and(|at| at.0 <= now.0)
}

/// Settles a pending ask. The first end stays, and an ask past its time ends as expired, whatever the call wanted to do with it.
fn settle(state: &mut State, id: &str, now: Timestamp, change: impl FnOnce(&mut Ask) -> Result<(), RpcError>) -> Result<Ask, RpcError> {
    let mut ask = load(state, id)?;
    if is_due(&ask, now) {
        ask.status = AskStatus::Expired;
        let expired = end(state, ask, now)?;
        return Err(already(&expired));
    }
    if ask.status != AskStatus::Pending {
        return Err(already(&ask));
    }
    change(&mut ask)?;
    end(state, ask, now)
}

/// Stores how an ask ended and tells everyone who waits on it: the only way an ask ends.
fn end(state: &mut State, mut ask: Ask, now: Timestamp) -> Result<Ask, RpcError> {
    ask.settled_at = Some(now);
    if !state.sessions.settle_ask(&row_of(&ask)).map_err(store_error)? {
        return Err(already(&load(state, &ask.id)?));
    }
    let rows: Vec<i64> = rows_of(state, LOCAL_MACHINE).into_iter().filter(|(_, id, unread)| *unread && *id == ask.id).map(|(row, ..)| row).collect();
    mark_read(state, &rows);
    publish(state, &ask);
    crate::inbox::settle_question(state, &ask.id, &wire_status(ask.status));
    if let (true, Some(session), Some(agent)) = (crate::late_answers::is_owed(&ask), &ask.session, &ask.agent) {
        crate::conversation::late_answer_came(state, session, agent);
    }
    state.asks.wake.notify();
    Ok(ask)
}

fn wire_status(status: AskStatus) -> String {
    serde_json::to_value(status).ok().and_then(|word| word.as_str().map(str::to_owned)).unwrap_or_default()
}

fn already(ask: &Ask) -> RpcError {
    let by = ask.settled_by.as_ref().and_then(who).map(|who| format!(", by {who}")).unwrap_or_default();
    RpcError::new(ErrorKind::Conflict, format!("ask {} is {} already{by}", ask.id, ask.status.as_str()))
}

/// Who `actor` is in words, or None when nothing is known of them.
fn who(actor: &AskActor) -> Option<String> {
    let on = actor.device.as_ref().map(|device| format!(" on {device}")).unwrap_or_default();
    match (actor.kind, &actor.name) {
        (AskActorKind::Person, _) => Some(format!("a person{on}")),
        (AskActorKind::Agent, Some(name)) => Some(format!("agent {name}{on}")),
        (AskActorKind::Agent, None) => Some(format!("an agent{on}")),
        (AskActorKind::Unknown, Some(name)) => Some(format!("{name}{on}")),
        (AskActorKind::Unknown, None) => actor.device.as_ref().map(|device| format!("someone on {device}")),
    }
}

/// Ends every waiting ask whose time has passed by `now`.
pub(crate) fn expire_due(state: &mut State, now: Timestamp) {
    let due = state.sessions.due_asks(now).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the asks that expire");
        Vec::new()
    });
    for id in due {
        let expired = load(state, &id).and_then(|mut ask| {
            ask.status = AskStatus::Expired;
            end(state, ask, now)
        });
        if let Err(e) = expired {
            tracing::warn!(ask = %id, error = %e.message, "cannot expire an ask");
        }
    }
}

/// Runs the thread that expires asks: it sleeps until the next one is due or an ask changes, and ends when the daemon stops.
pub(crate) fn start(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let wake = Arc::clone(&inner.asks_wake);
    let spawned = std::thread::Builder::new().name("ask-expiry".into()).spawn(move || {
        loop {
            let seen = wake.generation();
            let next = {
                let Some(inner) = reach.upgrade() else { return };
                if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let mut state = inner.state();
                expire_due(&mut state, Timestamp::now());
                state.sessions.next_ask_expiry().unwrap_or_else(|error| {
                    tracing::warn!(%error, "cannot read when the next ask expires");
                    None
                })
            };
            let left = next.map_or(EXPIRY_CHECK, |at| Duration::from_nanos(u64::try_from(at.0.saturating_sub(Timestamp::now().0)).unwrap_or(0)));
            // A due ask that could not be ended must not spin the thread.
            wake.wait_past(seen, Instant::now() + left.clamp(Duration::from_millis(100), EXPIRY_CHECK));
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("asks will not expire on their own: {e}");
    }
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
    let questions = &ask.questions;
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
        .iter()
        .zip(given)
        .map(|(question, answer)| {
            let place = if ask.questions.len() > 1 { format!("question {} of ask {}", question.id, ask.id) } else { format!("ask {}", ask.id) };
            let (picked, typed) = checked_answer(&place, question, &answer)?;
            Ok(AskAnswered { id: question.id.clone(), question: question.question.clone(), header: question.header.clone(), picked, other: Some(typed.join("\n")).filter(|t| !t.is_empty()) })
        })
        .collect()
}

fn answer(inner: &Arc<Inner>, input: AskAnswerIn) -> Result<Ask, RpcError> {
    let id = own_id(&input.id).to_owned();
    let mut state = inner.state();
    settle(&mut state, &id, Timestamp::now(), |ask| {
        ask.answers = checked_answers(ask, &input)?;
        ask.status = AskStatus::Answered;
        ask.note = trimmed(input.note.as_deref());
        ask.settled_by = input.by.clone();
        Ok(())
    })
}

fn reply(inner: &Arc<Inner>, input: AskReplyIn) -> Result<Ask, RpcError> {
    let mut state = inner.state();
    settle(&mut state, own_id(&input.id), Timestamp::now(), |ask| {
        ask.status = AskStatus::Replied;
        ask.note = trimmed(Some(&input.text));
        ask.settled_by = input.by.clone();
        Ok(())
    })
}

fn cancel(inner: &Arc<Inner>, input: AskCancelIn) -> Result<Ask, RpcError> {
    let mut state = inner.state();
    settle(&mut state, own_id(&input.id), Timestamp::now(), |ask| {
        ask.status = AskStatus::Cancelled;
        ask.note = trimmed(input.note.as_deref()).or_else(|| Some("skipped".to_owned()));
        ask.settled_by = input.by.clone();
        Ok(())
    })
}

fn withdraw(inner: &Arc<Inner>, input: AskWithdrawIn) -> Result<Ask, RpcError> {
    let mut state = inner.state();
    settle(&mut state, own_id(&input.id), Timestamp::now(), |ask| {
        ask.status = AskStatus::Withdrawn;
        ask.note = trimmed(input.note.as_deref());
        ask.settled_by = input.by.clone();
        Ok(())
    })
}

fn list(inner: &Arc<Inner>, input: AskListIn) -> Result<AskListOut, RpcError> {
    let mut state = inner.state();
    prune(&mut state, Timestamp::now());
    let filter = AskFilter { pending: !input.all, session: input.session.as_deref().map(own_id), agent: input.agent.as_deref().map(str::trim) };
    let mut asks = stored(&state, filter)?;
    drop_oldest_settled(&mut asks, |ask| ask.settled_at.map(|at| at.0), bytes_of);
    Ok(AskListOut { asks })
}

/// Keeps a reply under the line limit. The waiting ones always fit (`MAX_WAITING_BYTES`).
fn drop_oldest_settled<T>(rows: &mut Vec<T>, settled_at: impl Fn(&T) -> Option<i64>, bytes: impl Fn(&T) -> usize) {
    let sizes: Vec<usize> = rows.iter().map(bytes).collect();
    let mut held: usize = sizes.iter().sum();
    if held <= MAX_LIST_BYTES {
        return;
    }
    let mut settled: Vec<(i64, usize)> = rows.iter().enumerate().filter_map(|(n, row)| Some((settled_at(row)?, n))).collect();
    settled.sort_unstable();
    let mut dropped = HashSet::new();
    for (_, n) in settled {
        if held <= MAX_LIST_BYTES {
            break;
        }
        held -= sizes[n];
        dropped.insert(n);
    }
    let mut n = 0;
    rows.retain(|_| {
        n += 1;
        !dropped.contains(&(n - 1))
    });
}

/// The same limit for the list a hub joins from several machines, which each kept to it on their own.
pub(crate) fn fit_merged_list(rows: &mut Vec<Value>) {
    let settled_at = |row: &Value| Timestamp::deserialize(&row["settled_at"]).ok().map(|at| at.0);
    drop_oldest_settled(rows, settled_at, |row| row.to_string().len());
}

const SESSION_STOPPED: &str = "the session stopped";
const AGENT_CLOSED: &str = "the agent closed";
/// Cancels the pending asks of a session that went away: no agent waits on them any more. One that outlives its session stays.
pub(crate) fn session_ended(inner: &Inner, session: &str) {
    cancel_pending(inner, AskFilter { session: Some(session), ..AskFilter::default() }, SESSION_STOPPED, |_| true);
}

/// As `session_ended`, for a session that a start brings back with its agents. An ask nobody waited on can still be answered: its agent
/// gets the answer then.
pub(crate) fn session_stopped(inner: &Inner, session: &str) {
    cancel_pending(inner, AskFilter { session: Some(session), ..AskFilter::default() }, SESSION_STOPPED, |ask| !ask.nonblocking);
}

/// Cancels the pending asks of one agent that closed. The other agents of its session wait on theirs still.
pub(crate) fn agent_closed(inner: &Inner, session: &str, agent: &str) {
    cancel_pending(inner, AskFilter { session: Some(session), agent: Some(agent), ..AskFilter::default() }, AGENT_CLOSED, |_| true);
}

fn cancel_pending(inner: &Inner, filter: AskFilter<'_>, note: &str, ends: impl Fn(&Ask) -> bool) {
    let mut state = inner.state();
    let found = stored(&state, AskFilter { pending: true, ..filter }).unwrap_or_else(|error| {
        tracing::warn!(error = %error.message, "cannot read the asks to cancel");
        Vec::new()
    });
    for ask in found.into_iter().filter(|ask| !ask.outlives_session && ends(ask)) {
        cancel_ended(&mut state, &ask.id, note, Timestamp::now());
    }
}

fn cancel_ended(state: &mut State, id: &str, note: &str, now: Timestamp) {
    let cancelled = settle(state, id, now, |ask| {
        ask.status = AskStatus::Cancelled;
        ask.note = Some(note.to_owned());
        Ok(())
    });
    if let Err(e) = cancelled
        && e.kind() != ErrorKind::Conflict
    {
        tracing::warn!(ask = %id, error = %e.message, "cannot cancel an ask");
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
        AskStatus::Answered | AskStatus::Replied | AskStatus::Cancelled | AskStatus::Expired | AskStatus::Withdrawn => raised.remove(&ask.id),
    };
    match ask.status {
        AskStatus::Pending if row.is_none() && !known => {
            let asker = ask.session_name.clone().unwrap_or_else(|| "An agent".to_owned());
            raise(state, machine, &ask, &asker);
        }
        AskStatus::Pending => {}
        AskStatus::Answered | AskStatus::Replied | AskStatus::Cancelled | AskStatus::Expired | AskStatus::Withdrawn => mark_read(state, row.as_slice()),
    }
}

pub fn ask_handlers(router: &mut Router) {
    router.bind_free::<AskCreate>(create);
    router.bind_free::<AskWait>(wait);
    router.bind_free::<AskAnswer>(|inner, _, input| answer(inner, input));
    router.bind_free::<AskReply>(|inner, _, input| reply(inner, input));
    router.bind_free::<AskCancel>(|inner, _, input| cancel(inner, input));
    router.bind_free::<AskWithdraw>(|inner, _, input| withdraw(inner, input));
    router.bind_free::<AskList>(|inner, _, input| list(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::Validate;
    use ktrlr_ops::agent::asks::{AskAnswerTo, AskOption, MAX_TEXT};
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
        AskQuestion {
            id: id.into(),
            question: text.into(),
            header: None,
            options: labels.iter().map(|label| AskOption { label: (*label).into(), description: None, recommended: false }).collect(),
            multi,
            other,
        }
    }

    fn ask_with_questions(questions: Vec<AskQuestion>) -> Ask {
        Ask {
            id: "ask-1".into(),
            machine: "local".into(),
            session: None,
            agent: None,
            terminal: None,
            questions,
            status: AskStatus::Pending,
            answers: Vec::new(),
            settled_by: None,
            note: None,
            created_at: Timestamp(0),
            expires_at: None,
            settled_at: None,
            session_name: None,
            body: None,
            links: Vec::new(),
            outlives_session: false,
            nonblocking: false,
            answer_follows: false,
        }
    }

    fn ask(multi: bool, other: bool) -> Ask {
        ask_with_questions(vec![question("q1", "Which store?", &["Join table", "JSON column"], multi, other)])
    }

    fn three() -> Ask {
        ask_with_questions(vec![
            question("q1", "Which store?", &["Join table", "JSON column"], false, true),
            question("q2", "Which checks?", &["Unit", "Box", "iOS"], true, true),
            question("q3", "Ship today?", &["Yes", "No"], false, false),
        ])
    }

    fn flat(answer: &[&str]) -> AskAnswerIn {
        AskAnswerIn { id: "ask-1".into(), answer: answer.iter().map(|a| (*a).to_owned()).collect(), answers: Vec::new(), note: None, by: None }
    }

    fn each(answers: &[(&str, &[&str])]) -> AskAnswerIn {
        AskAnswerIn {
            id: "ask-1".into(),
            answer: Vec::new(),
            answers: answers.iter().map(|(id, answer)| AskAnswerTo { id: (*id).into(), answer: answer.iter().map(|a| (*a).to_owned()).collect() }).collect(),
            note: None,
            by: None,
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

    fn put(daemon: &crate::Daemon, extra: serde_json::Value) -> Ask {
        let mut input = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}], "wait": 0});
        input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        create(&daemon.inner, None, serde_json::from_value(input).unwrap()).unwrap()
    }

    fn status_of(daemon: &crate::Daemon, id: &str) -> AskStatus {
        load(&daemon.inner.state(), id).unwrap().status
    }

    fn yes(id: &str) -> AskAnswerIn {
        AskAnswerIn { id: id.into(), answer: vec!["Yes".into()], answers: Vec::new(), note: None, by: None }
    }

    #[test]
    fn an_ask_expires_at_its_time_and_an_answer_that_comes_later_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({"expires": 60}));
        let due = ask.expires_at.unwrap();
        assert_eq!(due, after(ask.created_at, Duration::from_secs(60)));
        expire_due(&mut daemon.inner.state(), Timestamp(due.0 - 1));
        assert_eq!(status_of(&daemon, &ask.id), AskStatus::Pending);
        let late = settle(&mut daemon.inner.state(), &ask.id, due, |_| panic!("an ask past its time takes no answer")).unwrap_err();
        assert_eq!((late.kind(), late.message.contains("expired")), (ErrorKind::Conflict, true), "{}", late.message);
        let ended = load(&daemon.inner.state(), &ask.id).unwrap();
        assert_eq!((ended.status, ended.answers.len(), ended.settled_by), (AskStatus::Expired, 0, None));
        assert_eq!(answer(&daemon.inner, yes(&ask.id)).unwrap_err().kind(), ErrorKind::Conflict);
    }

    #[test]
    fn only_an_ask_with_no_session_expires_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({}));
        assert_eq!(ask.expires_at, Some(after(ask.created_at, Duration::from_secs(DEFAULT_EXPIRES_S))));
    }

    #[test]
    fn a_conflict_names_who_settled_the_ask_first() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({}));
        let by = AskActor { kind: AskActorKind::Person, name: None, device: Some("demo-phone".into()) };
        answer(&daemon.inner, AskAnswerIn { by: Some(by.clone()), ..yes(&ask.id) }).unwrap();
        let second = withdraw(&daemon.inner, AskWithdrawIn { id: ask.id.clone(), note: None, by: None }).unwrap_err();
        assert_eq!(second.message, format!("ask {} is answered already, by a person on demo-phone", ask.id));
        assert_eq!(load(&daemon.inner.state(), &ask.id).unwrap().settled_by, Some(by));
    }

    #[test]
    fn a_withdrawn_ask_keeps_its_note_and_takes_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({}));
        let ended = withdraw(&daemon.inner, AskWithdrawIn { id: format!("local/{}", ask.id), note: Some("shipped already".into()), by: None }).unwrap();
        assert_eq!((ended.status, ended.note.as_deref()), (AskStatus::Withdrawn, Some("shipped already")));
        assert!(answer(&daemon.inner, yes(&ask.id)).is_err());
        let listed = list(&daemon.inner, AskListIn { all: true, ..AskListIn::default() }).unwrap();
        assert_eq!(listed.asks, [ended]);
        assert!(list(&daemon.inner, AskListIn::default()).unwrap().asks.is_empty());
    }

    fn settled(daemon: &crate::Daemon, id: &str) -> (AskStatus, Option<String>) {
        let ask = load(&daemon.inner.state(), id).unwrap();
        (ask.status, ask.note)
    }

    #[test]
    fn a_reply_ends_an_ask_with_the_words_and_no_answer_and_the_first_end_stays() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({}));
        let by = AskActor { kind: AskActorKind::Person, name: None, device: None };
        let ended = reply(&daemon.inner, AskReplyIn { id: format!("local/{}", ask.id), text: " Which branch? ".into(), by: Some(by.clone()) }).unwrap();
        assert_eq!((ended.status, ended.note.as_deref(), ended.answers.len(), ended.settled_by.clone()), (AskStatus::Replied, Some("Which branch?"), 0, Some(by)));
        let second = answer(&daemon.inner, yes(&ask.id)).unwrap_err();
        assert_eq!((second.kind(), second.message.contains("is replied already")), (ErrorKind::Conflict, true), "{}", second.message);
        assert_eq!(wait_for(&daemon.inner, &ask.id, Some(0.0)).unwrap(), ended);
    }

    #[test]
    fn a_note_goes_with_an_answer_and_with_a_skip() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let [answered, skipped, bare] = [(); 3].map(|()| put(&daemon, json!({})).id);
        answer(&daemon.inner, AskAnswerIn { note: Some("after lunch".into()), ..yes(&answered) }).unwrap();
        cancel(&daemon.inner, AskCancelIn { id: skipped.clone(), note: Some("not now".into()), by: None }).unwrap();
        cancel(&daemon.inner, AskCancelIn { id: bare.clone(), note: Some("  ".into()), by: None }).unwrap();
        assert_eq!(settled(&daemon, &answered), (AskStatus::Answered, Some("after lunch".into())));
        assert_eq!(settled(&daemon, &skipped), (AskStatus::Cancelled, Some("not now".into())));
        assert_eq!(settled(&daemon, &bare), (AskStatus::Cancelled, Some("skipped".into())));
        let long = "ä".repeat(MAX_TEXT / 2 + 1);
        assert!(AskAnswerIn { note: Some(long.clone()), ..yes(&answered) }.validate().is_err());
        assert!(AskCancelIn { id: skipped.clone(), note: Some(long.clone()), by: None }.validate().is_err());
        assert!(AskWithdrawIn { id: skipped.clone(), note: Some(long.clone()), by: None }.validate().is_err());
        assert!(AskReplyIn { id: skipped.clone(), text: long, by: None }.validate().is_err());
        assert!(AskReplyIn { id: skipped, text: " \n".into(), by: None }.validate().is_err());
    }

    #[test]
    fn a_pick_one_question_takes_one_recommendation_and_it_names_an_option() {
        let checked = |input: serde_json::Value| serde_json::from_value::<AskCreateIn>(input).unwrap().validate().map_err(|e| e.message);
        let base = |extra: serde_json::Value| {
            let mut input = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}]});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            input
        };
        assert_eq!(checked(base(json!({"recommend": ["Yes"]}))), Ok(()));
        assert_eq!(checked(base(json!({"recommend": ["Yes", "No"], "multi": true}))), Ok(()));
        assert!(checked(base(json!({"recommend": ["Maybe"]}))).unwrap_err().contains("no option \"Maybe\""));
        assert!(checked(base(json!({"recommend": ["Yes", "No"]}))).unwrap_err().contains("only one option"));
        let both = json!({"questions": [{"question": "Go?", "options": [{"label": "Yes", "recommended": true}, {"label": "No", "recommended": true}]}]});
        assert!(checked(both).unwrap_err().starts_with("question 1: only one option"));
        assert!(checked(json!({"recommend": ["Yes"], "questions": [{"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}]}]})).unwrap_err().contains("not both"));

        let asked: AskCreateIn = serde_json::from_value(base(json!({"recommend": [" No "]}))).unwrap();
        assert_eq!(asked.asked()[0].options.iter().map(|o| o.recommended).collect::<Vec<_>>(), [false, true]);
        assert_eq!(serde_json::to_value(&asked.asked()[0].options[0]).unwrap(), json!({"label": "Yes"}), "an option that is not recommended does not say so");
    }

    #[test]
    fn a_link_is_a_web_address_or_an_absolute_path_and_at_most_eight_go_with_an_ask() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let file = dir.path().join("plan.md").to_string_lossy().into_owned();
        let kept = put(&daemon, json!({"body": "**Read** this", "links": [{"url": " https://example.com/a ", "title": " "}, {"url": file, "title": "Plan"}]}));
        assert_eq!(kept.links, [AskLink { url: "https://example.com/a".into(), title: None }, AskLink { url: file, title: Some("Plan".into()) }]);
        assert_eq!(load(&daemon.inner.state(), &kept.id).unwrap(), kept, "body and links are stored");

        let checked = |links: serde_json::Value| {
            let input = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}], "links": links});
            serde_json::from_value::<AskCreateIn>(input).unwrap().validate()
        };
        for url in ["notes.md", "./notes.md", "~/notes.md", "file:///etc/hosts", "javascript:alert(1)", "ftp://example.com", "https://", "", "/a\nb"] {
            let refused = checked(json!([{"url": url}])).unwrap_err();
            assert!(refused.data.hint.contains("http or https"), "{url:?}: {}", refused.message);
        }
        let many: Vec<serde_json::Value> = (0..9).map(|n| json!({"url": format!("https://example.com/{n}")})).collect();
        assert!(checked(json!(many)).is_err());
        assert!(checked(json!(many[..8])).is_ok());
        let long_body = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}], "body": "x".repeat(MAX_TEXT + 1)});
        assert!(serde_json::from_value::<AskCreateIn>(long_body).unwrap().validate().is_err());
    }

    #[test]
    fn only_an_ask_of_a_session_can_outlive_it() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let input = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}], "outlives_session": true, "wait": 0});
        let refused = create(&daemon.inner, None, serde_json::from_value(input).unwrap()).unwrap_err();
        assert_eq!(refused.message, "an ask that outlives its session needs one");
    }

    #[test]
    fn a_settled_ask_is_kept_for_ninety_days() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ask = put(&daemon, json!({}));
        let at = answer(&daemon.inner, yes(&ask.id)).unwrap().settled_at.unwrap();
        let day = Duration::from_secs(24 * 3600);
        {
            let mut state = daemon.inner.state();
            let store = &mut state.inbox.store;
            let inbox = store.ensure_session_inbox("s-1", "s", 1).unwrap().id;
            let card = ::inbox::Observation {
                key_kind: ::inbox::QUESTION.into(),
                key_scope: inbox.clone(),
                key_id: ask.id.clone(),
                updated_at: 0,
                card: ::inbox::card::Card { title: "Go?".into(), kind: ::inbox::card::Kind::Question, ..Default::default() },
            };
            let id = store.upsert(&card, 1).unwrap().0;
            store.add_member(&inbox, &id, ::inbox::QUESTION).unwrap();
        }
        let card = || daemon.inner.state().inbox.store.question_card(&ask.id).unwrap();
        prune(&mut daemon.inner.state(), after(at, day * 89));
        assert_eq!(status_of(&daemon, &ask.id), AskStatus::Answered);
        assert!(card().is_some());
        prune(&mut daemon.inner.state(), after(at, day * 91));
        assert_eq!(load(&daemon.inner.state(), &ask.id).unwrap_err().kind(), ErrorKind::NotFound);
        assert!(card().is_none(), "the card goes with its ask");
    }

    #[test]
    fn a_list_joined_from_machines_drops_the_oldest_settled_and_no_waiting_one() {
        let row = |id: &str, settled_at: Option<i64>| {
            let mut row = json!({"id": id, "body": "x".repeat(3 << 20)});
            if let Some(at) = settled_at {
                row["settled_at"] = json!(Timestamp(at));
            }
            row
        };
        let mut rows = vec![row("waits", None), row("newer", Some(20)), row("older", Some(10))];
        fit_merged_list(&mut rows);
        assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["waits", "newer"]);
    }

    #[test]
    fn a_closed_agent_and_a_stopped_session_cancel_their_asks() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let ids = ["claude", "pi"].map(|agent| {
            let ask = Ask { id: format!("ask-{agent}"), session: Some("s-1".into()), agent: Some(agent.into()), ..ask(false, true) };
            daemon.inner.state().sessions.put_ask(&row_of(&ask)).unwrap();
            ask.id
        });
        agent_closed(&daemon.inner, "s-1", "claude");
        assert_eq!(ids.clone().map(|id| status_of(&daemon, &id)), [AskStatus::Cancelled, AskStatus::Pending]);
        session_ended(&daemon.inner, "s-1");
        let ended = load(&daemon.inner.state(), &ids[1]).unwrap();
        assert_eq!((ended.status, ended.note.as_deref(), ended.settled_by), (AskStatus::Cancelled, Some(SESSION_STOPPED), None));
    }

    /// The daemon that stopped left an ask of a session that is gone, one that ran out and the unread row of one it no longer has.
    #[test]
    fn a_start_ends_what_nobody_waits_on_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let kept = put(&daemon, json!({}));
        let mut state = daemon.inner.state();
        let lost = Ask { id: "ask-lost".into(), session: Some("s-gone".into()), ..ask(false, true) };
        let due = Ask { id: "ask-due".into(), expires_at: Some(Timestamp(1)), ..ask(false, true) };
        for ask in [&lost, &due] {
            state.sessions.put_ask(&row_of(ask)).unwrap();
            raise(&mut state, LOCAL_MACHINE, ask, "claude");
        }
        raise(&mut state, LOCAL_MACHINE, &Ask { id: "ask-unknown".into(), ..ask(false, true) }, "claude");
        at_start(&mut state);
        let ends = [&lost.id, &due.id, &kept.id].map(|id| load(&state, id).unwrap().status);
        assert_eq!(ends, [AskStatus::Cancelled, AskStatus::Expired, AskStatus::Pending]);
        let unread: Vec<String> = rows_of(&state, LOCAL_MACHINE).into_iter().filter(|row| row.2).map(|row| row.1).collect();
        assert_eq!(unread, [kept.id]);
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
        let detailed = Ask { body: Some("why".into()), links: vec![AskLink { url: "/notes".into(), title: None }], ..huge.clone() };
        assert_eq!((shortened(&detailed).body, shortened(&detailed).links), (None, Vec::new()));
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
        let whole: Vec<bool> = listed.iter().map(|ask| ask["questions"][0]["options"].as_array().is_some_and(|options| !options.is_empty())).collect();
        assert!(!whole[0] && whole[9], "{whole:?}");
    }
}
