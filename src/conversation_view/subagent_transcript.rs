//! The transcript of a subagent in the open card of the call that started it (t-pc8lsibh): read-only, in the feed's own rows. The daemon
//! reads it from the subagent's session file (`conversation.subagent_show`) and sends no event when that file grows, so the view asks
//! again while a transcript is on screen and its subagent is at work.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::session_info::{self, Run, call_of};
use super::{ConversationView, DIM_ROW, RUN_INSET, gap_before, is_live, is_run_item, space, subagents_of};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, sidebar_icons, tokens};

/// How often a transcript on screen is read again while its subagent is at work.
const POLL: Duration = Duration::from_secs(2);
/// The most items of a transcript that are kept. A read gives the newest ones only. Past this only those of the read stay: one jump of the
/// text after hundreds of items, not one at each read.
const MAX_ITEMS: usize = 500;

#[derive(Default)]
pub(super) struct Transcripts {
    by_key: HashMap<String, Transcript>,
    /// The key of the transcript a pick opened, until it has loaded.
    picked: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Work {
    Running,
    Ended(Option<u64>),
}

#[derive(Default)]
struct Transcript {
    items: ui::Load<Rc<[Value]>>,
    truncated: bool,
    /// Why the newest read failed, while the items of an earlier one still show.
    stale: Option<SharedString>,
    /// The end that the last read began after, so nothing is left to read of it. A resumed workflow can run a subagent again.
    whole: Option<Work>,
    /// It was drawn since the last read.
    drawn: bool,
    reads: Option<Task<()>>,
}

impl Transcript {
    fn take(&mut self, reply: Result<Value, RpcError>, work: Work, key: &str) {
        self.whole = Some(work).filter(|work| *work != Work::Running);
        self.drawn = false;
        match reply {
            Ok(mut reply) => {
                self.put(own_ids(reply["items"].take(), key), reply["truncated"] == true);
                self.stale = None;
            }
            // The daemon still catches up with the agent, so the next read can answer.
            Err(e) if e.kind() == ErrorKind::Conflict => self.whole = None,
            Err(e) if matches!(self.items, ui::Load::Ready(_)) => self.stale = Some(e.message.into()),
            Err(e) => self.items = ui::Load::Failed(e.message.into()),
        }
    }

    /// Keeps what an earlier read had from before `newest`: without it the text under the person's eyes would move up at each read.
    fn put(&mut self, mut newest: Vec<Value>, mut truncated: bool) {
        if let (ui::Load::Ready(held), Some(first)) = (&self.items, newest.first())
            && let Some(older) = held.iter().position(|item| item["id"] == first["id"]).filter(|older| *older > 0 && older + newest.len() <= MAX_ITEMS)
        {
            newest.splice(..0, held[..older].iter().cloned());
            truncated = self.truncated;
        }
        self.truncated = truncated;
        self.items = ui::Load::Ready(newest.into());
    }
}

impl Transcripts {
    /// The person went somewhere else in the feed.
    pub fn forget_pick(&mut self) {
        self.picked = None;
    }

    /// Something folded or opened: only what the next draw shows is read again, and one that failed gets another try.
    pub fn folds_changed(&mut self) {
        self.forget_pick();
        for transcript in self.by_key.values_mut() {
            transcript.drawn = false;
            if transcript.stale.is_some() || matches!(transcript.items, ui::Load::Failed(_)) {
                transcript.whole = None;
            }
        }
    }
}

/// The key of a subagent's transcript in `open` and `Transcripts`. The word in it keeps it apart from the keys of the call's own parts
/// (`<call>\0all`), whatever the subagent's id is.
pub(super) fn child_key(call: &str, child: &str) -> String {
    format!("{call}\u{0}child\u{0}{child}")
}

/// The items with ids that no row of the feed has: a fork starts from a copy of its parent, so its ids can be the parent's.
fn own_ids(items: Value, key: &str) -> Vec<Value> {
    let Value::Array(mut items) = items else { return Vec::new() };
    for item in &mut items {
        item["id"] = json!(format!("{key}\u{0}{}", item["id"].as_str().unwrap_or_default()));
    }
    items
}

fn has_transcript(child: &Value) -> bool {
    child["has_transcript"] == true
}

fn id_of(child: &Value) -> &str {
    child["id"].as_str().unwrap_or_default()
}

async fn read(params: Value, cx: &AsyncApp) -> Result<Value, RpcError> {
    #[cfg(test)]
    let wait = cx.background_executor().timer(tests::READ_TAKES.get());
    cx.background_executor()
        .spawn(async move {
            #[cfg(test)]
            return tests::answer(params, wait).await;
            #[cfg(not(test))]
            daemon::call("conversation.subagent_show", params)
        })
        .await
}

impl ConversationView {
    /// Opens the card of a subagent's call, and the subagent in it, for a pick of its `row` in the subagents list.
    /// Whether there was one to open.
    pub(super) fn open_transcript(&mut self, row: &str) -> bool {
        let Some((call, child)) = row.split_once('\u{0}').filter(|_| self.guest.is_none()) else { return false };
        let listed: Option<Vec<String>> = daemon::with_conversation(&self.session, &self.agent, |c| {
            let children = subagents_of(&c?.items.iter().find(|i| i["id"] == call)?["tool"]);
            let opens = children.iter().any(|s| id_of(s) == child && has_transcript(s));
            opens.then(|| children.iter().map(|s| child_key(call, id_of(s))).collect())
        });
        let opens = listed.is_some();
        if let Some(listed) = listed {
            // A long transcript above the picked one would keep it out of view.
            for key in &listed {
                self.open.remove(key);
            }
            self.open.insert(call.to_owned());
            self.open.insert(child_key(call, child));
            self.transcripts.folds_changed();
            self.transcripts.picked = Some(child_key(call, child));
        }
        opens
    }

