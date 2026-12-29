//! One open conversation, of one agent of a session: reads its `conversation.show`, follows its `conversation.item` and
//! `conversation.changed` events through the hub's events connection, and pushes a [`ChatView`] to the screen after each batch of
//! changes. It also sends a message and stops the turn. Every call names the agent, so a session with several agents never takes
//! one agent's message for another's. Nothing is queued: a call made while the hub is away fails with `unavailable`.
//!
//! The daemon has no paging for a conversation, so the whole item list is read once and the older turns are held back here:
//! the view shows the last [`PAGE_TURNS`] and `show_earlier` widens the window.

use crate::chat::{self, ChatRole, ChatTurn, ChatView, PAGE_TURNS};
use crate::hub::{Hub, Inner};
use crate::model::{HubError, UNANSWERED};
use crate::needs_you;
use crate::rpc::Notice;
use crate::senders::{self, Senders};
use crate::transcript;
use base64::Engine as _;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

#[uniffi::export(with_foreign)]
pub trait ConversationListener: Send + Sync {
    /// The whole screen state after a change. Called from the hub's threads and never while the conversation's own lock is held,
    /// but the listener must not call a method that pushes (send, stop, reload, show_earlier) before it returns.
    fn on_chat(&self, view: ChatView);
}

/// The daemon names a machine's own ids bare in events (`s-1`) and the hub's lists qualify them (`local/s-1`).
fn bare(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

struct Item {
    raw: Value,
    turn: Option<ChatTurn>,
}

#[derive(Default)]
struct State {
    items: Vec<Item>,
    /// `conversation.show`'s answer without its items.
    meta: Value,
    window: usize,
    /// Set while a read is in flight: the events that arrive meanwhile, applied after the answer so none is lost.
    reading: Option<Vec<(String, Value)>>,
    loaded: bool,
    dirty: bool,
    /// The first read named no agent: a daemon older than `agent_name` answered it, and its events for the session's main agent name
    /// none either. Only then does an event with no name belong to this conversation.
    nameless: bool,
    /// The bare ids of this conversation's live shares: while there is one, each of the person's messages names its sender.
    live_shares: BTreeSet<String>,
    /// The read of `share.list` whose answer counts: a read that starts again makes an older answer stale.
    list_read: u64,
    /// While that read waits for its answer: the newest view of each share that changed meanwhile, by id, applied again over the answer
    /// so a change the list predates is not lost. One per share, so a list that never answers holds no more.
    changed_since_list: Option<BTreeMap<String, Value>>,
}

impl State {
    fn put(&mut self, raw: Value) {
        let turn = chat::turn_of(&raw);
        let item = Item { raw, turn };
        match self.items.iter().rposition(|i| i.raw["id"] == item.raw["id"]) {
            Some(at) => self.items[at] = item,
            None => self.items.push(item),
        }
    }

    fn replace_all(&mut self, mut reply: Value) {
        let items = match reply.get_mut("items").map(Value::take) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        self.items = items.into_iter().map(|raw| Item { turn: chat::turn_of(&raw), raw }).collect();
        self.nameless = reply["agent_name"].is_null() && reply["terminal"].is_null();
        self.meta = reply;
    }

    fn apply(&mut self, kind: &str, mut data: Value) {
        match kind {
            "conversation.item" => self.put(data["item"].take()),
            // The agent's own record replaced the conversation, or an item went in before others: the event carries every item.
            _ if data["items"].is_array() => self.replace_all(data),
            _ => self.meta = data,
        }
        self.dirty = true;
    }

    /// How many of the person's messages are these words. Another message that only holds them must not count: the draft goes when
    /// this says that the chat has it.
    fn times_shown(&self, text: &str) -> usize {
        self.turns().iter().filter(|turn| turn.role == ChatRole::User && turn.text == text.trim()).count()
    }

    fn turns(&self) -> Vec<&ChatTurn> {
        self.items.iter().filter_map(|i| i.turn.as_ref()).collect()
    }

    /// What the daemon keeps of a message that was not sent.
    fn not_sent(&self, turn: &str) -> Option<Value> {
        let item = self.items.iter().find(|item| item.raw["id"] == turn)?;
        item.raw.get("not_sent").filter(|held| held.is_object()).cloned()
    }

    /// A page more than what shows, which can be more than the window: it grows to the start of a run.
    fn widen(&mut self) {
        let turns = self.turns();
        self.window = turns.len() - transcript::window_start(&turns, self.window) + PAGE_TURNS;
    }

    fn view(&self, session: &str, agent: &str) -> ChatView {
        let turns = self.turns();
        let raws: Vec<Value> = self.items.iter().filter(|i| i.raw["tool"]["status"] == "asking").map(|i| i.raw.clone()).collect();
        let mut view = chat::view_of(session, agent, &self.meta, &turns, self.window, &needs_you::decode_requests_in(&raws));
        Senders::of(self.items.iter().map(|i| &i.raw)).name(&mut view.rows, &self.live_shares);
        view
    }

    /// Starts a read of `share.list`. Its number, for `listed`.
    fn list_started(&mut self) -> u64 {
        self.list_read += 1;
        self.changed_since_list = Some(BTreeMap::new());
        self.list_read
    }

    /// Takes the answer of list read `read`, then the shares that changed while it was on its way. An answer of an older read changes
    /// nothing. No answer drops what an earlier read said: a share may have ended while the link was down.
    fn listed(&mut self, read: u64, list: Option<Value>, session: &str, agent: &str) {
        if read != self.list_read {
            return;
        }
        let changed = self.changed_since_list.take().unwrap_or_default();
        let mut live = list.map(|list| senders::live_shares(&list, session, agent)).unwrap_or_default();
        for share in changed.values() {
            senders::take(&mut live, share, session, agent);
        }
        if live != self.live_shares {
            self.live_shares = live;
            self.dirty |= self.loaded;
        }
    }

    /// A share changed: it applies at once, also while a list is on its way.
    fn take_share(&mut self, share: &Value, session: &str, agent: &str) {
        if !senders::is_of(share, session, agent) {
            return;
        }
        if let (Some(changed), Some(id)) = (self.changed_since_list.as_mut(), share["id"].as_str()) {
            changed.insert(id.to_owned(), share.clone());
        }
        if senders::take(&mut self.live_shares, share, session, agent) {
            self.dirty |= self.loaded;
        }
    }
}

pub(crate) struct Shared {
    hub: Arc<Inner>,
    session: String,
    /// The agent's name in the session, as every op takes it in `agent`.
    agent: String,
    /// Set by `close`: a read or a call still in flight then pushes nothing, so a screen that moved to another agent never hears this one.
    closed: AtomicBool,
    listener: Arc<dyn ConversationListener>,
    state: Mutex<State>,
    /// Serialises pushes so a slow listener never hears an older view after a newer one.
    push: Mutex<()>,
}

impl Shared {
    /// The agent an event names: `agent_name`, or `terminal` from a daemon older than that field.
    fn named(data: &Value) -> Option<&str> {
        data["agent_name"].as_str().or(data["terminal"].as_str())
    }

    fn in_session(&self, data: &Value) -> bool {
        data["session"].as_str().is_some_and(|s| bare(s) == bare(&self.session))
    }

    /// Whether the event is about this agent's conversation. One that names nobody belongs to the conversation only when its first read
    /// named nobody either.
    fn accepts(&self, state: &State, data: &Value) -> bool {
        self.in_session(data) && Self::named(data).map_or(state.nameless, |name| name == self.agent)
    }

    fn route(&self, kind: &str, data: &Value) {
        if !self.in_session(data) || Self::named(data).is_some_and(|name| name != self.agent) {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if let Some(buffer) = state.reading.as_mut() {
            // Whether a nameless event is ours is known once the read answers.
            buffer.push((kind.to_owned(), data.clone()));
        } else if self.accepts(&state, data) {
            state.apply(kind, data.clone());
        }
    }

    /// Pushes the view when something changed since the last push.
    fn flush(&self) {
        if std::mem::take(&mut self.state.lock().unwrap().dirty) {
            self.push();
        }
    }

    fn push(&self) {
        let _order = self.push.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let view = self.state.lock().unwrap().view(&self.session, &self.agent);
        self.listener.on_chat(view);
    }

    fn take_share(&self, share: &Value) {
        self.state.lock().unwrap().take_share(share, &self.session, &self.agent);
    }

    /// Reads which shares of the conversation are live, beside the read of the conversation and never in its way: a list that is slow or
    /// never answers keeps no chat from showing. Its answer applies and pushes when it comes. A daemon older than sharing has no
    /// `share.list`: then none is live, and the messages show as before.
    fn read_shares(self: &Arc<Self>, client: Arc<crate::rpc::RpcClient>) -> tokio::task::JoinHandle<()> {
        let read = self.state.lock().unwrap().list_started();
        let machine = self.session.split_once('/').map_or("local", |(machine, _)| machine).to_owned();
        let shared = Arc::downgrade(self);
        tokio::spawn(async move {
            let reply = client.call("share.list", json!({"machine": machine})).await;
            let Some(shared) = shared.upgrade() else { return };
            shared.state.lock().unwrap().listed(read, reply.ok(), &shared.session, &shared.agent);
            shared.flush();
        })
    }

    /// Reads the conversation and applies it, then the events that came during the read.
    async fn read(self: &Arc<Self>) -> Result<(), HubError> {
        let client = self.hub.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        self.state.lock().unwrap().reading = Some(Vec::new());
        let mut shares = self.read_shares(client.clone());
        let reply = client.call("conversation.show", self.params()).await;
        // A list that answers about as fast as the conversation is in the first push, so the name lines do not pop in a moment later.
        if reply.is_ok() {
            let _ = tokio::time::timeout(LIST_GRACE, &mut shares).await;
        }
        {
            let mut state = self.state.lock().unwrap();
            let buffered = state.reading.take().unwrap_or_default();
            match reply {
                Ok(reply) => {
                    state.replace_all(reply);
                    state.loaded = true;
                    state.dirty = true;
                    for (kind, data) in buffered {
                        if self.accepts(&state, &data) {
                            state.apply(&kind, data);
                        }
                    }
                }
                Err(error) => {
                    // Events that came meanwhile still belong to what the screen already holds.
                    for (kind, data) in buffered {
                        if self.accepts(&state, &data) {
                            state.apply(&kind, data);
                        }
                    }
                    drop(state);
                    self.flush();
                    return Err(error.into());
                }
            }
        }
        self.flush();
        Ok(())
    }

    /// The params every call of this conversation starts from.
    fn params(&self) -> Value {
        json!({"session": self.session, "agent": self.agent})
    }

    async fn call(self: &Arc<Self>, method: &str, params: Value) -> Result<(), RpcError> {
        let client = self.hub.client().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "the hub is not connected"))?;
        let reply = client.call(method, params).await?;
        // The answer is the conversation view without items: the status moves at once, before the event does.
        if reply["status"].is_string() && !reply["items"].is_array() {
            let mut state = self.state.lock().unwrap();
            state.meta = reply;
            state.dirty = true;
        }
        self.flush();
        Ok(())
    }
}

