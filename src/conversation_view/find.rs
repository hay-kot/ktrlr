//! Find in a conversation (Cmd+F, t-w5mcpsyy, after opencode's `features/find`): the person's messages and the agent's
//! replies, also the rows that are not drawn, matched in the text they show rather than in their Markdown. Tool calls and
//! thinking are left out: they fold behind their run's line.
//!
//! The index keeps one text per body and is made again on the background executor only for the items whose revision
//! moved, so a streaming reply reads one item again. A drawn body finds again in its own rendered text
//! (`markdown::body::Find`); the index's copy is `markdown::body::shown_text`, the same parse of the same source, so
//! the two count the same matches and a step lands on the match the count says.

use super::*;
use std::collections::HashMap;
use std::sync::Arc;

/// One match: the item, which of its searchable parts (a bubble's typed texts, a reply's one), and which occurrence in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    pub item: usize,
    pub part: usize,
    pub nth: usize,
}

#[derive(Clone)]
struct Indexed {
    id: String,
    mark: daemon::ItemMark,
    parts: Vec<Arc<str>>,
}

#[derive(Default)]
pub(super) struct Find {
    pub(super) open: bool,
    input: Option<Entity<InputState>>,
    pub(super) query: String,
    index: Vec<Option<Indexed>>,
    by_id: HashMap<String, usize>,
    /// The conversation revision, query and first shown item the hits are for.
    searched: Option<(u64, String, usize)>,
    pub(super) hits: Vec<Hit>,
    pub(super) current: Option<usize>,
    /// Counts the steps, so the body of the current match scrolls it into view once per step.
    reveal: u64,
    revealed: std::rc::Rc<std::cell::Cell<u64>>,
    /// A step asked for while the index runs: it goes to the hits of the query typed, not the last one's.
    pending_step: Option<bool>,
    task: Option<Task<()>>,
    again: bool,
    _input: Option<Subscription>,
}

/// The searchable texts of `item`, as the feed shows them.
pub(super) fn parts(item: &Value) -> Vec<String> {
    let text = item["text"].as_str().unwrap_or_default();
    match item["kind"].as_str() {
        Some("user") => bubble_segments(text)
            .into_iter()
            .filter_map(|segment| match segment {
                Segment::Text(words) => Some(crate::markdown::body::shown_text(&words, true)),
                Segment::Pasted(_) | Segment::Caption(_) => None,
            })
            .collect(),
        Some("assistant") => vec![crate::markdown::body::shown_text(text, false)],
        _ => Vec::new(),
    }
}

/// Every match of `query` in `rows` (item, part, text), in feed order, leaving out the items before `shown_from`.
fn search(rows: &[(usize, usize, Arc<str>)], query: &str, shown_from: usize) -> Vec<Hit> {
    rows.iter()
        .filter(|(item, ..)| *item >= shown_from)
        .flat_map(|(item, part, text)| (0..crate::text_search::occurrences(text, query).len()).map(|nth| Hit { item: *item, part: *part, nth }))
        .collect()
}

/// The match a step goes to: the one before (`older`) or after `current`, wrapping at the ends. With none current yet,
/// the nearest one in that direction from the item at the top of the feed, `top`; at the end of the feed, the newest.
pub(super) fn step(hits: &[Hit], current: Option<usize>, top: Option<usize>, older: bool) -> Option<usize> {
    let last = hits.len().checked_sub(1)?;
    Some(match (current, top) {
        (Some(at), _) if older => at.checked_sub(1).unwrap_or(last),
        (Some(at), _) => {
            if at == last {
                0
            } else {
                at + 1
            }
        }
        (None, None) => last,
        (None, Some(top)) if older => hits.iter().rposition(|h| h.item <= top).unwrap_or(last),
        (None, Some(top)) => hits.iter().position(|h| h.item >= top).unwrap_or(0),
    })
}

