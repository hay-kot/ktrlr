//! The prompt queue above the composer (t-3d4ww2ce): what the person queued while the agent works, one row each,
//! with Edit, Send now and Remove, in the order the daemon sends them. The daemon holds the queue and its order
//! (`conversation.queue*`); this module draws the view's `queue` and sends what the person does to it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::{ConversationView, space};
use crate::conversation_attachments as attach;
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, sidebar_icons, tokens};

/// The most rows the strip shows before it scrolls.
const VISIBLE_ROWS: f32 = 5.0;

/// The daemon call, which a test answers for its own session.
pub(super) fn call(method: &str, params: Value) -> Result<Value, RpcError> {
    #[cfg(test)]
    if let Some(answer) = fake::answer(method, &params) {
        return answer;
    }
    daemon::call(method, params)
}

/// One queued prompt, as the view lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Queued {
    pub id: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub seq: i64,
    /// The guest whose message it is, as the daemon names it.
    pub from: Option<super::senders::Sender>,
}

impl Queued {
    /// What the row says: the first line of the text, else how many files it carries.
    pub fn label(&self) -> String {
        let first = self.text.lines().map(str::trim).find(|line| !line.is_empty());
        match (first, self.attachments.len()) {
            (Some(line), _) => line.to_owned(),
            (None, 1) => "1 file".to_owned(),
            (None, n) => format!("{n} files"),
        }
    }
}

/// The view's queue, in the order the daemon sends it.
pub(super) fn items(view: &Value) -> Vec<Queued> {
    let mut queued: Vec<Queued> = view["queue"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(Queued {
                id: item["id"].as_str()?.to_owned(),
                text: item["text"].as_str().unwrap_or_default().to_owned(),
                attachments: item["attachments"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
                seq: item["seq"].as_i64().unwrap_or_default(),
                from: Some(super::senders::sender_of(item)).filter(|sender| *sender != super::senders::Sender::Host),
            })
        })
        .collect();
    queued.sort_by_key(|q| q.seq);
    queued
}

/// The queue as the strip draws it: in the order a move just asked for, until the daemon answers it. An order that no
/// longer names the same prompts (one went out meanwhile) is dropped.
fn shown(queued: Vec<Queued>, order: Option<&[String]>) -> Vec<Queued> {
    let Some(order) = order else { return queued };
    let same = order.len() == queued.len() && queued.iter().all(|q| order.contains(&q.id));
    if !same {
        return queued;
    }
    order.iter().filter_map(|id| queued.iter().find(|q| q.id == *id).cloned()).collect()
}

/// What Enter and the queue key do with the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Send,
    Queue,
}

/// The queue key (Cmd+Enter) queues while a turn runs; with the agent idle there is nothing to wait for, so it sends.
pub(super) fn route(queue_key: bool, turn_runs: bool) -> Route {
    if queue_key && turn_runs { Route::Queue } else { Route::Send }
}

/// The key that queues, as the composer's own binding names it.
fn queue_chord() -> &'static str {
    // The composer binds the platform's secondary modifier (Cmd on a Mac, Ctrl elsewhere).
    if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" }
}

/// What Enter does while a turn runs, from the view's `steer`. An agent that has not said (not started) waits for the
/// turn's end, as one with no steer does.
fn enter_words(view: &Value) -> &'static str {
    if view["steer"] == "native" { "Steer this turn" } else { "Send after this turn" }
}

/// The send button's tooltip while a turn runs.
pub(super) fn send_tip(view: &Value) -> Option<String> {
    super::interruptible(view).then(|| format!("{} (Enter) \u{b7} Queue ({})", enter_words(view), queue_chord()))
}

/// The composer's placeholder: the usual words, and while a turn runs what Enter and the queue key do.
pub(super) fn placeholder(view: &Value) -> String {
    let Some(agent) = view["agent"].as_str().filter(|a| !a.is_empty()).filter(|_| super::interruptible(view)) else { return super::placeholder_words(view) };
    let enter = if view["steer"] == "native" { "steers" } else { "sends after this turn" };
    format!("Message {}. Enter {enter}, {} queues", crate::programs::name(agent), queue_chord())
}

/// The `conversation.queue` params for a message and the paths its files have on the session's machine.
pub(super) fn params(id: &str, text: &str, uploaded: &[String]) -> Value {
    let mut params = json!({ "id": id, "text": text });
    if !uploaded.is_empty() {
        params["attachments"] = json!(uploaded);
    }
    params
}

/// A made-up id in the layout of a UUID v4. `RandomState` is seeded by the OS for each hasher, which is all an id that
/// need not be secret asks for.
fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let (a, b) = (random(), random());
    format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, 0x8000 | ((b >> 48) & 0x3fff), b & 0xffff_ffff_ffff)
}

/// What an edit brings back into the composer: the words after what is already typed, a blank line between.
fn merged(typed: &str, returned: &str) -> String {
    if typed.trim().is_empty() { returned.to_owned() } else { format!("{}\n\n{returned}", typed.trim_end()) }
}