/// What is known of a message after `send`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum SendOutcome {
    /// The chat has the message. The agent may still never get it: its turn then says so in `not_sent`.
    Held,
    /// No answer came, so it may have gone. `shown` is whether the chat has shown it since: if not, nothing else has the words.
    Unanswered { shown: bool },
}

impl SendOutcome {
    /// A message the daemon could not deliver stays in the chat as a not-sent turn, so that failure is the turn's to show.
    fn of(reply: Result<(), RpcError>, shown: impl FnOnce() -> bool) -> Result<SendOutcome, HubError> {
        let Err(error) = reply else { return Ok(SendOutcome::Held) };
        if error.data.detail.as_ref().is_some_and(|detail| detail["not_sent"].is_string()) {
            return Ok(SendOutcome::Held);
        }
        match HubError::from(error) {
            HubError::Failed { kind, .. } if kind == UNANSWERED => Ok(SendOutcome::Unanswered { shown: shown() }),
            error => Err(error),
        }
    }
}

/// An action on a not-sent message that is gone: it is on its way again or was dismissed elsewhere, so there is nothing left to do.
fn gone_is_done(reply: Result<(), RpcError>) -> Result<(), RpcError> {
    reply.or_else(|error| if error.data.kind == ErrorKind::NotFound { Ok(()) } else { Err(error) })
}

