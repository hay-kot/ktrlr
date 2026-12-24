//! Push notifications to registered phones (the ops `push.*`). Every new `needs` row of the history is queued here, and a thread
//! of its own sends each phone a sealed note through the relay in `push.relay`.
//!
//! The queue is in memory on purpose: after a restart, old news must not arrive. Nothing here logs, stores in a reply or derives
//! `Debug` for a key or a handle. The network is never used under the state lock.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::hmac;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ktrlr_cloud_proto::{ApiError, PushSend};
use ktrlr_ops::core::machines::{LOCAL, LinkState};
use ktrlr_ops::core::push::{PushDeviceIn, PushList, PushListIn, PushListOut, PushPhoneView, PushRegister, PushRegisterIn, PushTest, PushTestOut, PushUnregister, PushUnregisterOut};
use ktrlr_proto::{ErrorKind, NeedsRow, RpcError};
use serde::Serialize;
use sessions::notifications::NEEDS_YOU;
use sessions::{LOCAL_MACHINE, Notification, NotificationEvent, NotificationLevel, PushPhone, Timestamp};

use crate::errors::store_error;
use crate::machines::Entry;
use crate::{Ctx, Inner, Router, State, lock};

/// A note waits while someone used a desktop app this recently.
const QUIET_MS: i64 = 2 * 60 * 1000;
const FIRST_RETRY_MS: i64 = 5_000;
const MAX_RETRY_MS: i64 = 2 * 60 * 1000;
const GIVE_UP_MS: i64 = 10 * 60 * 1000;
/// Above the relay's own deadline to Apple, and below the hub's deadline for a forwarded `push.test`.
const SEND_DEADLINE: Duration = Duration::from_secs(12);
/// The longest the thread sleeps with something queued: a timed wait does not count the time a computer slept.
const LONGEST_NAP_MS: i64 = 30_000;

/// The contract's limit on the sealed note, which keeps the request and Apple's payload under 4 KB.
const MAX_NOTE_CHARS: usize = 3000;
/// A long title is cut to this before the body loses anything more.
const TITLE_KEEPS_CHARS: usize = 200;
const NOTE_DATA: &[u8] = b"ktrlr-push-1";
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
const NEEDS_YOU_BODY: &str = "Needs you";

// ---- the note ----------------------------------------------------------------

#[derive(Serialize)]
struct Note {
    v: u8,
    title: String,
    body: String,
    machine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notification: Option<i64>,
    /// Needs you in the app lists it, so the open app announces it by itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    listed: bool,
}

/// The note's text for one phone, without the choice of body.
#[derive(Clone)]
struct Subject {
    title: String,
    /// The body for a phone that shows the question.
    question: String,
    machine: String,
    session: Option<String>,
    agent: Option<String>,
    terminal: Option<String>,
    notification: Option<i64>,
    listed: bool,
}

impl Subject {
    fn note(&self, show_question: bool) -> Note {
        let body = if show_question { self.question.clone() } else { NEEDS_YOU_BODY.to_owned() };
        Note {
            v: 1,
            title: self.title.clone(),
            body,
            machine: self.machine.clone(),
            session: self.session.clone(),
            agent: self.agent.clone(),
            terminal: self.terminal.clone(),
            notification: self.notification,
            listed: self.listed,
        }
    }
}

fn sealed_chars(plain_bytes: usize) -> usize {
    (NONCE_BYTES + plain_bytes + TAG_BYTES).div_ceil(3) * 4
}

fn json(note: &Note) -> String {
    serde_json::to_string(note).expect("a note is JSON")
}