/// The ids with the one at `from` moved to `to`.
fn moved(ids: &[String], from: usize, to: usize) -> Vec<String> {
    let mut order = ids.to_vec();
    let id = order.remove(from);
    order.insert(to, id);
    order
}

/// The order after `id` steps one place up or down, none at the end of the list.
fn stepped(ids: &[String], id: &str, up: bool) -> Option<Vec<String>> {
    let at = ids.iter().position(|i| i == id)?;
    let to = if up { at.checked_sub(1)? } else { (at + 1 < ids.len()).then_some(at + 1)? };
    Some(moved(ids, at, to))
}

/// The order after `dragged` drops on `target`: it takes the target's place, so it lands after a row it came from
/// above and before one it came from below. None when nothing changes.
fn dropped(ids: &[String], dragged: &str, target: &str) -> Option<Vec<String>> {
    let (from, to) = (ids.iter().position(|i| i == dragged)?, ids.iter().position(|i| i == target)?);
    (from != to).then(|| moved(ids, from, to))
}

/// What a key does on a focused row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKey {
    /// Alt+Up (`true`) or Alt+Down.
    Step(bool),
    Edit,
    Remove,
}

fn row_key(keystroke: &Keystroke) -> Option<RowKey> {
    let m = &keystroke.modifiers;
    if m.control || m.platform || m.shift || m.function {
        return None;
    }
    match (keystroke.key.as_str(), m.alt) {
        ("up", true) => Some(RowKey::Step(true)),
        ("down", true) => Some(RowKey::Step(false)),
        ("enter", false) => Some(RowKey::Edit),
        ("delete", false) => Some(RowKey::Remove),
        _ => None,
    }
}

/// The three things a row does to its prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAction {
    Edit,
    SendNow,
    Remove,
}

impl RowAction {
    /// Edit takes the prompt out of the queue, as Remove does, and the answer carries its words.
    fn method(self) -> &'static str {
        match self {
            RowAction::Edit | RowAction::Remove => "conversation.queue_remove",
            RowAction::SendNow => "conversation.queue_send",
        }
    }
}

/// The files that Edit puts back are already on the session's machine, so sending them again skips the upload.
pub(super) fn upload_all(session: &str, paths: &[PathBuf], there: &HashSet<PathBuf>) -> Result<Vec<String>, RpcError> {
    paths.iter().map(|path| if there.contains(path) { Ok(path.to_string_lossy().into_owned()) } else { attach::upload(session, path).map_err(|e| RpcError::new(ErrorKind::Invalid, e)) }).collect()
}

/// The strip's own state; the queue itself is the view's.
#[derive(Default)]
pub(super) struct Strip {
    /// Cmd+Enter was pressed: the next render queues or sends, as Enter's `pending_send` does.
    pub wants_queue: bool,
    /// Rows whose call is on its way: they take no second click.
    busy: HashSet<String>,
    /// The order a move asked for, shown until the daemon answers it.
    order: Option<Vec<String>>,
    moving: u32,
    /// Paths that Edit put back in the composer, which are on the session's machine already.
    pub there: HashSet<PathBuf>,
    focus: RefCell<HashMap<String, FocusHandle>>,
}

impl Strip {
    /// A row's focus handle: Tab reaches the row, and Alt+Up and Alt+Down move it while it holds the keyboard.
    pub fn handle(&self, id: &str, cx: &App) -> FocusHandle {
        self.focus.borrow_mut().entry(id.to_owned()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    fn focused(&self, window: &Window) -> Option<String> {
        self.focus.borrow().iter().find(|(_, handle)| handle.is_focused(window)).map(|(id, _)| id.clone())
    }
}

/// A row in hand: dropping it on another row of the strip moves it. A type of its own, so no other drop target takes it.
#[derive(Clone)]
struct QueueDrag {
    id: String,
    from: usize,
    label: SharedString,
    width: Option<Pixels>,
}

impl Render for QueueDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let held = div()
            .debug_selector(|| "conversation-queue-drag".into())
            .flex()
            .items_center()
            .h(z(tokens::size::ROW))
            .px(z(ROW_PAD))
            .rounded(z(tokens::radius::LG))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("foreground"))
            .when_some(self.width, |d, w| d.w(w))
            .child(div().min_w_0().truncate().child(self.label.clone()));
        ui::lifted_row(held)
    }
}

const ROW_PAD: f32 = 8.0;