/// The open conversations of a hub, told of each event the hub's events connection brings.
#[derive(Default)]
pub(crate) struct Registry {
    open: Mutex<Vec<Weak<Shared>>>,
}

impl Registry {
    fn add(&self, shared: &Arc<Shared>) {
        let mut open = self.open.lock().unwrap();
        open.retain(|w| w.strong_count() > 0);
        open.push(Arc::downgrade(shared));
    }

    fn live(&self) -> Vec<Arc<Shared>> {
        self.open.lock().unwrap().iter().filter_map(Weak::upgrade).collect()
    }

    /// Hands one notice of the events stream to the conversation it is about.
    pub(crate) fn route(&self, notice: &Notice) {
        if notice.method != "event" {
            return;
        }
        let kind = notice.params["type"].as_str().unwrap_or_default();
        if kind == "conversation.item" || kind == "conversation.changed" {
            for shared in self.live() {
                shared.route(kind, &notice.params["data"]);
            }
        } else if kind == "share.changed" {
            for shared in self.live() {
                shared.take_share(&notice.params["data"]["share"]);
            }
        }
    }

    /// Pushes what a batch of notices changed, once per conversation.
    pub(crate) fn flush(&self) {
        for shared in self.live() {
            shared.flush();
        }
    }

    /// Reads every open conversation again: the link was new, or events were lost (`missed`).
    pub(crate) fn reload(&self) {
        for shared in self.live() {
            tokio::spawn(async move {
                let _ = shared.read().await;
            });
        }
    }
}