fn fits(note: &Note) -> bool {
    sealed_chars(json(note).len()) <= MAX_NOTE_CHARS
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// Cuts one text to the most characters, not below `floor`, that let the note fit. JSON escapes make a character up to six
/// bytes, so only the serialized size can tell.
fn cut(note: &mut Note, floor: usize, field: fn(&mut Note) -> &mut String) {
    if fits(note) {
        return;
    }
    let full = field(note).clone();
    let (mut low, mut high) = (floor.min(full.chars().count()), full.chars().count());
    while low < high {
        let middle = (low + high).div_ceil(2);
        *field(note) = first_chars(&full, middle);
        if fits(note) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    *field(note) = first_chars(&full, low);
}

/// The note as JSON, small enough to seal: the title is cut first and then the body. None when its ids alone are too long.
fn plain(mut note: Note) -> Option<String> {
    cut(&mut note, TITLE_KEEPS_CHARS, |n| &mut n.title);
    cut(&mut note, 0, |n| &mut n.body);
    cut(&mut note, 0, |n| &mut n.title);
    fits(&note).then(|| json(&note))
}

/// CryptoKit's `AES.GCM.SealedBox(combined:)` in standard base64: nonce, ciphertext, tag.
fn seal(key: &[u8], nonce: [u8; NONCE_BYTES], plain: &str) -> Option<String> {
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let mut sealed = plain.as_bytes().to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(NOTE_DATA), &mut sealed).ok()?;
    Some(STANDARD.encode([nonce.as_slice(), &sealed].concat()))
}

fn sealed_note(phone: &PushPhone, subject: &Subject) -> Option<String> {
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).ok()?;
    seal(&phone.key, nonce, &plain(subject.note(phone.show_question))?)
}

fn needs_row(row: &Notification) -> NeedsRow<'_> {
    let target = &row.target;
    NeedsRow {
        id: row.id,
        machine: &row.machine,
        event: row.event.as_str(),
        kind: row.kind.as_str(),
        source: row.source.as_deref(),
        title: &row.title,
        session: target.session.as_deref(),
        agent: target.agent.as_deref(),
        terminal: target.terminal.as_deref(),
        task: target.task.as_deref(),
    }
}

/// The same for every row about one thing, so a repeat replaces the last note on the phone.
fn about(row: &Notification) -> String {
    needs_row(row).about()
}

/// Keyed with the phone's note key: the relay and Apple see the id, and a plain hash would let them test a guessed title.
fn collapse_id(key: &[u8], about: &str) -> String {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), format!("ktrlr-collapse-1\n{about}").as_bytes());
    tag.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The session's name, else the program's. A row about neither is named by who raised it, never by its own text: a phone
/// that does not show questions shows none of it.
fn title(state: &State, row: &Notification) -> String {
    let session = row
        .target
        .session
        .as_deref()
        .and_then(|id| if row.machine == LOCAL_MACHINE { state.sessions.get(id).ok().map(|s| s.name) } else { crate::machines::cached_session_name(state, &row.machine, id) });
    session
        .or_else(|| (row.event == NotificationEvent::NeedsYou).then(|| row.title.strip_suffix(NEEDS_YOU).map(str::to_owned)).flatten())
        .or_else(|| (row.source.as_deref() == Some(crate::asks::SOURCE)).then(|| "An agent".to_owned()))
        .or_else(|| row.target.agent.clone())
        .or_else(|| row.source.clone())
        .unwrap_or_else(|| "Ktrlr".to_owned())
}

fn subject(state: &State, row: &Notification) -> Subject {
    let question = match (&row.body, row.event) {
        (Some(body), _) => body.clone(),
        (None, NotificationEvent::NeedsYou) => NEEDS_YOU_BODY.to_owned(),
        (None, _) => row.title.clone(),
    };
    Subject {
        title: title(state, row),
        question,
        machine: row.machine.clone(),
        session: row.target.session.clone(),
        agent: row.target.agent.clone(),
        terminal: row.target.terminal.clone(),
        notification: Some(row.id),
        listed: needs_row(row).is_listed(),
    }
}

// ---- the queue ---------------------------------------------------------------

/// Wakes the sending thread.
#[derive(Default)]
pub(crate) struct Signal {
    turns: Mutex<Turns>,
    wake: Condvar,
}