    /// Puts `call` at the top of the feed. A feed that follows its end would leave the call as its transcript loads.
    pub(super) fn hold_at(&mut self, call: &str) {
        if let Some(item_ix) = daemon::with_conversation(&self.session, &self.agent, |c| c?.items.iter().position(|i| i["id"] == call)) {
            self.list.scroll_to(ListOffset { item_ix, offset_in_item: px(0.0) });
        }
    }

    /// Whether the feed is still where `hold_at` put it, so that the person did not scroll since. A feed with too little below the call to
    /// put it at the top goes back to its end by itself, with the call in view.
    fn is_where_the_pick_left_it(&self, call: &str) -> bool {
        let Some(at) = daemon::with_conversation(&self.session, &self.agent, |c| c?.items.iter().position(|i| i["id"] == call)) else { return false };
        let top = self.list.logical_scroll_top();
        (top.item_ix == at && top.offset_in_item == px(0.0)) || (self.list.is_following_tail() && self.is_in_view(call))
    }

    /// The subagents of an open call: a row for each, which opens to its transcript, or the transcript itself when there is one. None for
    /// a call without any, for a guest, and for a call inside a transcript, whose subagents are not the conversation's.
    pub(super) fn transcripts_section(&mut self, call: &str, tool: &Value, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let children = subagents_of(tool);
        if self.guest.is_some() || call_of(call) != call || !children.iter().any(has_transcript) {
            return None;
        }
        let cut_off = self.agent_stopped() && matches!(tool["status"].as_str(), Some("running" | "asking"));
        if let [child] = children {
            return Some(self.transcript(call, child, cut_off, window, cx));
        }
        let rows: Vec<AnyElement> = children
            .iter()
            .map(|child| {
                let open = has_transcript(child) && self.open.contains(&child_key(call, id_of(child)));
                let row = self.child_row(call, child, cut_off, open, cx);
                let transcript = open.then(|| self.transcript(call, child, cut_off, window, cx));
                div().flex().flex_col().gap(z(space::TIGHT)).child(row).children(transcript).into_any_element()
            })
            .collect();
        Some(div().flex().flex_col().gap(z(space::HAIR)).pl(z(RUN_INSET)).children(rows).into_any_element())
    }