/// How long a read of the conversation waits for `share.list` after `conversation.show` answered, at most.
const LIST_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

/// The bytes of one `conversation.attach` call: under the daemon's 8 MiB a call, as the desktop's chat sends them.
const ATTACH_PART: usize = 4 * 1024 * 1024;

/// The largest file the phone attaches. The daemon takes 1 GiB in parts (the desktop's limit), but the app holds the whole file in
/// memory to hand it over, which a phone cannot do at that size.
pub const MAX_ATTACHMENT: u64 = 128 * 1024 * 1024;

/// `MAX_ATTACHMENT`, for the app to refuse a file before it reads it.
#[uniffi::export]
pub fn max_attachment_bytes() -> u64 {
    MAX_ATTACHMENT
}

fn too_big(name: &str, len: u64) -> String {
    format!("{name} is {} MB; attachments take files up to {} MB", len.div_ceil(1024 * 1024), MAX_ATTACHMENT / 1024 / 1024)
}

fn send_params(session: &str, agent: &str, text: &str, attachments: &[String]) -> Value {
    let mut params = json!({"session": session, "agent": agent, "text": text});
    if !attachments.is_empty() {
        params["attachments"] = json!(attachments);
    }
    params
}

fn send_again_params(session: &str, agent: &str, turn: &str, held: &Value) -> Value {
    let attachments: Vec<String> = held["attachments"].as_array().into_iter().flatten().filter_map(|path| path.as_str().map(str::to_owned)).collect();
    let mut params = send_params(session, agent, held["text"].as_str().unwrap_or_default(), &attachments);
    params["replaces"] = json!(turn);
    params
}

fn attach_params(session: &str, agent: &str, name: &str, bytes: &[u8], append: Option<&str>) -> Value {
    let mut params = json!({"session": session, "agent": agent, "name": name, "data": base64::engine::general_purpose::STANDARD.encode(bytes)});
    if let Some(path) = append {
        params["append"] = json!(path);
    }
    params
}

