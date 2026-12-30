//! Late answers: the answer to an ask that its agent has not read, because it went on without it or stopped waiting, goes to that agent as a
//! message, once it is free.
//! The sessions database holds how far each one is (`sessions::asks::Delivery`), so a daemon that starts again goes on where the last one was.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::types::{SendOptions, Status, StatusState};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::asks::{Ask, AskStatus, late_answer_start};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;
use sessions::AgentState;
use sessions::asks::Delivery;

use crate::{Caller, Inner, State, agent_rows, agent_sessions, asks, conversation, lock};

/// How often to look whether an agent is free, while an answer waits for one that runs.
const POLL: Duration = Duration::from_secs(1);
/// How often to look whether a process that got the answer woke its agent: a turn can be short.
const WOKEN_POLL: Duration = Duration::from_millis(100);
/// How long to wait with no answer that could go. A new end, a start of a session and a stop of the daemon wake the thread before.
const REST: Duration = Duration::from_secs(60);
/// The longest pause between two tries for an agent that did not take the answer: a draft can stand in its box for days.
const LONGEST_PAUSE: Duration = Duration::from_secs(15);

/// How long late answers wait for what cannot be seen.
#[derive(Clone, Copy, Debug)]
pub struct LateAnswerPatience {
    /// From an ask's end, and from the daemon's start, for an `ask.wait` of the agent that reads the answer first. `ktrl` waits in
    /// several calls, and connects again after a restart.
    pub reader: Duration,
    /// From a send that got no answer, before looking whether the agent has it: core holds a send while a person's draft stands in the
    /// box, for its `draft_wait` of 60 s.
    pub unanswered: Duration,
    /// From a reply that went to a process of the agent between its turns, for the agent to begin a turn with it.
    pub woken: Duration,
}

impl Default for LateAnswerPatience {
    fn default() -> Self {
        LateAnswerPatience { reader: Duration::from_secs(3), unanswered: Duration::from_secs(65), woken: Duration::from_secs(10) }
    }
}

/// Whether the end of `ask` owes its agent a message. Only an answer or a reply does: any other end tells the agent nothing it could use,
/// and a message would start a turn for it.
pub(crate) fn is_owed(ask: &Ask) -> bool {
    ask.answer_follows && ask.session.is_some() && ask.agent.is_some() && matches!(ask.status, AskStatus::Answered | AskStatus::Replied)
}

/// An answer that a call of the agent that asked gets as its reply.
pub(crate) struct Taken {
    ask: String,
    in_turn: bool,
}

/// An answer that a process of the agent got between its turns. The end of that process can wake the agent with the answer (claude does so for
/// a background command), or the agent never looks at it. A turn that the agent begins by itself soon after tells which.
pub(crate) struct TakenBetweenTurns {
    agent: AgentKey,
    at: Instant,
}

/// What `reply`, the reply of an `ask.create` or `ask.wait`, gives the agent that asked. Called before the reply goes, so that the turn it
/// wakes the agent for comes after.
pub(crate) fn take(inner: &Inner, caller: Option<&Caller>, reply: &Value) -> Option<Taken> {
    let caller = caller.filter(|caller| caller.foreign_machine.is_none())?;
    let agent = caller.agent.as_deref()?;
    let settled = reply["status"].as_str().is_some_and(|status| status != sessions::asks::PENDING);
    let asked = reply["session"].as_str().map(asks::own_id) == Some(caller.id.as_str()) && reply["agent"].as_str() == Some(agent);
    if !settled || !asked {
        return None;
    }
    let ask = asks::own_id(reply["id"].as_str()?).to_owned();
    let mut state = inner.state();
    let in_turn = is_in_turn(&state, &caller.id, agent);
    if !in_turn {
        state.asks.taken.entry(ask.clone()).or_insert_with(|| TakenBetweenTurns { agent: (caller.id.clone(), agent.to_owned()), at: Instant::now() });
        state.asks.wake.notify();
    }
    Some(Taken { ask, in_turn })
}

/// Notes whether the reply with the answer went out. One that did not, since its client is gone, leaves the answer owed.
pub(crate) fn note_taken(inner: &Inner, taken: &Taken, went: bool) {
    let mut state = inner.state();
    if went && taken.in_turn {
        move_on(&mut state, &taken.ask, Delivery::Owed, Delivery::Read);
    }
    if !went && !taken.in_turn {
        state.asks.taken.remove(&taken.ask);
    }
}