#[derive(Default)]
struct Turns {
    asked: u64,
    /// The `asked` the thread's last finished pass had seen.
    done: u64,
    stopped: bool,
}

impl Signal {
    pub(crate) fn notify(&self) {
        lock(&self.turns).asked += 1;
        self.wake.notify_all();
    }

    pub(crate) fn stop(&self) {
        lock(&self.turns).stopped = true;
        self.wake.notify_all();
    }

    /// Whether the thread has finished a pass that saw every wake so far.
    pub(crate) fn settled(&self) -> bool {
        let turns = lock(&self.turns);
        turns.done == turns.asked
    }
}

struct Pending {
    row: Notification,
    about: String,
    first_try: Option<i64>,
    next_try: i64,
    backoff: i64,
    /// From before this daemon started. Nothing it saw then can say that the agent was answered since.
    restored: bool,
    /// The devices still to reach. None until the first try, so a phone that registers during the wait gets it too.
    devices: Option<Vec<String>>,
}

impl Pending {
    fn new(row: Notification) -> Pending {
        Pending { about: about(&row), row, first_try: None, next_try: 0, backoff: FIRST_RETRY_MS, restored: false, devices: None }
    }
}

#[derive(Default)]
pub(crate) struct Outbox {
    queue: Vec<Pending>,
    /// Whether the agent of each terminal waits for the person now, by address. None before core first listed them.
    pub(crate) terminals: Option<BTreeMap<String, bool>>,
    pub(crate) signal: Arc<Signal>,
}

/// Queues a row just stored. With no registered phone there is nothing to do, and nothing is ever sent.
pub(crate) fn queue(state: &mut State, row: &Notification) {
    if row.level != NotificationLevel::Needs || state.sessions.push_phones(LOCAL).is_ok_and(|phones| phones.is_empty()) {
        return;
    }
    let pending = Pending::new(row.clone());
    drop_queued(state, |queued| queued.about == pending.about);
    state.push.queue.push(pending);
    keep_owed(state, &[row.id], true);
    state.push.signal.notify();
}

fn keep_owed(state: &mut State, rows: &[i64], owed: bool) {
    if let Err(error) = state.sessions.set_push_owed(rows, owed) {
        tracing::error!(%error, "cannot keep which push notifications still go out");
    }
}

/// Every note leaves the queue here, sent or not, so that the next daemon does not send it.
fn drop_queued(state: &mut State, gone: impl Fn(&Pending) -> bool) {
    let (gone, kept): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut state.push.queue).into_iter().partition(gone);
    state.push.queue = kept;
    if !gone.is_empty() {
        keep_owed(state, &gone.iter().map(|pending| pending.row.id).collect::<Vec<_>>(), false);
    }
}

/// Queues the notes that the last daemon still held. They wait as if someone used the desktop just now: the app's reports are not
/// kept, and by then the agents' replays and the linked machines can tell what still waits.
pub(crate) fn restore(inner: &Inner) {
    let next_try = inner.push_now() + QUIET_MS;
    let mut state = inner.state();
    match state.sessions.owed_pushes() {
        Ok(rows) => state.push.queue.extend(rows.into_iter().map(|row| Pending { next_try, restored: true, ..Pending::new(row) })),
        Err(error) => tracing::error!(%error, "cannot read which push notifications still go out"),
    }
}

/// Drops the queued notes of agent alerts that `answered` matches: their agent no longer waits.
fn drop_answered(state: &mut State, answered: impl Fn(&Notification) -> bool) {
    drop_queued(state, |pending| pending.row.event == NotificationEvent::NeedsYou && answered(&pending.row));
}

/// The agent in terminal `terminal` of `machine` no longer waits.
pub(crate) fn terminal_answered(state: &mut State, machine: &str, terminal: &str) {
    drop_answered(state, |row| row.machine == machine && row.target.terminal.as_deref() == Some(terminal));
}