impl ConversationView {
    /// Opens the find bar, or gives its field the keyboard again, its query selected.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match self.find.input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in conversation"));
                self.find._input = Some(cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                    // Enter also sends a Change with the same text; only new text starts the steps over.
                    InputEvent::Change if input.read(cx).value().as_ref() != this.find.query => {
                        this.find.query = input.read(cx).value().to_string();
                        this.find.current = None;
                        this.refresh_find(cx);
                        cx.notify();
                    }
                    // Enter goes up to older matches, as the terminal's find bar does.
                    InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
                    _ => {}
                }));
                self.find.input = Some(input.clone());
                input
            }
        };
        input.update(cx, |state, _| state.set_editor_style(ui::find_bar::input_style()));
        let reopening = !self.find.open;
        self.find.open = true;
        self.find.query = input.read(cx).value().to_string();
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            if reopening && !state.value().is_empty() {
                state.select_all(window, cx);
            }
        });
        self.refresh_find(cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = false;
        self.find.current = None;
        self.find.task = None;
        self.find.again = false;
        self.find.pending_step = None;
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn find_has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.find.open && self.find.input.as_ref().is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Brings the hits up to the conversation and the query: the items whose mark moved are read again, on the
    /// background executor, and the query is matched there too. One run at a time; a change during one runs again after it.
    pub(super) fn refresh_find(&mut self, cx: &mut Context<Self>) {
        if !self.find.open || self.find.query.is_empty() {
            self.find.hits.clear();
            self.find.searched = None;
            return;
        }
        let shown_from = match self.facts.cleared {
            Some(cleared) if !self.open.contains(BEFORE_CLEAR) => cleared,
            _ => 0,
        };
        let wanted = (self.seen_revision, self.find.query.clone(), shown_from);
        if self.find.searched.as_ref() == Some(&wanted) {
            return;
        }
        if self.find.task.is_some() {
            self.find.again = true;
            return;
        }
        let index = &self.find.index;
        let Some((changed, len)) = daemon::with_conversation(&self.session, &self.agent, |c| {
            let c = c?;
            let changed: Vec<(usize, String, daemon::ItemMark, Value)> = c
                .items
                .iter()
                .zip(&c.item_marks)
                .enumerate()
                .filter(|(ix, (_, mark))| index.get(*ix).and_then(Option::as_ref).map(|i| i.mark) != Some(**mark))
                // Only bubbles and replies are searched: a tool row's output can be large, and this runs while drawing.
                .map(|(ix, (item, mark))| {
                    let searched = matches!(item["kind"].as_str(), Some("user" | "assistant"));
                    (ix, text_owned(item, "id"), *mark, if searched { item.clone() } else { Value::Null })
                })
                .collect();
            Some((changed, c.items.len()))
        }) else {
            return;
        };
        let kept: Vec<(usize, usize, Arc<str>)> = self.find.index[..len.min(self.find.index.len())]
            .iter()
            .enumerate()
            .filter(|(ix, _)| !changed.iter().any(|(c, ..)| c == ix))
            .filter_map(|(ix, i)| i.as_ref().map(|i| (ix, i)))
            .flat_map(|(ix, i)| i.parts.iter().enumerate().map(move |(part, text)| (ix, part, text.clone())))
            .collect();
        let query = wanted.1.clone();
        let work = cx.background_executor().spawn(async move {
            let indexed: Vec<(usize, Indexed)> = changed.into_iter().map(|(ix, id, mark, item)| (ix, Indexed { id, mark, parts: parts(&item).into_iter().map(Arc::from).collect() })).collect();
            let mut rows = kept;
            rows.extend(indexed.iter().flat_map(|(ix, i)| i.parts.iter().enumerate().map(move |(part, text)| (*ix, part, text.clone()))));
            rows.sort_by_key(|(ix, part, _)| (*ix, *part));
            let hits = search(&rows, &query, shown_from);
            (indexed, hits)
        });
        self.find.task = Some(cx.spawn(async move |this, cx| {
            let (indexed, hits) = work.await;
            let _ = this.update(cx, |this, cx| {
                let find = &mut this.find;
                let was = find.current.and_then(|at| find.hits.get(at).cloned());
                let was_in = was.as_ref().and_then(|was| Some(find.index.get(was.item)?.as_ref()?.id.clone()));
                find.index.resize(len, None);
                find.index.truncate(len);
                for (ix, i) in indexed {
                    find.by_id.insert(i.id.clone(), ix);
                    find.index[ix] = Some(i);
                }
                find.by_id.retain(|_, ix| *ix < len);
                let now_in = was_in.and_then(|id| find.by_id.get(&id).copied());
                find.current = was.zip(now_in).and_then(|(was, item)| hits.iter().position(|h| *h == Hit { item, ..was }));
                find.hits = hits;
                find.searched = Some(wanted);
                find.task = None;
                if std::mem::take(&mut find.again) {
                    this.refresh_find(cx);
                }
                if this.find.task.is_none()
                    && let Some(older) = this.find.pending_step.take()
                {
                    this.step_find(older, cx);
                }
                cx.notify();
            });
        }));
    }

    /// Steps to the older or newer match and scrolls the feed to it.
    pub(super) fn step_find(&mut self, older: bool, cx: &mut Context<Self>) {
        if self.find.task.is_some() {
            self.find.pending_step = Some(older);
            return;
        }
        let top = (!self.list.is_following_tail()).then(|| self.list.logical_scroll_top().item_ix);
        let Some(at) = step(&self.find.hits, self.find.current, top, older) else { return };
        self.find.current = Some(at);
        self.find.reveal += 1;
        let was = self.list.logical_scroll_top();
        self.list.scroll_to_reveal_item(self.find.hits[at].item);
        // A reveal keeps following the tail, which would pull the feed back to the end; scroll_to stops that.
        let revealed = self.list.logical_scroll_top();
        if revealed != was {
            self.list.scroll_to(revealed);
        }
        cx.notify();
    }

    /// What the body of item `id`'s `part` shows of the find.
    pub(super) fn body_find(&self, id: &str, part: usize) -> crate::markdown::body::Find {
        if !self.find.open {
            return Default::default();
        }
        let item = self.find.by_id.get(id).copied();
        let current = self.find.current.and_then(|at| self.find.hits.get(at)).filter(|h| Some(h.item) == item && h.part == part);
        crate::markdown::body::Find {
            query: self.find.query.clone(),
            current: current.map(|h| h.nth),
            reveal: if current.is_some() { self.find.reveal } else { 0 },
            revealed: self.find.revealed.clone(),
        }
    }

    /// The messages on the tracker strip whose turn holds a match, by their place among the marks, and the current one's.
    pub(super) fn find_marks(&self, messages: &[usize]) -> Option<(HashSet<usize>, Option<usize>)> {
        if !self.find.open || self.find.hits.is_empty() {
            return None;
        }
        let turn = |item: usize| messages.partition_point(|ix| *ix <= item).checked_sub(1);
        let marked = self.find.hits.iter().filter_map(|h| turn(h.item)).collect();
        Some((marked, self.find.current.and_then(|at| self.find.hits.get(at)).and_then(|h| turn(h.item))))
    }

    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.find.input.as_ref().filter(|_| self.find.open)?;
        let label = ui::find_bar::count_label(self.find.query.is_empty(), self.find.hits.len(), self.find.current);
        let (step, close) = (cx.entity().downgrade(), cx.entity().downgrade());
        Some(
            ui::find_bar::find_bar(
                "conversation",
                input,
                label,
                move |older, window, cx| {
                    let _ = step.update(cx, |this, cx| {
                        this.step_find(older, cx);
                        if let Some(input) = &this.find.input {
                            input.update(cx, |state, cx| state.focus(window, cx));
                        }
                    });
                },
                move |window, cx| {
                    let _ = close.update(cx, |this, cx| this.close_find(window, cx));
                },
            )
            .into_any_element(),
        )
    }

    /// `conversation.find`: opens the find bar, with `query` typed in when given, then steps `older` or `newer`.
    pub fn find_act(&mut self, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let step = match a["step"].as_str() {
            None => None,
            Some("older") => Some(true),
            Some("newer") => Some(false),
            Some(other) => return Err(format!("conversation.find step is \"older\" or \"newer\", not {other:?}")),
        };
        self.open_find(window, cx);
        if let Some(query) = a["query"].as_str()
            && let Some(input) = self.find.input.clone()
        {
            input.update(cx, |state, cx| state.set_value(query.to_owned(), window, cx));
            self.find.query = query.to_owned();
            self.find.current = None;
            self.refresh_find(cx);
        }
        if let Some(older) = step {
            self.step_find(older, cx);
        }
        Ok(json!({ "query": self.find.query, "matches": self.find.hits.len(), "current": self.find.current.map(|at| at + 1), "searching": self.find.task.is_some() }))
    }
}