impl ConversationView {
    /// Whether a turn runs, as the daemon's view says.
    fn turn_runs(&self) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| super::interruptible(&c.view)))
    }

    /// The queue's ids in the order the strip shows them.
    fn shown_ids(&self) -> Vec<String> {
        let queued = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| items(&c.view))).unwrap_or_default();
        shown(queued, self.queue.order.as_deref()).into_iter().map(|q| q.id).collect()
    }

    /// Cmd+Enter: queues the composer while a turn runs, else sends it.
    pub(super) fn queue_or_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat_target().is_some() {
            return self.send(window, cx);
        }
        match route(true, self.turn_runs()) {
            Route::Queue => self.queue_composer(window, cx),
            Route::Send => self.send(window, cx),
        }
    }

    /// Queues the composer's words, quotes and files. A ! command and a command only the terminal runs act at once, so
    /// they go the way Enter takes them.
    fn queue_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.composer.read(cx);
        let message = crate::tasks_view::without_newline_before(&field.value(), field.cursor()).trim().to_owned();
        if message.is_empty() && self.files.is_empty() && self.quotes.is_empty() {
            return;
        }
        let acts_at_once = super::shell_command(&message).is_some()
            || (self.quotes.is_empty()
                && daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| crate::conversation_completions::terminal_command(&c.view["commands"], &message))).is_some());
        if acts_at_once {
            return self.send(window, cx);
        }
        self.history.reset();
        self.unknown_warned = None;
        let quoted = self.take_quotes(cx);
        self.composer.update(cx, |s, cx| s.set_value("", window, cx));
        let paths: Vec<PathBuf> = self.files.take().into_iter().map(|chip| chip.path).collect();
        self.file_thumbs.clear();
        self.keep_draft(cx);
        self.queue_with_files(message, quoted, paths, window, cx);
    }

    /// Sends the files to the session's machine, then queues the quotes and the typed text with the files' paths there.
    /// A failure puts the text, the quote cards and the chips back, unless the queue or the chat has the message.
    fn queue_with_files(&mut self, typed: String, quoted: Vec<(String, String)>, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let (id, message) = (new_id(), super::quotes::message(&quoted, &typed));
        let session = self.session.clone();
        let shown_before = self.times_shown(&message);
        let base = self.params(json!({}));
        let saving: Vec<_> = paths.iter().filter_map(|path| self.saving.get(path).cloned()).collect();
        let there = self.queue.there.clone();
        cx.spawn_in(window, async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn({
                    let (id, message, paths) = (id.clone(), message.clone(), paths.clone());
                    async move {
                        for saved in saving {
                            let _ = saved.recv().await;
                        }
                        let uploaded = upload_all(&session, &paths, &there)?;
                        let mut params = params(&id, &message, &uploaded);
                        for field in ["session", "agent", "terminal"] {
                            if let Some(name) = base.get(field) {
                                params[field] = name.clone();
                            }
                        }
                        call("conversation.queue", params)
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let held = this.times_shown(&message) > shown_before || this.queued(&id);
                if reply.as_ref().is_err_and(|e| super::words_are_lost(e, held)) {
                    this.restore(typed, quoted, paths, window, cx);
                }
                this.take_reply(reply, cx);
            });
        })
        .detach();
    }

    fn queued(&self, id: &str) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| items(&c.view).iter().any(|q| q.id == id)))
    }

    /// Edit, Send now or Remove on one row. The row takes no second click until the daemon answers.
    fn queue_row_action(&mut self, id: &str, action: RowAction, window: &mut Window, cx: &mut Context<Self>) {
        if !self.queue.busy.insert(id.to_owned()) {
            return;
        }
        let params = self.params(json!({ "id": id }));
        let row = id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { call(action.method(), params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.queue.busy.remove(&row);
                match reply {
                    // The daemon already sent or dropped the prompt.
                    Err(e) if e.data.kind == ErrorKind::NotFound => cx.notify(),
                    Err(e) => this.take_reply(Err(e), cx),
                    Ok(mut view) => {
                        let removed = view.as_object_mut().and_then(|fields| fields.remove("removed"));
                        if let Some(removed) = removed.filter(|_| action == RowAction::Edit) {
                            this.put_back(&removed, window, cx);
                        }
                        this.take_reply(Ok(view), cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts a prompt that Edit took out of the queue back in the composer, after what is typed there.
    fn put_back(&mut self, removed: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let text = merged(&self.composer.read(cx).value(), removed["text"].as_str().unwrap_or_default());
        let end = text.len();
        self.composer.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.set_selected_range(end..end, cx);
        });
        let paths: Vec<PathBuf> = removed["attachments"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(PathBuf::from)).collect();
        self.queue.there.extend(paths.iter().cloned());
        self.keep_files(paths, cx);
        self.composer_changed(cx);
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Asks the daemon for a new order, which the strip shows meanwhile.
    fn reorder(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        self.queue.order = Some(order.clone());
        self.queue.moving += 1;
        let params = self.params(json!({ "ids": order }));
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { call("conversation.queue_move", params) }).await;
            let _ = this.update(cx, |this, cx| {
                this.queue.moving -= 1;
                if this.queue.moving == 0 {
                    this.queue.order = None;
                }
                this.take_reply(reply, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn drop_queue_row(&mut self, drag: &QueueDrag, target: &str, cx: &mut Context<Self>) {
        if let Some(order) = dropped(&self.shown_ids(), &drag.id, target) {
            self.reorder(order, cx);
        }
    }

    /// A key while a row holds the keyboard: Alt+Up and Alt+Down move it, Enter edits it, Delete removes it. Answers whether
    /// the row took the key.
    pub(super) fn queue_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.queue.focused(window) else { return false };
        let Some(key) = row_key(keystroke) else { return false };
        match key {
            RowKey::Step(up) => {
                if let Some(order) = stepped(&self.shown_ids(), &id, up) {
                    self.reorder(order, cx);
                }
            }
            RowKey::Edit => self.queue_row_action(&id, RowAction::Edit, window, cx),
            RowKey::Remove => self.queue_row_action(&id, RowAction::Remove, window, cx),
        }
        true
    }

    /// The strip above the composer: a row for each queued prompt. It takes room only while it has rows.
    pub(super) fn queue_strip(&self, view: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let queued = shown(items(view), self.queue.order.as_deref());
        self.queue.focus.borrow_mut().retain(|id, _| queued.iter().any(|q| q.id == *id));
        if queued.is_empty() {
            return None;
        }
        let turn_runs = super::interruptible(view);
        let send_tip = if turn_runs && view["steer"] != "native" { "Send next, when this turn ends" } else { "Send now" };
        let rows: Vec<AnyElement> = queued.iter().enumerate().map(|(at, item)| self.queue_row(at, item, send_tip, cx)).collect();
        let cap = tokens::size::ROW * VISIBLE_ROWS + space::TIGHT * (VISIBLE_ROWS - 1.0);
        Some(
            div()
                .id("conversation-queue")
                .debug_selector(|| "conversation-queue".into())
                .flex_none()
                .flex()
                .flex_col()
                .gap(z(space::TIGHT))
                .max_h(z(cap))
                .overflow_y_scroll()
                .children(rows)
                .into_any_element(),
        )
    }

    fn queue_row(&self, at: usize, item: &Queued, send_tip: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let id = item.id.clone();
        let busy = self.queue.busy.contains(&id);
        let label = item.label();
        let full = item.text.trim().to_owned();
        let focus = self.queue.handle(&id, cx);
        let action = |glyph: Icon, name: &'static str, tip: &'static str, what: RowAction, cx: &mut Context<Self>| {
            let target = id.clone();
            sidebar_icons::row_button(SharedString::from(format!("conversation-queue-{name}-{id}")), glyph)
                .debug_selector({
                    let selector = format!("conversation-queue-{name}-{id}");
                    move || selector.clone()
                })
                .tooltip(ui::tip(tip))
                .on_click(cx.listener(move |this, _, window, cx| this.queue_row_action(&target, what, window, cx)))
        };
        let (edit, send, remove) =
            (action(Icon::Pencil, "edit", "Edit", RowAction::Edit, cx), action(Icon::Send, "send", send_tip, RowAction::SendNow, cx), action(Icon::Close, "remove", "Remove", RowAction::Remove, cx));
        let drag = QueueDrag { id: id.clone(), from: at, label: label.clone().into(), width: None };
        let (anchors, anchor, target) = (self.anchors.clone(), format!("conversation-queue-grip-{id}"), id.clone());
        div()
            .id(SharedString::from(format!("conversation-queue-row-{id}")))
            .debug_selector({
                let selector = format!("conversation-queue-row-{id}");
                move || selector.clone()
            })
            .track_focus(&focus)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .h(z(tokens::size::ROW))
            .px(z(ROW_PAD))
            .rounded(z(tokens::radius::LG))
            .bg(tokens::tint(c("foreground"), tokens::Tint::Wash))
            .focus_visible(|s| s.bg(c("hover")))
            .when(busy, |d| d.opacity(tokens::fade::DISABLED))
            .child(self.anchors.track(anchor.clone()))
            .children(item.from.as_ref().map(|from| super::senders::queued_tile(&id, &super::senders::who(from, &self.viewer()))))
            .child(
                div()
                    .id(SharedString::from(format!("conversation-queue-text-{id}")))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("muted"))
                    .child(label)
                    .when(!full.is_empty() && full != item.label(), |d| d.tooltip(ui::tip(full))),
            )
            .child(div().flex().flex_none().items_center().child(edit).child(send).child(remove))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = anchors.bounds(&anchor).map(|b| b.size.width);
                cx.new(|_| QueueDrag { width, ..drag.clone() })
            })
            .drag_over::<QueueDrag>(move |style, drag, _, _| {
                let line = c(crate::settings::DRAG);
                match drag.from.cmp(&at) {
                    std::cmp::Ordering::Greater => style.border_t_2().border_color(line),
                    std::cmp::Ordering::Less => style.border_b_2().border_color(line),
                    std::cmp::Ordering::Equal => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &QueueDrag, _, cx| this.drop_queue_row(drag, &target, cx)))
            .into_any_element()
    }
}

/// Answers the daemon's calls in a test, for the session whose params name it.
#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Answer = Arc<dyn Fn(&str, &Value) -> Result<Value, RpcError> + Send + Sync>;

    struct Fake {
        calls: Vec<(String, Value)>,
        answer: Answer,
    }

    static FAKES: Mutex<Option<HashMap<String, Fake>>> = Mutex::new(None);

    pub fn install(session: &str, answer: impl Fn(&str, &Value) -> Result<Value, RpcError> + Send + Sync + 'static) {
        FAKES.lock().unwrap().get_or_insert_default().insert(session.to_owned(), Fake { calls: Vec::new(), answer: Arc::new(answer) });
    }

    pub fn calls(session: &str) -> Vec<(String, Value)> {
        FAKES.lock().unwrap().as_ref().and_then(|fakes| fakes.get(session)).map(|f| f.calls.clone()).unwrap_or_default()
    }

    pub(super) fn answer(method: &str, params: &Value) -> Option<Result<Value, RpcError>> {
        let mut fakes = FAKES.lock().unwrap();
        let fake = fakes.as_mut()?.get_mut(params["session"].as_str()?)?;
        fake.calls.push((method.to_owned(), params.clone()));
        let answer = fake.answer.clone();
        drop(fakes);
        Some(answer(method, params))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The glob above brings gpui's `test` attribute, which `#[test]` would then pick.
    use core::prelude::v1::test;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
    use gpui_base::input::InputEvent;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn queued(id: &str, text: &str, seq: i64) -> Queued {
        Queued { id: id.to_owned(), text: text.to_owned(), attachments: Vec::new(), seq, from: None }
    }

    #[test]
    fn the_queue_key_queues_only_while_a_turn_runs() {
        assert_eq!(route(true, true), Route::Queue);
        assert_eq!(route(true, false), Route::Send, "an idle agent has nothing to wait for");
        assert_eq!(route(false, true), Route::Send, "Enter sends in a turn, and the daemon steers or holds");
        assert_eq!(route(false, false), Route::Send);
    }

    #[test]
    fn a_row_says_the_first_line_of_the_words_or_how_many_files() {
        assert_eq!(queued("a", "\n  Fix the cache  \nthen the tests", 1).label(), "Fix the cache");
        let files = |n: usize| Queued { attachments: vec!["/srv/a.png".to_owned(); n], ..queued("a", "  ", 1) };
        assert_eq!((files(1).label(), files(3).label()), ("1 file".to_owned(), "3 files".to_owned()));
    }

    #[test]
    fn the_view_lists_its_queue_by_seq_and_a_move_in_flight_reorders_it() {
        let view = json!({"queue": [{"id": "b", "text": "two", "seq": 9}, {"id": "a", "text": "one", "attachments": ["/srv/x.txt"], "seq": 3}, {"text": "no id", "seq": 1}]});
        let queue = items(&view);
        assert_eq!(queue.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "oldest first, and a row with no id is skipped");
        assert_eq!(queue[0].attachments, ["/srv/x.txt"]);
        let order = ids(&["b", "a"]);
        assert_eq!(shown(queue.clone(), Some(&order)).iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        let stale = ids(&["b", "a", "gone"]);
        assert_eq!(shown(queue.clone(), Some(&stale)), queue, "an order for other prompts is not shown");
        assert_eq!(items(&json!({})), Vec::<Queued>::new());
    }

    #[test]
    fn a_drop_or_a_step_gives_the_full_new_order() {
        let queue = ids(&["a", "b", "c", "d"]);
        assert_eq!(dropped(&queue, "d", "a"), Some(ids(&["d", "a", "b", "c"])), "up: before the row it lands on");
        assert_eq!(dropped(&queue, "a", "c"), Some(ids(&["b", "c", "a", "d"])), "down: after it");
        assert_eq!(dropped(&queue, "b", "b"), None);
        assert_eq!(dropped(&queue, "b", "gone"), None);
        assert_eq!(stepped(&queue, "c", true), Some(ids(&["a", "c", "b", "d"])));
        assert_eq!(stepped(&queue, "c", false), Some(ids(&["a", "b", "d", "c"])));
        assert_eq!((stepped(&queue, "a", true), stepped(&queue, "d", false), stepped(&queue, "x", true)), (None, None, None), "the ends stay");
    }

    #[test]
    fn edit_puts_the_words_after_what_is_typed_with_a_blank_line_between() {
        assert_eq!(merged("", "queued words"), "queued words");
        assert_eq!(merged("  \n", "queued words"), "queued words");
        assert_eq!(merged("typed so far\n", "queued words"), "typed so far\n\nqueued words");
    }

    #[test]
    fn the_hint_follows_the_views_steer() {
        let turn = |steer: Option<&str>| {
            let mut view = json!({"view": "conversation", "agent": "claude", "status": "working", "commands": []});
            if let Some(steer) = steer {
                view["steer"] = json!(steer);
            }
            view
        };
        let chord = queue_chord();
        assert_eq!(send_tip(&turn(Some("native"))), Some(format!("Steer this turn (Enter) \u{b7} Queue ({chord})")));
        assert_eq!(send_tip(&turn(Some("after_turn"))), Some(format!("Send after this turn (Enter) \u{b7} Queue ({chord})")));
        assert_eq!(send_tip(&turn(None)), send_tip(&turn(Some("after_turn"))), "an agent that has not started waits for the turn's end");
        assert_eq!(placeholder(&turn(Some("native"))), format!("Message Claude. Enter steers, {chord} queues"));
        assert_eq!(placeholder(&turn(None)), format!("Message Claude. Enter sends after this turn, {chord} queues"));
        let idle = json!({"view": "conversation", "agent": "claude", "status": "idle", "steer": "native", "commands": []});
        assert_eq!((send_tip(&idle), placeholder(&idle)), (None, "Message Claude. @ files, / commands, ! shell".to_owned()), "idle shows the usual words");
    }

    #[test]
    fn a_queue_call_names_the_id_the_words_and_the_files_on_the_machine() {
        assert_eq!(params("k1", "Fix it", &[]), json!({"id": "k1", "text": "Fix it"}));
        assert_eq!(params("k1", "", &["/srv/a.png".to_owned()]), json!({"id": "k1", "text": "", "attachments": ["/srv/a.png"]}));
        let (one, two) = (new_id(), new_id());
        assert_ne!(one, two);
        let parts: Vec<&str> = one.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4') && one.chars().all(|ch| ch == '-' || ch.is_ascii_hexdigit()), "{one}");
    }

    #[test]
    fn a_focused_row_takes_alt_arrows_enter_and_delete_only() {
        let key = |text: &'static str| row_key(&Keystroke::parse(text).unwrap());
        assert_eq!((key("alt-up"), key("alt-down")), (Some(RowKey::Step(true)), Some(RowKey::Step(false))));
        assert_eq!((key("enter"), key("delete"), key("backspace")), (Some(RowKey::Edit), Some(RowKey::Remove), None), "Backspace is for text: a focused row keeps it");
        assert_eq!((key("up"), key("shift-alt-up"), key("cmd-enter"), key("a")), (None, None, None, None));
    }

    const AGENT: &str = "claude";

    fn view_json(status: &str, steer: Option<&str>, queue: &[(&str, &str)]) -> Value {
        let queue: Vec<Value> = queue.iter().enumerate().map(|(n, (id, text))| json!({"id": id, "text": text, "seq": n as i64 + 1})).collect();
        let mut view = json!({"view": "conversation", "agent": AGENT, "status": status, "items": [], "queue": queue});
        if let Some(steer) = steer {
            view["steer"] = json!(steer);
        }
        view
    }

    /// Answers the queue ops as the daemon does: the view with the queue it would hold.
    fn daemon_answers(session: &str) {
        fake::install(session, |method, params| {
            let mut view = view_json("working", Some("native"), &[]);
            match method {
                "conversation.queue" => view["queue"] = json!([{"id": params["id"], "text": params["text"], "seq": 1}]),
                "conversation.queue_move" => view["queue"] = params["ids"].as_array().unwrap().iter().enumerate().map(|(n, id)| json!({"id": id, "text": "x", "seq": n as i64 + 1})).collect(),
                "conversation.queue_remove" => view["removed"] = json!({"id": params["id"], "text": "queued words", "attachments": []}),
                _ => {}
            }
            Ok(view)
        });
    }

    struct Pane(Entity<ConversationView>);

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(720.0)).h(px(600.0)).child(self.0.clone())
        }
    }

    fn open<'a>(cx: &'a mut TestAppContext, session: &str, view: Value) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        daemon::set_conversation(session, AGENT, view);
        daemon_answers(session);
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&json!({"session": session, "agent": AGENT}), window, cx));
            Pane(view)
        });
        let view = pane.read_with(cx, |p, _| p.0.clone());
        redraw(cx);
        (view, cx)
    }

    fn redraw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn show(view: &Entity<ConversationView>, cx: &mut VisualTestContext, session: &str, next: Value) {
        daemon::set_conversation(session, AGENT, next);
        view.update(cx, |view, cx| view.follow_daemon(cx));
        redraw(cx);
    }

    fn type_text(view: &Entity<ConversationView>, cx: &mut VisualTestContext, text: &str) {
        view.update_in(cx, |view, window, cx| {
            view.composer.update(cx, |s, cx| {
                s.set_value(text.to_owned(), window, cx);
                s.set_selected_range(text.len()..text.len(), cx);
            });
            view.composer_changed(cx);
        });
        redraw(cx);
    }

    fn composer_text(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> String {
        view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
    }

    fn press_enter(view: &Entity<ConversationView>, cx: &mut VisualTestContext, secondary: bool) {
        view.update(cx, |view, cx| view.composer.update(cx, |_, cx| cx.emit(InputEvent::PressEnter { secondary, shift: false })));
        redraw(cx);
    }

    fn methods(session: &str) -> Vec<String> {
        fake::calls(session).into_iter().map(|(method, _)| method).collect()
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} shows")).center();
        cx.simulate_click(at, Modifiers::none());
        redraw(cx);
    }

    #[gpui::test]
    fn the_queue_key_queues_in_a_turn_enter_sends_and_an_idle_agent_gets_both_as_sends(cx: &mut TestAppContext) {
        let session = "s-queue-keys";
        let (view, cx) = open(cx, session, view_json("working", Some("native"), &[]));
        type_text(&view, cx, "later");
        press_enter(&view, cx, true);
        let calls = fake::calls(session);
        assert_eq!(calls.len(), 1);
        let (method, params) = &calls[0];
        assert_eq!((method.as_str(), params["text"].clone(), params["session"].clone(), params["agent"].clone()), ("conversation.queue", json!("later"), json!(session), json!(AGENT)));
        assert!(params["id"].as_str().is_some_and(|id| id.len() == 36), "the app mints the id");
        assert_eq!(composer_text(&view, cx), "", "the composer clears");

        type_text(&view, cx, "now");
        press_enter(&view, cx, false);
        assert_eq!(methods(session), ["conversation.queue", "conversation.send"], "Enter sends in a turn");
        assert_eq!(fake::calls(session)[1].1["text"], "now");

        show(&view, cx, session, view_json("idle", None, &[]));
        type_text(&view, cx, "idle words");
        press_enter(&view, cx, true);
        assert_eq!(methods(session), ["conversation.queue", "conversation.send", "conversation.send"], "with the agent idle the queue key sends");
        assert_eq!(fake::calls(session)[2].1["text"], "idle words");
    }

    #[gpui::test]
    fn a_queued_message_carries_its_quotes_and_a_failed_call_puts_everything_back(cx: &mut TestAppContext) {
        let session = "s-queue-quotes";
        let (view, cx) = open(cx, session, view_json("working", None, &[]));
        view.update_in(cx, |view, window, cx| view.quote_act(&json!({"text": "the cache is stale", "comment": "Why?"}), window, cx)).unwrap();
        type_text(&view, cx, "Fix it");
        press_enter(&view, cx, true);
        assert_eq!(fake::calls(session)[0].1["text"], "> the cache is stale\n\nWhy?\n\nFix it", "the quotes go first, as Send puts them");
        assert!(view.read_with(cx, |view, _| view.quotes.is_empty()));

        fake::install(session, |_, _| Err(RpcError::new(ErrorKind::Internal, "boom")));
        view.update_in(cx, |view, window, cx| view.quote_act(&json!({"text": "line a\nline b"}), window, cx)).unwrap();
        type_text(&view, cx, "Again");
        press_enter(&view, cx, true);
        assert_eq!(composer_text(&view, cx), "Again", "a failed call gives the words back");
        let back = view.read_with(cx, |view, cx| view.quotes.iter().map(|q| (q.text.clone(), q.comment.read(cx).value().to_string())).collect::<Vec<_>>());
        assert_eq!(back, [("line a\nline b".to_owned(), String::new())], "and the quote cards");
        assert_eq!(view.read_with(cx, |view, _| view.error.clone()).as_deref(), Some("boom"));
    }

    #[gpui::test]
    fn the_queue_key_leaves_a_shell_command_to_the_usual_refusal(cx: &mut TestAppContext) {
        let session = "s-queue-shell";
        let (view, cx) = open(cx, session, view_json("working", None, &[]));
        view.update_in(cx, |view, window, cx| view.quote_act(&json!({"text": "q"}), window, cx)).unwrap();
        type_text(&view, cx, "!ls");
        press_enter(&view, cx, true);
        assert!(methods(session).is_empty(), "a ! command is never queued");
        assert!(view.read_with(cx, |view, _| view.error.as_deref().is_some_and(|e| e.starts_with("A ! command runs without quotes"))));
        assert_eq!(composer_text(&view, cx), "!ls");
    }

    #[gpui::test]
    fn the_strip_lists_the_rows_in_order_and_takes_no_room_when_empty(cx: &mut TestAppContext) {
        let session = "s-queue-strip";
        let (view, cx) = open(cx, session, view_json("working", None, &[]));
        assert!(cx.debug_bounds("conversation-queue").is_none(), "no rows, no strip");
        let composer_top = cx.debug_bounds("conversation-composer").map(|b| b.origin.y);

        show(&view, cx, session, view_json("working", None, &[("a", "First line\nand more"), ("b", "Second")]));
        let (a, b) = (cx.debug_bounds("conversation-queue-row-a").expect("row a"), cx.debug_bounds("conversation-queue-row-b").expect("row b"));
        assert!(a.origin.y < b.origin.y, "the first prompt is the first row");
        let strip = cx.debug_bounds("conversation-queue").expect("the strip");
        let box_top = cx.debug_bounds("conversation-composer").map(|b| b.origin.y);
        assert!(strip.bottom() <= box_top.unwrap_or(px(10_000.0)), "the strip sits above the composer box");
        assert!(composer_top.is_none() || box_top.is_some());
        for what in ["edit", "send", "remove"] {
            let button = cx.debug_bounds(Box::leak(format!("conversation-queue-{what}-a").into_boxed_str())).expect("the row's action");
            assert!(a.contains(&button.center()), "{what} sits in its row");
        }

        show(&view, cx, session, view_json("working", None, &[]));
        assert!(cx.debug_bounds("conversation-queue").is_none(), "the strip goes with its last row");
    }

    #[gpui::test]
    fn edit_send_now_and_remove_call_the_daemon_and_edit_fills_the_composer(cx: &mut TestAppContext) {
        let session = "s-queue-actions";
        let (view, cx) = open(cx, session, view_json("working", Some("native"), &[("a", "queued words"), ("b", "other")]));
        fake::install(session, |method, params| {
            let mut view = view_json("working", Some("native"), &[("b", "other")]);
            if method == "conversation.queue_remove" && params["id"] == "a" {
                view["removed"] = json!({"id": "a", "text": "queued words", "attachments": []});
            }
            Ok(view)
        });
        type_text(&view, cx, "typed");
        click(cx, "conversation-queue-edit-a");
        let calls = fake::calls(session);
        assert_eq!((calls[0].0.as_str(), calls[0].1["id"].clone(), calls[0].1["session"].clone()), ("conversation.queue_remove", json!("a"), json!(session)));
        assert_eq!(composer_text(&view, cx), "typed\n\nqueued words", "Edit puts the prompt after what is typed");

        click(cx, "conversation-queue-send-b");
        click(cx, "conversation-queue-remove-b");
        assert_eq!(methods(session), ["conversation.queue_remove", "conversation.queue_send", "conversation.queue_remove"]);
        assert_eq!(fake::calls(session)[1].1["id"], "b");
        assert_eq!(composer_text(&view, cx), "typed\n\nqueued words", "Remove leaves the composer alone");
    }

    #[gpui::test]
    fn a_row_a_reply_says_is_gone_is_no_error(cx: &mut TestAppContext) {
        let session = "s-queue-gone";
        let (view, cx) = open(cx, session, view_json("working", None, &[("a", "words")]));
        fake::install(session, |_, _| Err(RpcError::new(ErrorKind::NotFound, "no such prompt")));
        click(cx, "conversation-queue-remove-a");
        assert_eq!(view.read_with(cx, |view, _| view.error.clone()), None, "the daemon already dealt with it");
        assert!(view.read_with(cx, |view, _| view.queue.busy.is_empty()), "and the row takes clicks again");
    }

    #[gpui::test]
    fn dragging_a_row_sends_the_full_new_order_and_shows_it_at_once(cx: &mut TestAppContext) {
        let session = "s-queue-drag";
        let (view, cx) = open(cx, session, view_json("working", None, &[("a", "one"), ("b", "two"), ("c", "three")]));
        let from = cx.debug_bounds("conversation-queue-row-c").expect("row c").center();
        let target = cx.debug_bounds("conversation-queue-row-a").expect("row a");
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(from.x, from.y - px(4.0)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(target.center(), MouseButton::Left, Modifiers::none());
        redraw(cx);
        assert!(cx.debug_bounds("conversation-queue-drag").is_some(), "the row in hand is lifted");
        cx.simulate_mouse_up(target.center(), MouseButton::Left, Modifiers::none());
        redraw(cx);
        let calls = fake::calls(session);
        assert_eq!((calls[0].0.as_str(), calls[0].1["ids"].clone()), ("conversation.queue_move", json!(["c", "a", "b"])));
        assert!(view.read_with(cx, |view, _| view.queue.order.is_none()), "the order is the daemon's once it answered");
        assert_eq!(view.read_with(cx, |view, _| view.shown_ids()), ids(&["c", "a", "b"]));
    }

    #[gpui::test]
    fn alt_arrows_move_the_focused_row_and_other_rows_keep_the_keys(cx: &mut TestAppContext) {
        let session = "s-queue-alt";
        let (view, cx) = open(cx, session, view_json("working", None, &[("a", "one"), ("b", "two"), ("c", "three")]));
        let alt = |text: &'static str| Keystroke::parse(text).unwrap();
        assert!(!view.update_in(cx, |view, window, cx| view.queue_key(&alt("alt-up"), window, cx)), "no row holds the keyboard");
        view.update_in(cx, |view, window, cx| {
            let handle = view.queue.handle("b", cx);
            window.focus(&handle, cx);
        });
        assert!(view.update_in(cx, |view, window, cx| view.queue_key(&alt("alt-up"), window, cx)));
        assert!(!view.update_in(cx, |view, window, cx| view.queue_key(&alt("up"), window, cx)), "a plain arrow is not the row's");
        redraw(cx);
        assert_eq!(fake::calls(session)[0].1["ids"], json!(["b", "a", "c"]));
        assert!(view.update_in(cx, |view, window, cx| view.queue_key(&alt("alt-down"), window, cx)));
        redraw(cx);
        assert_eq!(fake::calls(session)[1].1["ids"], json!(["a", "b", "c"]));
    }
}