    fn child_row(&self, call: &str, child: &Value, cut_off: bool, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let (opens, key) = (has_transcript(child), child_key(call, id_of(child)));
        let shown = session_info::child_of(call, child, cut_off);
        let time: Option<AnyElement> = match (shown.run, shown.started_at) {
            (Run::Running, Some(start)) => Some(ui::time::live_clock(SharedString::from(format!("conversation-subagent-clock-{key}")), start).into_any_element()),
            _ => session_info::how_long(&shown).map(IntoElement::into_any_element),
        };
        let selector = format!("conversation-subagent-{call}-{}", id_of(child));
        let call = call.to_owned();
        div()
            .id(SharedString::from(format!("conversation-subagent-{key}")))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(DIM_ROW))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("muted"))
            .map(|d| {
                if opens {
                    d.cursor_pointer().hover(|s| s.text_color(c("foreground"))).on_click(cx.listener(move |this, _, _, cx| this.toggle(&call, &key, cx)))
                } else {
                    d.opacity(tokens::fade::INACTIVE).tooltip(ui::tip("This subagent has no transcript to open"))
                }
            })
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .child(ui::status_mark::run_mark(shown.run.status(), sidebar_icons::CHEVRON))
            .child(div().flex_none().max_w(relative(0.6)).truncate().child(shown.title))
            .child(div().flex_1().min_w_0().truncate().text_color(c("dim")).children(shown.newest.or(shown.kind)))
            .children(time.map(|time| div().flex_none().text_color(c("dim")).child(time)))
            .into_any_element()
    }

    fn transcript(&mut self, call: &str, child: &Value, cut_off: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = child_key(call, id_of(child));
        self.read_shown(call, id_of(child), cx);
        let Some(held) = self.transcripts.by_key.get(&key) else { return div().into_any_element() };
        let (items, truncated, stale) = (held.items.clone(), held.truncated, held.stale.clone());
        let at_work = session_info::child_of(call, child, cut_off).run == Run::Running;
        let empty = if at_work { "No messages yet" } else { "No messages" };
        let note = ui::load_note(SharedString::from(format!("conversation-transcript-note-{key}")), &items, |items| items.is_empty(), empty, ui::Place::List);
        let shown: Rc<[Value]> = if let ui::Load::Ready(items) = items { items } else { Rc::from([]) };
        let quiet = |words: String| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words);
        let older = truncated.then(|| quiet(format!("Only the newest {} messages and tool calls show.", shown.len())));
        let mut prev: Option<&Value> = None;
        let mut rows = Vec::with_capacity(shown.len());
        for item in shown.iter() {
            let kind = item["kind"].as_str().unwrap_or_default();
            let gap = prev.map_or(0.0, |prev| gap_before(prev["kind"].as_str(), kind, is_run_item(prev) && is_run_item(item)));
            rows.push(div().pt(z(gap)).child(self.render_item(item, window, cx)));
            prev = Some(item);
        }
        let selector = format!("conversation-transcript-{call}-{}", id_of(child));
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .ml(z(sidebar_icons::CHEVRON / 2.0))
            .pl(z(space::ROW))
            .py(z(space::TIGHT))
            .border_l_1()
            .border_color(c("guide"))
            .children(older.map(|older| older.pb(z(space::STACK))))
            .children(note)
            .children(rows)
            .children(stale.map(|error| quiet(format!("Couldn't read the newest messages: {error}")).text_color(ui::danger()).pt(z(space::STACK))))
            .into_any_element()
    }

    fn agent_stopped(&self) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| session_info::stopped(&c.view)))
    }

    /// How subagent `child` of `call` does. None when the conversation does not have it any more.
    fn work_of(&self, call: &str, child: &str) -> Option<Work> {
        daemon::with_conversation(&self.session, &self.agent, |c| {
            let c = c?;
            let item = c.items.iter().find(|i| i["id"] == call)?;
            let child = subagents_of(&item["tool"]).iter().find(|s| id_of(s) == child)?;
            let shown = session_info::child_of(call, child, session_info::stopped(&c.view) && is_live(item));
            Some(if shown.run == Run::Running { Work::Running } else { Work::Ended(shown.ended_at) })
        })
    }

    /// Whether a part of `call` is on screen. The feed draws the rows just outside its view too.
    fn is_in_view(&self, call: &str) -> bool {
        let at = daemon::with_conversation(&self.session, &self.agent, |c| c?.items.iter().position(|i| i["id"] == call));
        at.and_then(|at| self.list.bounds_for_item(at)).is_some_and(|row| row.intersects(&self.list.viewport_bounds()))
    }

    /// The transcript is being drawn: reads it now and then again every `POLL` for as long as it is in view and its subagent is at work, and
    /// once after the end. A read that finds nothing new draws the view too, because that draw is what says it is still on screen.
    fn read_shown(&mut self, call: &str, child: &str, cx: &mut Context<Self>) {
        let work = self.work_of(call, child);
        let held = self.transcripts.by_key.entry(child_key(call, child)).or_default();
        held.drawn = true;
        let whole = held.whole.is_some() && held.whole == work;
        if whole {
            self.transcripts.picked.take_if(|picked| *picked == child_key(call, child));
        }
        if whole || held.reads.is_some() {
            return;
        }
        let (call, child) = (call.to_owned(), child.to_owned());
        held.reads = Some(cx.spawn(async move |this, cx| {
            let key = child_key(&call, &child);
            while let Ok(Some((params, work))) = this.update(cx, |this, _| this.next_read(&call, &child)) {
                let reply = read(params, cx).await;
                let taken = this.update(cx, |this, cx| {
                    if let Some(held) = this.transcripts.by_key.get_mut(&key) {
                        held.take(reply, work, &key);
                        let loads = matches!(held.items, ui::Load::Loading);
                        let picked = this.transcripts.picked.take_if(|picked| !loads && *picked == key).is_some();
                        // Before the remeasure, which forgets where the call is.
                        let hold = picked && this.is_where_the_pick_left_it(&call);
                        this.remeasure_item(&call);
                        if hold {
                            this.hold_at(&call);
                        }
                        cx.notify();
                    }
                });
                if taken.is_err() {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    /// What to read next of a transcript, and how its subagent does. None ends its reads, and the next draw that shows it starts them again.
    fn next_read(&mut self, call: &str, child: &str) -> Option<(Value, Work)> {
        let work = self.work_of(call, child).filter(|_| self.is_in_view(call));
        let held = self.transcripts.by_key.get_mut(&child_key(call, child))?;
        match work {
            Some(work) if held.drawn && held.whole != Some(work) => Some((self.params(json!({ "call": call, "subagent": child })), work)),
            _ => {
                held.reads = None;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrorKind, POLL, RpcError};
    use crate::conversation_view::tests::{Pane, call_with_children, redraw};
    use crate::conversation_view::{ChipMenu, ConversationView};
    use crate::daemon;
    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    const AGENT: &str = "agent";

    thread_local! {
        static ASKED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
        pub(super) static READ_TAKES: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static REPLY: RefCell<Option<Result<Value, RpcError>>> = const { RefCell::new(None) };
    }

    pub(super) async fn answer(params: Value, wait: gpui::Task<()>) -> Result<Value, RpcError> {
        ASKED.with_borrow_mut(|asked| asked.push(params));
        wait.await;
        REPLY.with_borrow(Clone::clone).unwrap_or_else(|| Err(RpcError::new(ErrorKind::Unavailable, "no daemon under test")))
    }

    fn replies(reply: Result<Value, RpcError>) {
        REPLY.set(Some(reply));
    }

    /// The subagents asked for since the last call.
    fn asked() -> Vec<String> {
        ASKED.take().iter().map(|p| format!("{}/{}", p["call"].as_str().unwrap(), p["subagent"].as_str().unwrap())).collect()
    }

    fn said(texts: &[&str]) -> Value {
        // The ids are ones the conversation's own feed has too, as in a fork.
        json!({"items": texts.iter().enumerate().map(|(n, text)| json!({"id": format!("u{}", n + 1), "kind": "assistant", "text": text})).collect::<Vec<_>>(), "truncated": false})
    }

    fn call(statuses: [&str; 2]) -> Value {
        let mut call = call_with_children();
        for (n, status) in statuses.into_iter().enumerate() {
            call["tool"]["subagents"][n]["status"] = json!(status);
            call["tool"]["subagents"][n]["has_transcript"] = json!(true);
        }
        call
    }

    fn show(session: &str, call: &Value) {
        daemon::set_conversation(session, AGENT, json!({"view": "conversation", "agent": AGENT, "status": "working", "items": [{"id": "u1", "kind": "user", "text": "Look into it"}, call]}));
    }

    fn view<'a>(session: &str, call: &Value, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        show(session, call);
        asked();
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&json!({"session": session, "agent": AGENT}), window, cx))));
        (pane.read_with(cx, |p, _| p.0.clone()), cx)
    }

    fn news(view: &Entity<ConversationView>, session: &str, call: &Value, cx: &mut VisualTestContext) {
        show(session, call);
        view.update(cx, |view, cx| {
            view.follow_daemon(cx);
            cx.notify();
        });
        redraw(cx);
    }

    fn after_a_poll(cx: &mut VisualTestContext) -> Vec<String> {
        cx.executor().advance_clock(POLL);
        redraw(cx);
        asked()
    }

    fn pick(view: &Entity<ConversationView>, row: &str, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.pick_from_menu(ChipMenu::Subagents, row, cx));
        redraw(cx);
    }

    #[gpui::test]
    fn a_pick_opens_the_subagent_in_its_calls_card(cx: &mut TestAppContext) {
        let (view, cx) = view("s-open-child", &call(["running", "done"]), cx);
        replies(Ok(said(&["Mapped it."])));
        redraw(cx);
        assert!(asked().is_empty(), "a closed card asks for nothing");
        pick(&view, "call\u{0}b", cx);
        assert_eq!(asked(), ["call/b"]);
        assert!(cx.debug_bounds("conversation-transcript-call-b").is_some() && cx.debug_bounds("conversation-transcript-call-a").is_none());
        assert!(cx.debug_bounds("conversation-subagent-call-a").is_some(), "the others are listed");

        let row = cx.debug_bounds("conversation-subagent-call-a").unwrap().center();
        cx.simulate_click(row, gpui::Modifiers::default());
        redraw(cx);
        assert_eq!(asked(), ["call/a"], "a click on a row opens it too, and the one that ended is not read again");
        assert!(cx.debug_bounds("conversation-transcript-call-a").is_some());
    }

    /// The feed follows its end while the agent works, which would take the start of a long transcript out of view.
    #[gpui::test]
    fn a_pick_stays_at_the_subagent_when_its_transcript_is_longer_than_the_feed(cx: &mut TestAppContext) {
        let (view, cx) = view("s-long-child", &call(["running", "done"]), cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        let row = cx.debug_bounds("conversation-subagent-call-a").expect("the picked row is drawn");
        assert!(row.top() >= gpui::px(0.0) && row.bottom() < gpui::px(600.0), "{row:?}");
        assert!(!view.read_with(cx, |view, _| view.list.is_following_tail()));
    }

    /// A feed longer than the view with the call in its middle, picked, whose transcript takes a second to come.
    fn picked_in_a_long_feed<'a>(session: &str, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        let call = call(["running", "done"]);
        let (view, cx) = view(session, &call, cx);
        let said_before = |n: usize| json!({"id": format!("m{n}"), "kind": "assistant", "text": format!("Message {n}.")});
        let items: Vec<Value> = (0..40).map(said_before).chain([call]).chain((40..80).map(said_before)).collect();
        daemon::set_conversation(session, AGENT, json!({"view": "conversation", "agent": AGENT, "status": "working", "items": items}));
        view.update(cx, |view, cx| {
            view.follow_daemon(cx);
            cx.notify();
        });
        redraw(cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        READ_TAKES.set(Duration::from_secs(1));
        pick(&view, "call\u{0}a", cx);
        assert_eq!((asked(), top(&view, cx)), (vec!["call/a".to_owned()], (40, gpui::px(0.0))), "the pick shows the call at once");
        (view, cx)
    }

    fn top(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> (usize, gpui::Pixels) {
        let top = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        (top.item_ix, top.offset_in_item)
    }

    fn the_transcript_comes(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        redraw(cx);
        let loaded = view.read_with(cx, |view, _| matches!(view.transcripts.by_key[&super::child_key("call", "a")].items, crate::ui::Load::Ready(_)));
        assert!(loaded);
    }

    #[gpui::test]
    fn a_person_who_scrolls_away_before_the_transcript_came_stays_where_they_are(cx: &mut TestAppContext) {
        type Move = fn(&Entity<ConversationView>, &mut VisualTestContext);
        let wheel = |by: f32| {
            move |view: &Entity<ConversationView>, cx: &mut VisualTestContext| {
                let position = view.read_with(cx, |view, _| view.list.viewport_bounds().center());
                cx.simulate_event(gpui::ScrollWheelEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(by))), ..Default::default() });
            }
        };
        let (up, a_little_up) = (wheel(400.0), wheel(30.0));
        let bar: Move = |view, cx| {
            let bounds = view.read_with(cx, |view, _| view.list.viewport_bounds());
            let (max, at) = view.read_with(cx, |view, _| (view.list.max_offset_for_scrollbar().y, -view.list.scroll_px_offset_for_scrollbar().y));
            let down = bounds.size.height * (at / (max + bounds.size.height)) + gpui::px(12.0);
            let from = gpui::point(bounds.right() - gpui::px(5.0), bounds.top() + down);
            let to = gpui::point(from.x, bounds.top() + gpui::px(20.0));
            cx.simulate_mouse_move(from, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_move(to, Some(gpui::MouseButton::Left), gpui::Modifiers::default());
            cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::default());
        };
        let page: Move = |view, cx| view.update(cx, |view, cx| drop(view.scroll_act(&json!({"pages": -0.05}), cx)));
        let message: Move = |view, cx| view.update(cx, |view, cx| drop(view.scroll_act(&json!({"to": "bottom"}), cx)));
        let moves: [(&str, &dyn Fn(&Entity<ConversationView>, &mut VisualTestContext)); 5] = [("wheel", &up), ("small wheel", &a_little_up), ("scroll bar", &bar), ("page", &page), ("end", &message)];
        let mut pulled = Vec::new();
        for (how, go) in moves {
            let (view, cx) = picked_in_a_long_feed(&format!("s-away-{how}"), cx);
            let held = top(&view, cx);
            go(&view, cx);
            redraw(cx);
            let left_at = top(&view, cx);
            assert_ne!(left_at, held, "{how} moves the feed");
            the_transcript_comes(&view, cx);
            if top(&view, cx) != left_at {
                pulled.push((how, left_at, top(&view, cx)));
            }
        }
        assert!(pulled.is_empty(), "{pulled:?}");
    }

    #[gpui::test]
    fn a_pick_that_is_closed_before_its_transcript_came_holds_nothing_later(cx: &mut TestAppContext) {
        let (view, cx) = picked_in_a_long_feed("s-closed-early", cx);
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert!(view.read_with(cx, |view, _| view.transcripts.picked.is_none()));
    }

    #[gpui::test]
    fn a_slow_transcript_still_opens_at_its_call(cx: &mut TestAppContext) {
        let (view, cx) = picked_in_a_long_feed("s-slow-child", cx);
        the_transcript_comes(&view, cx);
        assert_eq!(top(&view, cx), (40, gpui::px(0.0)));
    }

    #[gpui::test]
    fn an_open_transcript_is_read_while_its_subagent_works_and_once_after_the_end(cx: &mut TestAppContext) {
        let session = "s-poll-child";
        let (view, cx) = view(session, &call(["running", "running"]), cx);
        replies(Ok(said(&["Looking."])));
        pick(&view, "call\u{0}a", cx);
        assert_eq!(asked(), ["call/a"]);
        assert!(after_a_poll(cx) == ["call/a"] && after_a_poll(cx) == ["call/a"], "also when nothing is new");

        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert!(after_a_poll(cx).is_empty() && after_a_poll(cx).is_empty(), "a closed one asks for nothing");
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert_eq!(asked(), ["call/a"]);

        let ended = call(["done", "running"]);
        news(&view, session, &ended, cx);
        assert_eq!(after_a_poll(cx), ["call/a"], "its last words");
        assert!(after_a_poll(cx).is_empty() && after_a_poll(cx).is_empty());
    }

    /// A subagent alone in its call needs no row of its own.
    #[gpui::test]
    fn the_card_of_one_subagent_shows_its_transcript_at_once(cx: &mut TestAppContext) {
        let mut alone = call(["done", "done"]);
        alone["tool"]["subagents"].as_array_mut().unwrap().truncate(1);
        let (view, cx) = view("s-one-child", &alone, cx);
        replies(Ok(said(&["Found it."])));
        view.update(cx, |view, cx| {
            view.open.insert(crate::conversation_view::run_key("call"));
            view.toggle("call", "call", cx);
        });
        redraw(cx);
        assert_eq!(asked(), ["call/a"]);
        assert!(cx.debug_bounds("conversation-transcript-call-a").is_some() && cx.debug_bounds("conversation-subagent-call-a").is_none());
    }

    #[gpui::test]
    fn a_failed_read_keeps_what_was_read_and_the_next_one_mends_it(cx: &mut TestAppContext) {
        let session = "s-fail-child";
        let (view, cx) = view(session, &call(["running", "running"]), cx);
        let held = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let held = &view.transcripts.by_key[&super::child_key("call", "a")];
                (if let crate::ui::Load::Ready(items) = &held.items { items.len() } else { 0 }, held.stale.is_some())
            })
        };
        let gone = || Err(RpcError::new(ErrorKind::Unavailable, "the machine does not answer"));
        replies(gone());
        pick(&view, "call\u{0}a", cx);
        assert_eq!(held(&view, cx), (0, false));
        assert!(cx.debug_bounds("conversation-transcript-call-a").is_some(), "the error shows in its place");
        replies(Ok(said(&["Looking.", "Still looking."])));
        after_a_poll(cx);
        assert_eq!(held(&view, cx), (2, false));
        replies(gone());
        after_a_poll(cx);
        assert_eq!(held(&view, cx), (2, true));
        replies(Ok(said(&["Looking.", "Still looking.", "Done."])));
        after_a_poll(cx);
        assert_eq!(held(&view, cx), (3, false));
    }

    /// A fold in a transcript is its own, also where the parent's feed has an item of the same id, and it does not reach the daemon.
    #[gpui::test]
    fn an_item_of_a_transcript_never_passes_for_one_of_the_conversation(cx: &mut TestAppContext) {
        let (view, cx) = view("s-fork-child", &call(["done", "done"]), cx);
        let nested = json!({"id": "call", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "status": "done", "input": {}, "output": "ok", "subagents": [{"id": "x", "title": "x", "status": "done", "has_transcript": true}]}});
        replies(Ok(json!({"items": [nested], "truncated": true})));
        pick(&view, "call\u{0}a", cx);
        asked();
        let copy = |view: &ConversationView| {
            let crate::ui::Load::Ready(items) = &view.transcripts.by_key[&super::child_key("call", "a")].items else { panic!("not loaded") };
            items[0]["id"].as_str().unwrap().to_owned()
        };
        let id = view.read_with(cx, |view, _| copy(view));
        assert!(view.read_with(cx, |view, _| view.open.contains("call") && !view.open.contains(&id)), "the parent's open call does not open the copy");
        view.update(cx, |view, cx| view.toggle(&id, &id, cx));
        redraw(cx);
        assert!(asked().is_empty() && cx.debug_bounds("conversation-transcript-call-x").is_none(), "a subagent of a subagent is not one of the conversation");
    }

    #[gpui::test]
    fn a_guest_and_a_daemon_without_transcripts_get_the_call_as_before(cx: &mut TestAppContext) {
        let (host, cx) = view("s-guest-child", &call(["running", "running"]), cx);
        replies(Ok(said(&["Private."])));
        host.update(cx, |view, _| view.guest = Some("Ann".to_owned()));
        pick(&host, "call\u{0}a", cx);
        assert!(!host.read_with(cx, |view, _| view.open.contains("call")));
        host.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert!(asked().is_empty() && cx.debug_bounds("conversation-subagent-call-a").is_none());

        host.update(cx, |view, cx| {
            view.guest = None;
            view.toggle("call", "call", cx);
        });
        news(&host, "s-guest-child", &call_with_children(), cx);
        pick(&host, "call\u{0}a", cx);
        assert!(asked().is_empty() && !host.read_with(cx, |view, _| view.open.contains("call")), "the pick shows the call, closed");
    }

    fn show_long(session: &str, call: &Value) {
        let mut items = vec![json!({"id": "u1", "kind": "user", "text": "Look into it"}), call.clone()];
        items.extend((0..80).map(|n| json!({"id": format!("f{n}"), "kind": "assistant", "text": format!("Filler {n}.")})));
        daemon::set_conversation(session, AGENT, json!({"view": "conversation", "agent": AGENT, "status": "working", "items": items}));
    }

    fn long_news(view: &Entity<ConversationView>, session: &str, call: &Value, cx: &mut VisualTestContext) {
        show_long(session, call);
        view.update(cx, |view, cx| {
            view.follow_daemon(cx);
            cx.notify();
        });
        redraw(cx);
    }

    #[gpui::test]
    fn a_pick_of_a_second_subagent_shows_it_also_while_the_first_is_open(cx: &mut TestAppContext) {
        let (view, cx) = view("s-second-pick", &call(["done", "done"]), cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        pick(&view, "call\u{0}b", cx);
        redraw(cx);
        let row = cx.debug_bounds("conversation-subagent-call-b").expect("the picked row is drawn");
        let feed = view.read_with(cx, |view, _| view.list.viewport_bounds());
        assert!(row.top() >= feed.top() && row.bottom() <= feed.bottom(), "{row:?} is not in {feed:?}");
    }

    #[gpui::test]
    fn a_transcript_scrolled_out_of_view_is_not_read(cx: &mut TestAppContext) {
        let session = "s-off-screen";
        let running = call(["running", "running"]);
        let (view, cx) = view(session, &running, cx);
        long_news(&view, session, &running, cx);
        replies(Ok(said(&["Looking."])));
        pick(&view, "call\u{0}a", cx);
        asked();
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 3, offset_in_item: gpui::px(0.0) });
            cx.notify();
        });
        redraw(cx);
        after_a_poll(cx);
        let (second, third) = (after_a_poll(cx), after_a_poll(cx));
        assert!(second.is_empty() && third.is_empty(), "the call is above the view: {second:?} {third:?}");
        assert_eq!(view.read_with(cx, |view, _| view.list.logical_scroll_top().item_ix), 3);
        let position = view.read_with(cx, |view, _| view.list.viewport_bounds().center());
        cx.simulate_event(gpui::ScrollWheelEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(2000.0))), ..Default::default() });
        redraw(cx);
        assert_eq!(asked(), ["call/a"], "back in view it is read at once");
    }

    #[gpui::test]
    fn a_pick_of_a_transcript_that_is_whole_leaves_nothing_to_fire_later(cx: &mut TestAppContext) {
        let session = "s-late-hold";
        let done = call(["done", "done"]);
        let (view, cx) = view(session, &done, cx);
        long_news(&view, session, &done, cx);
        replies(Ok(said(&["Mapped it."])));
        pick(&view, "call\u{0}a", cx);
        pick(&view, "call\u{0}a", cx);
        // the person goes back up, the call's row still in view
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: gpui::px(0.0) });
            cx.notify();
        });
        redraw(cx);
        long_news(&view, session, &call(["running", "done"]), cx);
        after_a_poll(cx);
        assert_eq!(view.read_with(cx, |view, _| view.list.logical_scroll_top().item_ix), 0, "an old pick moved the feed");
    }

    #[gpui::test]
    fn a_read_that_drops_the_oldest_items_leaves_the_readers_place(cx: &mut TestAppContext) {
        let (view, cx) = view("s-truncated-drift", &call(["running", "done"]), cx);
        let window =
            |from: usize| Ok(json!({"items": (from..from + 100).map(|n| json!({"id": format!("e{n}"), "kind": "assistant", "text": format!("Step {n}.")})).collect::<Vec<_>>(), "truncated": true}));
        replies(window(0));
        pick(&view, "call\u{0}a", cx);
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 1, offset_in_item: gpui::px(2000.0) });
            cx.notify();
        });
        redraw(cx);
        let feed = view.read_with(cx, |view, _| view.list.viewport_bounds());
        let key = super::child_key("call", "a");
        let (seen, before) = (10..90)
            .find_map(|n| {
                let selector: &'static str = Box::leak(format!("conversation-answer-{key}\u{0}e{n}").into_boxed_str());
                cx.debug_bounds(selector).filter(|b| b.top() > feed.top() && b.bottom() < feed.bottom()).map(|b| (selector, b.top()))
            })
            .expect("a reply of the transcript is in view");
        replies(window(5));
        after_a_poll(cx);
        assert_eq!(cx.debug_bounds(seen).map(|b| b.top()), Some(before), "the text under the reader moved");
    }

    #[gpui::test]
    fn a_call_without_transcripts_lists_no_rows_in_its_open_card(cx: &mut TestAppContext) {
        let (view, cx) = view("s-no-transcripts", &call_with_children(), cx);
        view.update(cx, |view, cx| {
            view.open.insert(crate::conversation_view::run_key("call"));
            view.toggle("call", "call", cx);
        });
        redraw(cx);
        assert!(view.read_with(cx, |view, _| view.open.contains("call")));
        assert!(cx.debug_bounds("conversation-subagent-call-a").is_none(), "claude's card stays as it is");
    }

    #[gpui::test]
    fn a_stopped_agents_running_row_is_read_once(cx: &mut TestAppContext) {
        let session = "s-stopped-child";
        let (view, cx) = view(session, &call(["running", "running"]), cx);
        daemon::set_conversation(
            session,
            AGENT,
            json!({"view": "conversation", "agent": AGENT, "status": "stopped", "items": [{"id": "u1", "kind": "user", "text": "Look into it"}, call(["running", "running"])]}),
        );
        view.update(cx, |view, cx| {
            view.follow_daemon(cx);
            cx.notify();
        });
        redraw(cx);
        replies(Ok(said(&["Looking."])));
        pick(&view, "call\u{0}a", cx);
        assert_eq!(asked(), ["call/a"]);
        assert!(after_a_poll(cx).is_empty() && after_a_poll(cx).is_empty());
    }

    #[gpui::test]
    fn a_conflict_shows_no_error_and_is_asked_again_also_after_the_end(cx: &mut TestAppContext) {
        let (view, cx) = view("s-conflict-child", &call(["done", "done"]), cx);
        replies(Err(RpcError::new(ErrorKind::Conflict, "still catching up")));
        pick(&view, "call\u{0}a", cx);
        assert_eq!(asked(), ["call/a"]);
        assert!(view.read_with(cx, |view, _| matches!(view.transcripts.by_key[&super::child_key("call", "a")].items, crate::ui::Load::Loading)));
        assert_eq!(after_a_poll(cx), ["call/a"]);
    }

    #[gpui::test]
    fn a_failed_read_of_an_ended_subagent_shows_the_error_and_opening_again_asks_again(cx: &mut TestAppContext) {
        let (view, cx) = view("s-retry-child", &call(["done", "done"]), cx);
        replies(Err(RpcError::new(ErrorKind::Unavailable, "the machine does not answer")));
        pick(&view, "call\u{0}a", cx);
        assert_eq!(asked(), ["call/a"]);
        assert!(view.read_with(cx, |view, _| matches!(&view.transcripts.by_key[&super::child_key("call", "a")].items, crate::ui::Load::Failed(why) if why.contains("does not answer"))));
        assert!(after_a_poll(cx).is_empty() && after_a_poll(cx).is_empty());
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert_eq!(asked(), ["call/a"]);
    }

    #[gpui::test]
    fn a_pick_of_a_loaded_transcript_holds_at_its_call_too(cx: &mut TestAppContext) {
        let (view, cx) = view("s-repick-child", &call(["done", "done"]), cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: gpui::px(0.0) });
            cx.notify();
        });
        redraw(cx);
        pick(&view, "call\u{0}a", cx);
        let row = cx.debug_bounds("conversation-subagent-call-a").expect("the picked row is drawn");
        assert!(row.top() >= gpui::px(0.0) && row.bottom() < gpui::px(600.0), "{row:?}");
    }

    #[gpui::test]
    fn a_poll_after_a_second_pick_does_not_move_the_feed_back(cx: &mut TestAppContext) {
        let (view, cx) = view("s-yank-child", &call(["running", "done"]), cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        pick(&view, "call\u{0}a", cx);
        view.update(cx, |view, cx| {
            view.list.scroll_to(gpui::ListOffset { item_ix: 1, offset_in_item: gpui::px(200.0) });
            cx.notify();
        });
        redraw(cx);
        asked();
        assert_eq!(after_a_poll(cx), ["call/a"]);
        let top = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        assert_eq!((top.item_ix, top.offset_in_item), (1, gpui::px(200.0)), "the read moved the feed against the person's scroll");
    }

    #[gpui::test]
    fn a_subagent_that_ran_again_while_its_card_was_closed_is_read_again(cx: &mut TestAppContext) {
        let session = "s-rerun-child";
        let ended = |at: u64| {
            let mut call = call(["failed", "done"]);
            call["tool"]["subagents"][0]["ended_at"] = json!(at);
            call
        };
        let (view, cx) = view(session, &ended(10), cx);
        replies(Ok(said(&["Failed."])));
        pick(&view, "call\u{0}a", cx);
        assert_eq!(asked(), ["call/a"]);
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        assert!(after_a_poll(cx).is_empty());
        news(&view, session, &call(["running", "done"]), cx);
        news(&view, session, &ended(20), cx);
        assert!(asked().is_empty());
        view.update(cx, |view, cx| view.toggle("call", "call", cx));
        redraw(cx);
        assert_eq!(asked(), ["call/a"]);
    }

    #[gpui::test]
    fn a_second_pick_of_a_whole_transcript_leaves_no_pick_behind(cx: &mut TestAppContext) {
        let session = "s-old-pick";
        let done = call(["done", "done"]);
        let (view, cx) = view(session, &done, cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        pick(&view, "call\u{0}a", cx);
        redraw(cx);
        assert!(view.read_with(cx, |view, _| view.transcripts.picked.is_none()), "nothing will ever read it, so it stays");
        // What follows from it: the person goes to the end by wheel, then the workflow runs the subagent again.
        let position = view.read_with(cx, |view, _| view.list.viewport_bounds().center());
        cx.simulate_event(gpui::ScrollWheelEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-100000.0))), ..Default::default() });
        redraw(cx);
        let left_at = top(&view, cx);
        news(&view, session, &call(["running", "done"]), cx);
        after_a_poll(cx);
        assert_eq!(top(&view, cx), left_at, "the old pick pulled the feed back to the call");
    }

    #[gpui::test]
    fn a_person_who_wheels_away_and_back_to_the_end_stays_at_the_end(cx: &mut TestAppContext) {
        let (view, cx) = view("s-away-and-back", &call(["running", "done"]), cx);
        let mut items: Vec<Value> = (0..40).map(|n| json!({"id": format!("m{n}"), "kind": "assistant", "text": format!("Message {n}.")})).collect();
        items.push(call(["running", "done"]));
        daemon::set_conversation("s-away-and-back", AGENT, json!({"view": "conversation", "agent": AGENT, "status": "working", "items": items}));
        view.update(cx, |view, cx| {
            view.follow_daemon(cx);
            cx.notify();
        });
        redraw(cx);
        let texts: Vec<String> = (0..60).map(|n| format!("Step {n}.")).collect();
        replies(Ok(said(&texts.iter().map(String::as_str).collect::<Vec<_>>())));
        READ_TAKES.set(Duration::from_secs(1));
        pick(&view, "call\u{0}a", cx);
        for by in [300.0, -10_000.0] {
            let position = view.read_with(cx, |view, _| view.list.viewport_bounds().center());
            cx.simulate_event(gpui::ScrollWheelEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(by))), ..Default::default() });
            redraw(cx);
        }
        the_transcript_comes(&view, cx);
        assert!(view.read_with(cx, |view, _| view.list.is_following_tail()), "{:?}", top(&view, cx));
    }
}