/// The agent began a turn that no message started, so it has the answers its processes got just before.
pub(crate) fn began_by_itself(state: &mut State, session: &str, agent: &str) {
    let woke: Vec<String> = state.asks.taken.iter().filter(|(_, taken)| taken.agent.0 == session && taken.agent.1 == agent).map(|(ask, _)| ask.clone()).collect();
    for ask in woke {
        state.asks.taken.remove(&ask);
        move_on(state, &ask, Delivery::Owed, Delivery::Read);
    }
}

/// Lets go of the answers whose agent had its time to wake up, and looks whether an agent in a terminal did. Answers whether any
/// answer still waits for that. A terminal does not tell a turn the agent began from one that a person's message started, but a turn after
/// this daemon typed there counts for nothing.
fn follow_taken(state: &mut State, woken: Duration) -> bool {
    let in_view = |state: &State, (session, agent): &AgentKey| agent_rows::row(state, session, agent).is_ok_and(|row| agent_rows::in_conversation(&row));
    let agents: HashSet<AgentKey> = state.asks.taken.values().map(|taken| taken.agent.clone()).collect();
    state.typed_at.retain(|_, at| at.elapsed() < woken);
    for key in agents {
        if in_view(state, &key) {
            continue;
        }
        let live = state.live.terminals.get(&key.0).map_or(&[][..], Vec::as_slice);
        if agent_sessions::agent_terminal(live, &key.1).is_some_and(|t| state.typed_at.contains_key(&t.address)) {
            state.asks.taken.retain(|_, taken| taken.agent != key);
        } else if is_in_turn(state, &key.0, &key.1) {
            began_by_itself(state, &key.0, &key.1);
        }
    }
    state.asks.taken.retain(|_, taken| taken.at.elapsed() < woken);
    !state.asks.taken.is_empty()
}

/// Whether the agent is known to be in a turn. An answer that goes to one that is not is sent again.
fn is_in_turn(state: &State, session: &str, agent: &str) -> bool {
    if agent_rows::row(state, session, agent).is_ok_and(|row| agent_rows::in_conversation(&row)) {
        return conversation::is_in_turn(state, session, agent);
    }
    let live = state.live.terminals.get(session).map_or(&[][..], Vec::as_slice);
    agent_sessions::agent_terminal(live, agent).and_then(|t| t.status.as_ref()).is_some_and(|status| matches!(status.state(), StatusState::Working | StatusState::Blocked))
}

/// Whether `message` is a late answer that is owed again now, because its agent stopped before it read it.
pub(crate) fn owe_again(state: &mut State, message: &str) -> bool {
    ask_of(message).is_some_and(|id| [Delivery::Sending, Delivery::Sent].into_iter().any(|from| move_on(state, id, from, Delivery::Owed)))
}

/// Whether `message` is a late answer.
pub(crate) fn is_late_answer(message: &str) -> bool {
    ask_of(message).is_some()
}

fn ask_of(message: &str) -> Option<&str> {
    message.strip_prefix(&late_answer_start(""))?.split(':').next().filter(|id| !id.is_empty())
}

fn move_on(state: &mut State, id: &str, from: Delivery, to: Delivery) -> bool {
    state.sessions.move_delivery(id, from, to).unwrap_or_else(|error| {
        tracing::warn!(ask = id, %error, "cannot keep how far a late answer is");
        false
    })
}

/// An agent by its session and name.
type AgentKey = (String, String);

/// What the thread remembers between two looks. A new daemon starts with none of it.
struct Tries {
    /// Agents with an answer on its way now. The next one waits, so that no two go into one turn.
    busy: HashSet<AgentKey>,
    /// By ask: when to try again, and the pause that led to it.
    later: HashMap<String, (Instant, Duration)>,
}

/// What became of one try.
enum Try {
    Done,
    /// The agent took nothing.
    NotNow,
    /// Nobody knows whether the agent has it.
    Unanswered,
}