/// The agent in the conversation view no longer waits.
pub(crate) fn agent_answered(state: &mut State, machine: &str, session: &str, agent: &str) {
    drop_answered(state, |row| row.machine == machine && row.target.terminal.is_none() && row.target.session.as_deref() == Some(session) && row.target.agent.as_deref() == Some(agent));
}

/// Core no longer lists the machine.
pub(crate) fn machine_gone(state: &mut State, machine: &str) {
    drop_answered(state, |row| row.machine == machine);
}

/// The machine has a new name, which its queued notes and what they replace on the phone must carry.
pub(crate) fn machine_renamed(state: &mut State, from: &str, to: &str) {
    for pending in state.push.queue.iter_mut().filter(|pending| pending.row.machine == from) {
        pending.row.machine = to.to_owned();
        pending.about = about(&pending.row);
    }
}

// ---- the relay ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Sent,
    /// Apple says the phone's token is gone.
    Gone,
    /// The relay cannot open the handle.
    BadHandle,
    Retry,
    Refused,
}

struct Answer {
    outcome: Outcome,
    status: Option<u16>,
    message: Option<String>,
    retry_after_ms: Option<i64>,
}

fn post(relay: &str, send: &PushSend) -> Answer {
    let response = crate::cloud_client::agent(SEND_DEADLINE).post(format!("{relay}/send")).send_json(send);
    let mut response = match response {
        Ok(response) => response,
        Err(error) => return Answer { outcome: Outcome::Retry, status: None, message: Some(format!("the relay did not answer: {error}")), retry_after_ms: None },
    };
    let status = response.status().as_u16();
    let retry_after_ms = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<i64>().ok()).map(|secs| secs.saturating_mul(1000));
    // A relay that is not ours could answer with what it was sent.
    let message = response.body_mut().read_json::<ApiError>().ok().map(|e| first_chars(&e.error.replace(&send.handle, "<handle>").replace(&send.note, "<note>"), 200));
    let outcome = match status {
        200 => Outcome::Sent,
        410 => Outcome::Gone,
        422 => Outcome::BadHandle,
        429 | 502 | 503 => Outcome::Retry,
        _ => Outcome::Refused,
    };
    Answer { outcome, status: Some(status), message: message.filter(|_| status != 200), retry_after_ms }
}

/// Keeps what an answer says about the phone itself.
fn learn(state: &mut State, device: &str, handle: &str, outcome: Outcome) {
    let kept = match outcome {
        Outcome::Gone => state.sessions.drop_push_handle(LOCAL, device, handle),
        Outcome::BadHandle => state.sessions.mark_push_handle_stale(LOCAL, device, handle),
        _ => Ok(()),
    };
    if let Err(error) = kept {
        tracing::warn!(%error, "cannot keep what the push relay said about a phone");
    }
}

fn stale(phone: &PushPhone, relay: &str) -> bool {
    phone.stale || phone.relay != relay
}

/// Whether an unread row is about something that still waits. The history keeps the row of an answered agent unread, so only
/// the agent itself can tell. A row nobody can tell about still waits.
pub(crate) fn still_waits(state: &State, row: &Notification) -> bool {
    if row.event != NotificationEvent::NeedsYou {
        return true;
    }
    let known = match (&row.target.terminal, &row.target.session, &row.target.agent) {
        (Some(terminal), ..) => {
            let Some(terminals) = &state.push.terminals else { return true };
            let address = if row.machine == LOCAL_MACHINE { terminal.clone() } else { format!("{}/{terminal}", row.machine) };
            terminals.get(&address).copied()
        }
        (None, Some(session), Some(agent)) => crate::agent_alerts::conversation_waits(state, &row.machine, session, agent),
        _ => return true,
    };
    known.unwrap_or_else(|| !lists_every_agent(state, &row.machine, row.target.terminal.is_some()))
}

