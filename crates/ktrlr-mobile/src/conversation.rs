//! One open conversation: reads a session's `conversation.show`, follows its `conversation.item` and `conversation.changed` events
//! through the hub's events connection, and pushes a [`ChatView`] to the screen after each batch of changes. It also sends a
//! message and stops the turn. Nothing is queued: a call made while the hub is away fails with `unavailable`.
//!
//! The daemon has no paging for a conversation, so the whole item list is read once and the older turns are held back here:
//! the view shows the last [`PAGE_TURNS`] and `show_earlier` widens the window.

use crate::chat::{self, ChatTurn, ChatView, PAGE_TURNS};
use crate::hub::{Hub, Inner};
use crate::model::HubError;
use crate::needs_you;
use crate::rpc::Notice;
use serde_json::{Value, json};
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
        self.meta = reply;
    }

    fn apply(&mut self, kind: &str, mut data: Value) {
        match kind {
            "conversation.item" => self.put(data["item"].take()),
            // The agent's own record replaced the conversation: the event carries every item.
            _ if data["items"].is_array() => self.replace_all(data),
            _ => self.meta = data,
        }
        self.dirty = true;
    }

    fn view(&self, session: &str) -> ChatView {
        let turns: Vec<&ChatTurn> = self.items.iter().filter_map(|i| i.turn.as_ref()).collect();
        let raws: Vec<Value> = self.items.iter().filter(|i| i.raw["tool"]["status"] == "asking").map(|i| i.raw.clone()).collect();
        chat::view_of(session, &self.meta, &turns, self.window, &needs_you::decode_requests_in(&raws))
    }
}

pub(crate) struct Shared {
    hub: Arc<Inner>,
    session: String,
    listener: Arc<dyn ConversationListener>,
    state: Mutex<State>,
    /// Serialises pushes so a slow listener never hears an older view after a newer one.
    push: Mutex<()>,
}

impl Shared {
    fn matches(&self, data: &Value) -> bool {
        data["terminal"].is_null() && data["session"].as_str().is_some_and(|s| bare(s) == bare(&self.session))
    }

    fn route(&self, kind: &str, data: &Value) {
        if !self.matches(data) {
            return;
        }
        let mut state = self.state.lock().unwrap();
        match state.reading.as_mut() {
            Some(buffer) => buffer.push((kind.to_owned(), data.clone())),
            None => state.apply(kind, data.clone()),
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
        let view = self.state.lock().unwrap().view(&self.session);
        self.listener.on_chat(view);
    }

    /// Reads the conversation and applies it, then the events that came during the read.
    async fn read(self: &Arc<Self>) -> Result<(), HubError> {
        let client = self.hub.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        self.state.lock().unwrap().reading = Some(Vec::new());
        let reply = client.call("conversation.show", json!({"session": self.session})).await;
        {
            let mut state = self.state.lock().unwrap();
            let buffered = state.reading.take().unwrap_or_default();
            match reply {
                Ok(reply) => {
                    state.replace_all(reply);
                    state.loaded = true;
                    state.dirty = true;
                    for (kind, data) in buffered {
                        state.apply(&kind, data);
                    }
                }
                Err(error) => {
                    // Events that came meanwhile still belong to what the screen already holds.
                    for (kind, data) in buffered {
                        state.apply(&kind, data);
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

    async fn call(self: &Arc<Self>, method: &str, params: Value) -> Result<(), HubError> {
        let client = self.hub.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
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

/// Standard alphabet with padding, as `conversation.attach` reads it. Written here because the core has no base64 crate and a
/// file part is the only thing it encodes.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let word = (u32::from(group[0]) << 16) | (u32::from(*group.get(1).unwrap_or(&0)) << 8) | u32::from(*group.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= group.len() {
                out.push(ALPHABET[(word >> shift & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn send_params(session: &str, text: &str, attachments: &[String]) -> Value {
    let mut params = json!({"session": session, "text": text});
    if !attachments.is_empty() {
        params["attachments"] = json!(attachments);
    }
    params
}

fn attach_params(session: &str, name: &str, bytes: &[u8], append: Option<&str>) -> Value {
    let mut params = json!({"session": session, "name": name, "data": base64(bytes)});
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
    /// Reads a session's conversation and follows it until the object is closed or dropped. The listener hears the first view
    /// before this returns. A session in the terminal view answers a view with `in_chat_view` false and no turns; the
    /// object keeps following, so the view says when the session switches to the conversation. Fails with `unavailable` while the
    /// hub is not connected and with the daemon's kind otherwise (`not_found` for a session that is gone).
    pub async fn open_conversation(&self, session: String, listener: Arc<dyn ConversationListener>) -> Result<Arc<Conversation>, HubError> {
        let hub = self.inner();
        let shared = Arc::new(Shared { hub: hub.clone(), session, listener, state: Mutex::new(State { window: PAGE_TURNS, ..State::default() }), push: Mutex::new(()) });
        // Registered before the read starts, so an event during it is buffered and not lost.
        hub.conversations.add(&shared);
        shared.read().await?;
        Ok(Arc::new(Conversation { shared }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Conversation {
    /// Sends the person's message as the next turn (the agent queues one sent while it works). The item arrives as an event.
    pub async fn send(&self, text: String, attachments: Vec<String>) -> Result<(), HubError> {
        self.shared.call("conversation.send", send_params(&self.shared.session, &text, &attachments)).await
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
            let params = attach_params(&self.shared.session, &name, part, stored.as_deref());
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
        self.shared.call("conversation.interrupt", json!({"session": self.shared.session})).await
    }

    /// Sets the model, the effort level or both (`conversation.model`): `model` is a `ChatModel.value`, `effort` a level of the model.
    /// The daemon's kind says why it refused (`conflict` while claude works and an effort is asked, `invalid` for a value it does not list).
    pub async fn set_model(&self, model: Option<String>, effort: Option<String>) -> Result<(), HubError> {
        let mut params = json!({"session": self.shared.session});
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        self.shared.call("conversation.model", params).await
    }

    /// Sets the permission mode (`conversation.mode`): `mode` is a `ChatMode.value`. A working codex answers `conflict`.
    pub async fn set_mode(&self, mode: String) -> Result<(), HubError> {
        self.shared.call("conversation.mode", json!({"session": self.shared.session, "mode": mode})).await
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
        self.shared.state.lock().unwrap().view(&self.shared.session)
    }

    /// Widens the window by a page of older turns and pushes the view.
    pub fn show_earlier(&self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.window += PAGE_TURNS;
            state.dirty = true;
        }
        self.shared.flush();
    }

    /// Stops following. The object may be dropped after.
    pub fn close(&self) {
        let mut open = self.shared.hub.conversations.open.lock().unwrap();
        open.retain(|w| w.upgrade().is_some_and(|s| !Arc::ptr_eq(&s, &self.shared)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_vectors() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
    }
}