#[cfg(test)]
mod tests {
    use super::{ConversationView, Hit, parts, search, step};
    use gpui::{AppContext, Focusable};
    use serde_json::json;
    use std::sync::Arc;

    struct Pane(gpui::Entity<ConversationView>);

    impl gpui::Render for Pane {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement, Styled};
            gpui::div().w(gpui::px(1400.0)).h(gpui::px(600.0)).child(self.0.clone())
        }
    }

    fn redraw(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn long_chat<'a>(session: &str, cx: &'a mut gpui::TestAppContext) -> (gpui::Entity<ConversationView>, Vec<serde_json::Value>, &'a mut gpui::VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let items = crate::conversation_view::long_chat_fixture();
        crate::daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "working", "items": items}));
        let props = json!({"session": session, "agent": "claude"});
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&props, window, cx))));
        cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(600.0)));
        redraw(cx);
        (pane.read_with(cx, |p, _| p.0.clone()), items.as_array().unwrap().clone(), cx)
    }

    #[gpui::test]
    fn find_counts_the_rows_off_screen_and_enter_scrolls_to_one(cx: &mut gpui::TestAppContext) {
        let (view, items, cx) = long_chat("s-find-scroll", cx);
        let shown_from = items.iter().rposition(|i| i["event"]["kind"] == "cleared").unwrap();
        let replies = items[shown_from..].iter().filter(|i| i["kind"] == "assistant").count();
        let answer = view.update_in(cx, |v, window, cx| v.find_act(&json!({"query": "WITH A table"}), window, cx)).unwrap();
        assert_eq!(answer["searching"], true, "the index runs on the background executor");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.find.hits.len()), 0, "a capital letter makes the search match case");
        view.update_in(cx, |v, window, cx| v.find_act(&json!({"query": "with a table"}), window, cx)).unwrap();
        redraw(cx);
        assert!(replies > 20, "most replies are off screen");
        assert_eq!(view.read_with(cx, |v, _| v.find.hits.len()), replies, "every reply after the last clear, drawn or not");

        let message = shown_from + items[shown_from..].iter().position(|i| i["kind"] == "user").unwrap();
        let oldest = message + items[message..].iter().position(|i| i["kind"] == "assistant").unwrap();
        let query = format!("{} with", items[oldest]["text"].as_str().unwrap().split(" with").next().unwrap());
        view.update_in(cx, |v, window, cx| v.find_act(&json!({"query": query}), window, cx)).unwrap();
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.find.hits.len()), 1, "{query}");
        cx.simulate_keystrokes("enter");
        redraw(cx);
        let (current, top) = view.read_with(cx, |v, _| (v.find.current, v.list.logical_scroll_top().item_ix));
        assert_eq!(current, Some(0));
        assert!(top <= oldest && oldest < top + 15, "the feed shows item {oldest}, from {top}");

        let (marked, lit) = view.read_with(cx, |v, _| v.find_marks(v.tracked()).unwrap());
        assert_eq!((marked.len(), lit.is_some()), (1, true), "the tracker marks the one turn with the match");

        let answer = view.update_in(cx, |v, window, cx| v.find_act(&json!({"query": "with a table", "step": "newer"}), window, cx)).unwrap();
        assert_eq!((&answer["searching"], &answer["current"]), (&json!(true), &json!(null)), "the step waits for the new query's hits");
        redraw(cx);
        let (hits, current) = view.read_with(cx, |v, _| (v.find.hits.clone(), v.find.current));
        assert_eq!(hits.len(), replies);
        assert!(current.is_some_and(|at| hits[at].item >= top), "newer goes down from the top of the feed, in the new hits");
    }

    #[gpui::test]
    fn a_match_stays_on_its_row_when_another_comes_in_above(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let session = "s-find-row-above";
        let call = |id: &str, caller: serde_json::Value| json!({"id": id, "kind": "tool", "tool": {"name": "read", "input": {"path": "a.rs"}, "status": "done", "nested_in": caller}});
        let mut items = vec![json!({"id": "u1", "kind": "user", "text": "Go"}), call("c", serde_json::Value::Null), call("c/1", json!("c"))];
        items.extend((0..60).map(|n| json!({"id": format!("a{n}"), "kind": "assistant", "text": if n == 40 { "The needle.".to_owned() } else { format!("Reply {n}.") }})));
        let view_of = |items: &[serde_json::Value]| json!({"session": session, "machine": "local", "agent_name": "pi", "view": "conversation", "agent": "pi", "status": "working", "items": items});
        crate::daemon::set_conversation(session, "pi", view_of(&items));
        let props = json!({"session": session, "agent": "pi"});
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&props, window, cx))));
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        view.update_in(cx, |v, window, cx| v.find_act(&json!({"query": "needle"}), window, cx)).unwrap();
        redraw(cx);
        let at = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |v, _| v.find.hits.iter().map(|h| h.item).collect::<Vec<_>>());
        assert_eq!(at(cx), [43]);
        view.update(cx, |v, cx| v.step_find(true, cx));

        items.insert(3, call("c/2", json!("c")));
        crate::daemon::apply_event_for_test(json!({"seq": 1, "machine": "local", "type": "conversation.changed", "data": view_of(&items)}));
        view.update(cx, |v, cx| {
            let _ = v.sync_list();
            v.refresh_find(cx);
            cx.notify();
        });
        redraw(cx);
        assert_eq!(at(cx), [44], "the hit still names the row with the word");
        assert_eq!(view.read_with(cx, |v, _| v.find.current), Some(0), "and stays the current one");
    }

    #[gpui::test]
    fn esc_closes_the_find_bar_and_does_not_interrupt(cx: &mut gpui::TestAppContext) {
        let (view, _, cx) = long_chat("s-find-esc", cx);
        view.update_in(cx, |v, window, cx| v.open_find(window, cx));
        redraw(cx);
        assert!(cx.debug_bounds("find-bar").is_some());
        let input = view.read_with(cx, |v, cx| v.find.input.as_ref().unwrap().read(cx).focus_handle(cx));
        assert!(cx.update(|window, _| input.is_focused(window)), "the find bar has the keyboard");
        cx.simulate_keystrokes("escape");
        redraw(cx);
        assert!(!view.read_with(cx, |v, _| v.find.open));
        assert!(cx.debug_bounds("find-bar").is_none());
        let composer = view.read_with(cx, |v, cx| v.composer.read(cx).focus_handle(cx));
        assert!(cx.update(|window, _| composer.is_focused(window)), "the keyboard goes back to the composer");
    }

    #[test]
    fn bubbles_and_replies_are_searched_as_shown_and_other_rows_are_not() {
        assert_eq!(parts(&json!({"kind": "assistant", "text": "## Plan\n\nRun **cargo** `test`"})), ["Plan\nRun cargo test\n"]);
        // The text a drawn body holds, not the Markdown: no bullets, pipes, rule rows or escapes, one break between blocks.
        let markdown = "# Title\n\nhello **world** \\*\n\n- item\n\n| a | b |\n|---|---|\n| c | d |\n\n```\nlet x\n```";
        assert_eq!(parts(&json!({"kind": "assistant", "text": markdown})), ["Title\nhello world *\nitem\na b\nc d\n\nlet x\n"]);
        assert_eq!(parts(&json!({"kind": "tool", "text": "cargo"})), Vec::<String>::new());
        assert_eq!(parts(&json!({"kind": "thinking", "text": "cargo"})), Vec::<String>::new());
        assert_eq!(parts(&json!({"kind": "user", "text": "fix *it*"})), ["fix it\n"]);
    }

    #[test]
    fn matches_come_in_feed_order_and_leave_out_what_a_clear_folds() {
        let rows: Vec<(usize, usize, Arc<str>)> = vec![(1, 0, "a cat".into()), (4, 0, "cat cat".into()), (4, 1, "dog".into()), (7, 0, "Cat".into())];
        let hit = |item, part, nth| Hit { item, part, nth };
        assert_eq!(search(&rows, "cat", 0), [hit(1, 0, 0), hit(4, 0, 0), hit(4, 0, 1), hit(7, 0, 0)]);
        assert_eq!(search(&rows, "cat", 4), [hit(4, 0, 0), hit(4, 0, 1), hit(7, 0, 0)]);
        assert_eq!(search(&rows, "Cat", 0), [hit(7, 0, 0)], "a capital makes it exact");
    }

    #[test]
    fn steps_start_near_the_top_or_at_the_newest_and_wrap() {
        let hits: Vec<Hit> = [2, 5, 9].into_iter().map(|item| Hit { item, part: 0, nth: 0 }).collect();
        assert_eq!(step(&hits, None, None, true), Some(2), "at the end of the feed, Enter goes to the newest");
        assert_eq!(step(&hits, None, Some(6), true), Some(1), "older: the nearest at or above the top");
        assert_eq!(step(&hits, None, Some(6), false), Some(2), "newer: the nearest at or below the top");
        assert_eq!(step(&hits, Some(0), None, true), Some(2), "wraps past the oldest");
        assert_eq!(step(&hits, Some(2), None, false), Some(0), "wraps past the newest");
        assert_eq!(step(&[], None, None, true), None);
    }
}