/// Whether an agent of `machine` that this daemon does not know is gone. A linked machine that this daemon has not reached may
/// still have it, and core that started again lists no terminals of a machine until it reaches it.
fn lists_every_agent(state: &State, machine: &str, in_terminal: bool) -> bool {
    if machine == LOCAL_MACHINE {
        return true;
    }
    let core_reaches = |entry: &Entry| entry.link == LinkState::Connected && entry.core_state.as_deref().is_none_or(|state| state == "connected");
    let reached = |entry: &Entry| state.linked_agents.has_seen(machine) && (!in_terminal || core_reaches(entry));
    state.links.listed && state.links.entries.get(machine).is_none_or(reached)
}

/// How many things wait for the person, each counted once however many rows it has.
fn badge(state: &State) -> Option<u32> {
    let rows = state.sessions.unread_needs().ok()?;
    let things: BTreeSet<String> = rows.iter().filter(|row| still_waits(state, row)).map(about).collect();
    Some(u32::try_from(things.len()).unwrap_or(u32::MAX))
}

// ---- the thread --------------------------------------------------------------

/// One row's sends, made without the state lock.
struct Job {
    row: i64,
    relay: String,
    sends: Vec<(String, PushSend)>,
}

enum Step {
    Send(Job),
    /// Nothing to send before this time. None: until woken.
    Wait(Option<i64>),
}

fn next_step(state: &mut State, relay: &str, now: i64) -> Step {
    let phones = match state.sessions.push_phones(LOCAL) {
        Ok(phones) => phones,
        Err(error) => {
            tracing::warn!(%error, "cannot read the registered phones");
            return Step::Wait(Some(now + MAX_RETRY_MS));
        }
    };
    if relay.is_empty() || phones.is_empty() {
        drop_queued(state, |_| true);
    }
    let is_over = |pending: &Pending| {
        let unread = state.sessions.notification(pending.row.id).is_ok_and(|row| row.is_some_and(|row| row.read_at.is_none()));
        let too_late = pending.first_try.is_some_and(|first| now - first >= GIVE_UP_MS);
        !unread || too_late || (pending.restored && pending.next_try <= now && !still_waits(state, &pending.row))
    };
    let over: Vec<i64> = state.push.queue.iter().filter(|pending| is_over(pending)).map(|pending| pending.row.id).collect();
    drop_queued(state, |pending| over.contains(&pending.row.id));
    if state.push.queue.is_empty() {
        return Step::Wait(None);
    }
    if let Some(quiet_at) = state.apps.last_input_ms().map(|at| at + QUIET_MS).filter(|at| now < *at) {
        return Step::Wait(Some(quiet_at));
    }
    loop {
        let Some(at) = state.push.queue.iter().position(|pending| pending.next_try <= now) else {
            return Step::Wait(state.push.queue.iter().map(|pending| pending.next_try).min());
        };
        let pending = &state.push.queue[at];
        let wanted: Vec<&PushPhone> = phones.iter().filter(|phone| !stale(phone, relay) && pending.devices.as_ref().is_none_or(|devices| devices.contains(&phone.device))).collect();
        let subject = subject(state, &pending.row);
        let badge = badge(state);
        let sends: Vec<(String, PushSend)> = wanted
            .iter()
            .filter_map(|phone| {
                let note = sealed_note(phone, &subject)?;
                Some((phone.device.clone(), PushSend { handle: phone.handle.clone(), note, collapse_id: collapse_id(&phone.key, &pending.about), badge }))
            })
            .collect();
        if sends.is_empty() {
            let row = pending.row.id;
            drop_queued(state, |pending| pending.row.id == row);
            continue;
        }
        let pending = &mut state.push.queue[at];
        pending.first_try.get_or_insert(now);
        pending.devices = Some(sends.iter().map(|(device, _)| device.clone()).collect());
        return Step::Send(Job { row: pending.row.id, relay: relay.to_owned(), sends });
    }
}