pub(crate) fn start(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let wake = Arc::clone(&inner.asks_wake);
    let started = Instant::now();
    let tries = Arc::new(Mutex::new(Tries { busy: HashSet::new(), later: HashMap::new() }));
    let spawned = std::thread::Builder::new().name("late-answers".into()).spawn(move || {
        loop {
            let seen = wake.generation();
            let pause = {
                let Some(inner) = reach.upgrade() else { return };
                if inner.stopping.load(Ordering::SeqCst) {
                    return;
                }
                look(&inner, &tries, started)
            };
            wake.wait_past(seen, Instant::now() + pause);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("late answers will not reach their agents: {e}");
    }
}

/// Starts a try for each agent that can take its next answer now. Answers how long to wait before the next look.
fn look(inner: &Arc<Inner>, tries: &Arc<Mutex<Tries>>, started: Instant) -> Duration {
    let patience = inner.options.late_answer_patience;
    let is_followed = follow_taken(&mut inner.state(), patience.woken);
    let undelivered = asks::undelivered(&inner.state());
    lock(tries).later.retain(|id, _| undelivered.iter().any(|(ask, _)| ask.id == *id));
    let poll = if is_followed { WOKEN_POLL } else { POLL };
    let mut pause = if is_followed { WOKEN_POLL } else { REST };
    let mut seen: HashSet<AgentKey> = HashSet::new();
    for (ask, delivery) in undelivered {
        let (Some(session), Some(agent)) = (ask.session.clone(), ask.agent.clone()) else { continue };
        let key = (session, agent);
        if !runs(&inner.state(), &key.0, &key.1) || !seen.insert(key.clone()) {
            continue;
        }
        pause = poll;
        let settled = ask.settled_at.map_or(0, |at| at.0);
        let since_end = Duration::from_nanos(u64::try_from(Timestamp::now().0.saturating_sub(settled)).unwrap_or(0));
        let unsure = delivery == Delivery::Sending;
        let is_early = since_end < patience.reader || started.elapsed() < if unsure { patience.unanswered } else { patience.reader };
        // The turn of another answer would hide whether the agent woke up by itself.
        let may_wake_up = inner.state().asks.taken.values().any(|taken| taken.agent == key);
        let mut held = lock(tries);
        let is_paused = held.later.get(&ask.id).is_some_and(|(at, _)| Instant::now() < *at);
        if is_early || may_wake_up || is_paused || held.busy.contains(&key) || !may_be_free(inner, &key) {
            continue;
        }
        held.busy.insert(key.clone());
        drop(held);
        let (sender, kept, id) = (Arc::clone(inner), Arc::clone(tries), ask.id.clone());
        let on_its_way = key.clone();
        let spawned = std::thread::Builder::new().name("late-answer".into()).spawn(move || {
            let became = deliver(&sender, &on_its_way, &ask, delivery);
            let mut tries = lock(&kept);
            tries.busy.remove(&on_its_way);
            let pause = match became {
                Try::Done => {
                    tries.later.remove(&id);
                    return;
                }
                Try::NotNow => tries.later.get(&id).map_or(POLL, |(_, last)| (*last * 2).min(LONGEST_PAUSE)),
                Try::Unanswered => sender.options.late_answer_patience.unanswered,
            };
            tries.later.insert(id, (Instant::now() + pause, pause));
        });
        if let Err(e) = spawned {
            tracing::warn!("cannot send a late answer: {e}");
            lock(tries).busy.remove(&key);
        }
    }
    pause
}

/// Whether the agent's session is active and the agent in it is neither stopped nor closed.
pub(crate) fn runs(state: &State, session: &str, agent: &str) -> bool {
    state.sessions.get(session).is_ok_and(|session| session.state == sessions::State::Active) && agent_rows::row(state, session, agent).is_ok_and(|row| row.state == AgentState::Running)
}

/// A look at what the daemon holds in memory, so that a busy agent costs no thread and no call to core.
fn may_be_free(inner: &Arc<Inner>, (session, agent): &AgentKey) -> bool {
    let in_view = agent_rows::row(&inner.state(), session, agent).is_ok_and(|row| agent_rows::in_conversation(&row));
    if in_view {
        return conversation::takes_late_answer(inner, session, agent);
    }
    let state = inner.state();
    let live = state.live.terminals.get(session).map_or(&[][..], Vec::as_slice);
    agent_sessions::agent_terminal(live, agent).is_none_or(|t| is_between_turns(t.status.as_ref()))
}

/// Some programs report `done` after a turn and `idle` only before the first one (claude), others `idle` for both (codex).
fn is_between_turns(status: Option<&Status>) -> bool {
    status.is_some_and(|status| matches!(status.state(), StatusState::Idle | StatusState::Done))
}

fn deliver(inner: &Arc<Inner>, key: &AgentKey, ask: &Ask, delivery: Delivery) -> Try {
    let (session, agent) = key;
    let Some(text) = ask.late_answer() else { return Try::Done };
    if delivery == Delivery::Sending {
        if conversation::has_late_answer(inner, session, agent, &late_answer_start(&ask.id), &text) {
            move_on(&mut inner.state(), &ask.id, Delivery::Sending, Delivery::Sent);
            return Try::Done;
        }
        move_on(&mut inner.state(), &ask.id, Delivery::Sending, Delivery::Owed);
    }
    let in_view = agent_rows::row(&inner.state(), session, agent).is_ok_and(|row| agent_rows::in_conversation(&row));
    let sent = if in_view { to_conversation(inner, key, ask, &text) } else { to_terminal(inner, key, ask, &text) };
    let Err(error) = sent else {
        move_on(&mut inner.state(), &ask.id, Delivery::Sending, Delivery::Sent);
        return Try::Done;
    };
    tracing::debug!(ask = %ask.id, session, agent, "the agent did not take its late answer: {}", error.message);
    // With no answer, or a daemon that stops, the text can be with the agent. It stays as it is until that is looked up.
    if error.kind() == ErrorKind::Unavailable || inner.stopping.load(Ordering::SeqCst) {
        return Try::Unanswered;
    }
    move_on(&mut inner.state(), &ask.id, Delivery::Sending, Delivery::Owed);
    Try::NotNow
}

fn not_free(why: &str) -> RpcError {
    RpcError::new(ErrorKind::Conflict, why)
}

/// Notes that the answer is on its way, right before it goes: from here on the agent's own read of it comes too late.
fn begin(inner: &Inner, ask: &Ask) -> Result<(), RpcError> {
    if move_on(&mut inner.state(), &ask.id, Delivery::Owed, Delivery::Sending) { Ok(()) } else { Err(not_free("the agent read the answer itself")) }
}

fn to_conversation(inner: &Arc<Inner>, (session, agent): &AgentKey, ask: &Ask, text: &str) -> Result<(), RpcError> {
    if !conversation::takes_late_answer(inner, session, agent) {
        return Err(not_free("the agent is busy"));
    }
    begin(inner, ask)?;
    conversation::send_late_answer(inner, session, agent, text)
}

fn to_terminal(inner: &Arc<Inner>, (session, agent): &AgentKey, ask: &Ask, text: &str) -> Result<(), RpcError> {
    let record = inner.state().sessions.get(session).map_err(crate::errors::store_error)?;
    let live = agent_sessions::live_terminals(inner, &record);
    let terminal = agent_sessions::agent_terminal(&live, agent).ok_or_else(|| not_free("the agent has no terminal"))?;
    crate::terminals::refuse_shell(terminal, session)?;
    let status = terminal.status.as_ref();
    if !is_between_turns(status) {
        return Err(not_free("the agent is not idle"));
    }
    // Core holds a send for a draft too, but types over one that stands longer than its `draft_wait`.
    let screen = inner.terminals.screen(&terminal.address).map_err(|e| not_free(&e.message))?;
    match sessions::input::read(&screen) {
        Some(input) if !input.text.is_empty() => return Err(not_free("a draft stands in the agent's input box")),
        // A menu the person opened leaves the status as it was, and would take the text and the Enter after it.
        None if conversation::has_readable_box(&inner.state(), session, agent) => return Err(not_free("the agent shows no input box")),
        Some(_) | None => {}
    }
    begin(inner, ask)?;
    crate::terminals::note_typed(&mut inner.state(), &terminal.address);
    // Core checks the status again with the send. It has no condition for `done`, but types nothing for a blocked program either way.
    let only_if = status.filter(|status| status.state() == StatusState::Idle).map(|status| status.state.clone());
    inner.terminals.send(&terminal.address, text, &SendOptions { only_if, ..SendOptions::default() }).map(drop)
}