#[derive(uniffi::Object)]
pub struct Conversation {
    shared: Arc<Shared>,
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Reads the conversation of agent `agent` of a session (`SessionAgent.name`) and follows it until the object is closed or dropped.
    /// The listener hears the first view before this returns. An agent in its terminal answers a view with `in_chat_view` false and no
    /// turns; the object keeps following, so the view says when the agent switches to the conversation. Fails with `unavailable` while the
    /// hub is not connected and with the daemon's kind otherwise (`not_found` for a session that is gone, `invalid` for an agent that
    /// is not one of its agents or is closed).
    pub async fn open_conversation(&self, session: String, agent: String, listener: Arc<dyn ConversationListener>) -> Result<Arc<Conversation>, HubError> {
        let hub = self.inner();
        let shared =
            Arc::new(Shared { hub: hub.clone(), session, agent, closed: AtomicBool::new(false), listener, state: Mutex::new(State { window: PAGE_TURNS, ..State::default() }), push: Mutex::new(()) });
        // Registered before the read starts, so an event during it is buffered and not lost.
        hub.conversations.add(&shared);
        shared.read().await?;
        Ok(Arc::new(Conversation { shared }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Conversation {
    /// Sends the person's message as the next turn (the agent queues one sent while it works). The item arrives as an event. An error
    /// means that the chat does not have the message.
    pub async fn send(&self, text: String, attachments: Vec<String>) -> Result<SendOutcome, HubError> {
        let shared = &self.shared;
        let before = shared.state.lock().unwrap().times_shown(&text);
        let reply = shared.call("conversation.send", send_params(&shared.session, &shared.agent, &text, &attachments)).await;
        SendOutcome::of(reply, || shared.state.lock().unwrap().times_shown(&text) > before)
    }

    /// Sends a message that was not sent again, in place of its turn. Its files are on the session's machine already.
    pub async fn send_again(&self, turn: String) -> Result<SendOutcome, HubError> {
        let shared = &self.shared;
        let Some(held) = shared.state.lock().unwrap().not_sent(&turn) else { return Ok(SendOutcome::Held) };
        let reply = shared.call("conversation.send", send_again_params(&shared.session, &shared.agent, &turn, &held)).await;
        SendOutcome::of(gone_is_done(reply), || true)
    }

    /// Drops a message that was not sent.
    pub async fn dismiss(&self, turn: String) -> Result<(), HubError> {
        let mut params = self.shared.params();
        params["item"] = json!(turn);
        Ok(gone_is_done(self.shared.call("conversation.dismiss", params).await)?)
    }

    /// Puts a file on the session's machine (`conversation.attach`) and answers its absolute path there, to give `send` as an
    /// attachment. A file over [`ATTACH_PART`] goes in several calls, each after the first appending to the file the first made.
    /// Fails with `invalid` over [`MAX_ATTACHMENT`] and with `unavailable` while the hub is not connected.
    pub async fn attach(&self, name: String, bytes: Vec<u8>) -> Result<String, HubError> {
        if bytes.len() as u64 > MAX_ATTACHMENT {
            return Err(HubError::Failed { kind: "invalid".into(), message: too_big(&name, bytes.len() as u64) });
        }
        let client = self.shared.hub.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        let mut stored: Option<String> = None;
        // `chunks` yields nothing for an empty file, which still needs its one (empty) call.
        let mut parts: Vec<&[u8]> = bytes.chunks(ATTACH_PART).collect();
        if parts.is_empty() {
            parts.push(&[]);
        }
        for part in parts {
            let params = attach_params(&self.shared.session, &self.shared.agent, &name, part, stored.as_deref());
            let reply = client.call("conversation.attach", params).await?;
            let path = reply["path"].as_str().map(str::to_owned).ok_or_else(|| HubError::Failed { kind: "internal".into(), message: format!("{name}: the daemon gave no path") })?;
            // An older daemon ignores `append` and answers a new file for each part.
            if stored.as_ref().is_some_and(|first| *first != path) {
                return Err(HubError::Failed { kind: "invalid".into(), message: format!("{name}: the session's machine runs a ktrl too old to take a file in parts; update it") });
            }
            stored = Some(path);
        }
        Ok(stored.unwrap_or_default())
    }

    /// Asks the agent to stop its turn.
    pub async fn stop(&self) -> Result<(), HubError> {
        Ok(self.shared.call("conversation.interrupt", self.shared.params()).await?)
    }

    /// Sets the model, the effort level or both (`conversation.model`): `model` is a `ChatModel.value`, `effort` a level of the model.
    /// The daemon's kind says why it refused (`conflict` while claude works and an effort is asked, `invalid` for a value it does not list).
    pub async fn set_model(&self, model: Option<String>, effort: Option<String>) -> Result<(), HubError> {
        let mut params = self.shared.params();
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        Ok(self.shared.call("conversation.model", params).await?)
    }

    /// Sets the permission mode (`conversation.mode`): `mode` is a `ChatMode.value`. A working codex answers `conflict`.
    pub async fn set_mode(&self, mode: String) -> Result<(), HubError> {
        let mut params = self.shared.params();
        params["mode"] = json!(mode);
        Ok(self.shared.call("conversation.mode", params).await?)
    }

    /// Moves the agent to its terminal (`conversation.switch`) and sends it `command` there once it is ready:
    /// a command only the terminal runs, a `ChatCommandKind::Terminal`. A working agent answers `conflict`.
    pub async fn run_in_terminal(&self, command: String) -> Result<(), HubError> {
        let mut params = self.shared.params();
        params["view"] = json!("terminal");
        params["send"] = json!(command);
        Ok(self.shared.call("conversation.switch", params).await?)
    }

    /// Reads the conversation again.
    pub async fn reload(&self) -> Result<(), HubError> {
        self.shared.read().await
    }
}

#[uniffi::export]
impl Conversation {
    /// The screen state as last pushed.
    pub fn view(&self) -> ChatView {
        self.shared.state.lock().unwrap().view(&self.shared.session, &self.shared.agent)
    }

    /// Widens the window by a page of older turns and pushes the view.
    pub fn show_earlier(&self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.widen();
            state.dirty = true;
        }
        self.shared.flush();
    }

    /// Stops following. The object may be dropped after. A read or a call still in flight pushes nothing more.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        let mut open = self.shared.hub.conversations.open.lock().unwrap();
        open.retain(|w| w.upgrade().is_some_and(|s| !Arc::ptr_eq(&s, &self.shared)));
    }
}

#[cfg(test)]
mod tests {
    use super::State;
    use serde_json::{Value, json};

    fn share(id: &str, state: &str) -> Value {
        json!({"id": id, "machine": "local", "session": "s-1", "agent": "claude", "state": state})
    }

    fn live(state: &State) -> Vec<&str> {
        state.live_shares.iter().map(String::as_str).collect()
    }

    fn loaded() -> State {
        State { loaded: true, ..State::default() }
    }

    #[test]
    fn a_share_that_changes_while_the_list_is_on_its_way_applies_at_once_and_wins_over_the_list() {
        let mut state = loaded();
        let read = state.list_started();
        state.take_share(&share("sh-2", "live"), "local/s-1", "claude");
        assert_eq!(live(&state), ["sh-2"], "a change never waits on the list");
        state.take_share(&share("sh-1", "ended"), "local/s-1", "claude");
        state.take_share(&share("sh-9", "live"), "local/s-2", "claude");
        state.dirty = false;
        state.listed(read, Some(json!({"shares": [share("sh-1", "live")]})), "local/s-1", "claude");
        assert_eq!(live(&state), ["sh-2"], "the end that came while the list was read is newer than the list");
        assert!(!state.dirty && state.changed_since_list.is_none(), "nothing moved, so nothing to push");
    }

    #[test]
    fn the_answer_of_an_older_list_read_changes_nothing() {
        let mut state = loaded();
        let older = state.list_started();
        let newer = state.list_started();
        state.listed(newer, Some(json!({"shares": []})), "local/s-1", "claude");
        state.listed(older, Some(json!({"shares": [share("sh-1", "live")]})), "local/s-1", "claude");
        assert!(state.live_shares.is_empty());
    }

    #[test]
    fn a_list_that_fails_on_a_read_again_drops_the_shares_an_earlier_read_saw() {
        let mut state = loaded();
        let read = state.list_started();
        state.listed(read, Some(json!({"shares": [share("sh-1", "live")]})), "local/s-1", "claude");
        assert_eq!(live(&state), ["sh-1"]);
        let read = state.list_started();
        state.listed(read, None, "local/s-1", "claude");
        assert!(state.live_shares.is_empty());
    }

    #[test]
    fn a_list_before_the_first_read_of_the_conversation_pushes_nothing() {
        let mut state = State::default();
        let read = state.list_started();
        state.listed(read, Some(json!({"shares": [share("sh-1", "live")]})), "local/s-1", "claude");
        assert_eq!((live(&state), state.dirty), (vec!["sh-1"], false), "the first push carries it");
    }
}