fn finish(state: &mut State, row: i64, answers: &[(String, String, Answer)], now: i64) {
    for (device, handle, answer) in answers {
        learn(state, device, handle, answer.outcome);
        if !matches!(answer.outcome, Outcome::Sent) {
            tracing::info!(status = answer.status.unwrap_or_default(), outcome = ?answer.outcome, "a push notification was not sent");
        }
    }
    // Gone when a newer row replaced it, or its agent was answered, while it was on the wire.
    let Some(at) = state.push.queue.iter().position(|pending| pending.row.id == row) else { return };
    let retry: Vec<&(String, String, Answer)> = answers.iter().filter(|(_, _, answer)| answer.outcome == Outcome::Retry).collect();
    let pending = &mut state.push.queue[at];
    let wait = retry.iter().filter_map(|(_, _, answer)| answer.retry_after_ms).fold(pending.backoff, i64::max);
    pending.devices = Some(retry.iter().map(|(device, _, _)| device.clone()).collect());
    pending.next_try = now.saturating_add(wait);
    pending.backoff = (pending.backoff * 2).min(MAX_RETRY_MS);
    let too_late = pending.first_try.is_some_and(|first| pending.next_try - first > GIVE_UP_MS);
    if retry.is_empty() || too_late {
        drop_queued(state, |pending| pending.row.id == row);
    }
}

/// Sends what is due and answers when to look again. The daemon is let go while a note is on the wire, so a stop does not wait.
fn pass(reach: &Weak<Inner>) -> Option<i64> {
    loop {
        let inner = reach.upgrade()?;
        let relay = lock(&inner.config).push.relay.clone();
        let step = next_step(&mut inner.state(), &relay, inner.push_now());
        let job = match step {
            Step::Wait(at) => return at.map(|at| (at - inner.push_now()).clamp(0, LONGEST_NAP_MS)),
            Step::Send(job) => job,
        };
        drop(inner);
        let answers: Vec<(String, String, Answer)> = job.sends.into_iter().map(|(device, send)| (device, send.handle.clone(), post(&job.relay, &send))).collect();
        let inner = reach.upgrade()?;
        let now = inner.push_now();
        finish(&mut inner.state(), job.row, &answers, now);
    }
}

fn run(reach: &Weak<Inner>, signal: &Signal) {
    loop {
        let seen = {
            let turns = lock(&signal.turns);
            if turns.stopped {
                return;
            }
            turns.asked
        };
        let nap = pass(reach);
        let mut turns = lock(&signal.turns);
        turns.done = seen;
        let idle = |turns: &mut Turns| turns.asked == seen && !turns.stopped;
        match nap {
            Some(ms) => drop(signal.wake.wait_timeout_while(turns, Duration::from_millis(ms.unsigned_abs()), idle)),
            None => drop(signal.wake.wait_while(turns, idle)),
        }
    }
}

pub(crate) fn start(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let signal = Arc::clone(&inner.push_signal);
    if let Err(error) = std::thread::Builder::new().name("ktrl-push".into()).spawn(move || run(&reach, &signal)) {
        tracing::error!(%error, "cannot start the push sender");
    }
}

// ---- the ops -----------------------------------------------------------------

fn view(phone: PushPhone, relay: &str) -> PushPhoneView {
    let stale = stale(&phone, relay);
    PushPhoneView { machine: phone.machine, device: phone.device, name: phone.name, show_question: phone.show_question, stale, registered_at: phone.registered_at }
}

fn register(inner: &Inner, input: PushRegisterIn) -> Result<PushPhoneView, RpcError> {
    let key = STANDARD.decode(&input.key).ok().filter(|key| key.len() == KEY_BYTES).ok_or_else(|| RpcError::new(ErrorKind::Invalid, "key is 32 bytes in standard base64"))?;
    let relay = lock(&inner.config).push.relay.clone();
    let phone = PushPhone {
        machine: LOCAL.to_owned(),
        device: input.device,
        name: input.name.trim().to_owned(),
        handle: input.handle,
        relay: input.relay.trim_end_matches('/').to_owned(),
        key,
        show_question: input.show_question,
        stale: false,
        registered_at: Timestamp::now(),
    };
    inner.state().sessions.put_push_phone(&phone).map_err(store_error)?;
    Ok(view(phone, &relay))
}

fn unregister(state: &mut State, input: &PushDeviceIn) -> Result<PushUnregisterOut, RpcError> {
    let removed = state.sessions.delete_push_phone(LOCAL, &input.device).map_err(store_error)?;
    Ok(PushUnregisterOut { machine: LOCAL.to_owned(), device: input.device.clone(), removed })
}

fn list(inner: &Inner, _: PushListIn) -> Result<PushListOut, RpcError> {
    let relay = lock(&inner.config).push.relay.clone();
    let phones = inner.state().sessions.push_phones(LOCAL).map_err(store_error)?;
    Ok(PushListOut { machine: LOCAL.to_owned(), phones: phones.into_iter().map(|phone| view(phone, &relay)).collect(), relay })
}

fn test(inner: &Inner, input: PushDeviceIn) -> Result<PushTestOut, RpcError> {
    let relay = lock(&inner.config).push.relay.clone();
    let (phone, badge) = {
        let state = inner.state();
        let phone = state.sessions.push_phone(LOCAL, &input.device).map_err(store_error)?;
        (phone, badge(&state))
    };
    let phone = phone.ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no phone {} is registered", input.device)).hint("`ktrl push list` shows them"))?;
    let unsent = |message: &str| Ok(PushTestOut { machine: LOCAL.to_owned(), device: input.device.clone(), sent: false, status: None, message: Some(message.to_owned()) });
    if relay.is_empty() {
        return unsent("push is off: push.relay in daemon.json is empty");
    }
    if phone.relay != relay {
        return unsent("the phone registered at another relay: it registers again when it next connects");
    }
    let subject =
        Subject { title: "Ktrlr".to_owned(), question: "Test notification".to_owned(), machine: LOCAL.to_owned(), listed: false, session: None, agent: None, terminal: None, notification: None };
    // A test note holds nothing to hide, so it shows its text whatever the phone chose.
    let note = sealed_note(&PushPhone { show_question: true, ..phone.clone() }, &subject).ok_or_else(|| RpcError::new(ErrorKind::Internal, "cannot seal a note"))?;
    let answer = post(&relay, &PushSend { handle: phone.handle.clone(), note, collapse_id: "ktrlr-test".to_owned(), badge });
    learn(&mut inner.state(), &phone.device, &phone.handle, answer.outcome);
    Ok(PushTestOut { machine: LOCAL.to_owned(), device: input.device, sent: answer.outcome == Outcome::Sent, status: answer.status, message: answer.message })
}

pub fn push_handlers(router: &mut Router) {
    router.bind_free::<PushRegister>(|inner, _, input| register(inner, input));
    router.bind::<PushUnregister>(|ctx: &mut Ctx, input| unregister(ctx.state, &input));
    router.bind_free::<PushList>(|inner, _, input| list(inner, input));
    router.bind_free::<PushTest>(|inner, _, input| test(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// The phone's test reads the same file, so its bytes are part of the contract.
    const FIXTURE: &str = include_str!("../tests/fixtures/push-note.json");

    fn note(title: &str, body: &str) -> Note {
        Note {
            v: 1,
            title: title.into(),
            body: body.into(),
            machine: "box".into(),
            session: Some("s-1a2b3c4d".into()),
            agent: Some("claude".into()),
            terminal: Some("t7".into()),
            notification: Some(12),
            listed: false,
        }
    }

    fn open(key: &[u8], sealed: &str) -> String {
        let sealed = STANDARD.decode(sealed).unwrap();
        let (nonce, rest) = sealed.split_at(NONCE_BYTES);
        let mut rest = rest.to_vec();
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap());
        let plain = key.open_in_place(Nonce::try_assume_unique_for_key(nonce).unwrap(), Aad::from(NOTE_DATA), &mut rest).unwrap();
        String::from_utf8(plain.to_vec()).unwrap()
    }

    fn fixture() -> (Vec<u8>, String, String) {
        let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
        let text = |name: &str| fixture[name].as_str().unwrap().to_owned();
        (STANDARD.decode(text("key")).unwrap(), text("sealed"), text("plain"))
    }

    /// An agent that changes its program gets a new name, and its session no longer lists the old one.
    #[test]
    fn an_agent_that_its_linked_session_no_longer_lists_takes_its_queued_note_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let mut state = daemon.inner.state();
        // No relay is this one's, so nothing is ever sent.
        let phone = PushPhone {
            machine: LOCAL.into(),
            device: "d1".into(),
            name: "Phone".into(),
            handle: "h1".into(),
            relay: "http://127.0.0.1:1/other".into(),
            key: vec![7; KEY_BYTES],
            show_question: false,
            stale: true,
            registered_at: Timestamp(1),
        };
        state.sessions.put_push_phone(&phone).unwrap();
        let row = |agents: Value| json!({"id": "s-1", "name": "Fix login", "agents": agents});
        crate::agent_alerts::linked_session(&mut state, "box", &row(json!([{"name": "claude", "view": "conversation", "status": "blocked", "wait": "w1"}])), false);
        assert_eq!(state.push.queue.len(), 1);
        crate::agent_alerts::linked_session(&mut state, "box", &row(json!([{"name": "codex", "view": "conversation", "status": "idle"}])), false);
        assert_eq!(state.push.queue.len(), 0);
    }

    #[test]
    fn the_fixture_opens_to_its_plain_text() {
        let (key, sealed, plain) = fixture();
        assert_eq!(open(&key, &sealed), plain);
        assert_eq!(serde_json::from_str::<Value>(&plain).unwrap()["v"], 1);
    }

    #[test]
    fn sealing_the_fixtures_note_with_its_nonce_gives_the_same_bytes() {
        let (key, sealed, expected) = fixture();
        let nonce = STANDARD.decode(&sealed).unwrap()[..NONCE_BYTES].try_into().unwrap();
        let made = plain(note("Fix login", NEEDS_YOU_BODY)).unwrap();
        assert_eq!((made.as_str(), seal(&key, nonce, &made).unwrap()), (expected.as_str(), sealed));
    }

    #[test]
    fn a_long_note_is_cut_at_a_character_to_stay_under_the_size() {
        // Four bytes each, and characters JSON writes as two or six bytes.
        for long in ["\u{1F600}".repeat(4000), "\"\\\n\u{1}".repeat(2000)] {
            for (title, body) in [(long.as_str(), "Needs you"), ("Fix login", long.as_str()), (long.as_str(), long.as_str())] {
                let cut = plain(note(title, body)).unwrap();
                let sealed = seal(&[1; KEY_BYTES], [2; NONCE_BYTES], &cut).unwrap();
                assert!(sealed.len() <= MAX_NOTE_CHARS, "{}", sealed.len());
                let read: Value = serde_json::from_str(&cut).unwrap();
                let (read_title, read_body) = (read["title"].as_str().unwrap(), read["body"].as_str().unwrap());
                assert!(title.starts_with(read_title) && body.starts_with(read_body));
                assert!(read_title == title || read_title.chars().count() >= TITLE_KEEPS_CHARS, "the title is kept while the body can still give");
                assert!(sealed.len() > MAX_NOTE_CHARS - 12, "cut no further than needed: {}", sealed.len());
                let send = PushSend { handle: "h".repeat(400), note: sealed, collapse_id: "c".repeat(64), badge: Some(u32::MAX) };
                assert!(serde_json::to_string(&send).unwrap().len() < 4096);
            }
        }
        let short: Value = serde_json::from_str(&plain(note("t", "b")).unwrap()).unwrap();
        assert_eq!(short, json!({"v": 1, "title": "t", "body": "b", "machine": "box", "session": "s-1a2b3c4d", "agent": "claude", "terminal": "t7", "notification": 12}));
    }
}
