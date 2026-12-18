//! The card of a finished turn with the files it changed in the checkout (the view's `turns`, read by the daemon
//! from snapshots of the work tree): how many, their added and removed lines, and a row per file. A row opens the
//! turn's diff at its file in the Diff pane, the header the whole turn's. It sits by the turn's tool calls, above the
//! reply that closes the turn (Hayden, t-6jvysopl).

use std::collections::BTreeMap;

use super::*;
use crate::status::FileChange;

/// Files the card lists before it says how many more there are.
const SHOWN_FILES: usize = 6;
/// A send stamps its message as the turn begins, and an agent's own record of it can carry a time a little earlier.
const START_SLACK_MS: u64 = 2_000;

/// Each finished turn's card, by the item it hangs under.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Cards(BTreeMap<usize, Value>);

impl Cards {
    /// Hangs each turn under the last row of its last run of tool calls, so it sits under the run's line and above the
    /// reply after it; a turn with no run hangs under its last item. A turn's items are the ones that started while it
    /// ran.
    pub(super) fn of(items: &[Value], view: &Value) -> Self {
        let mut cards = BTreeMap::new();
        for turn in view["turns"].as_array().into_iter().flatten() {
            let (Some(start), Some(end)) = (turn["started_at"].as_u64(), turn["ended_at"].as_u64()) else { continue };
            let during = |item: &Value| item["started_at"].as_u64().is_some_and(|at| (start.saturating_sub(START_SLACK_MS)..=end).contains(&at));
            let Some(last) = items.iter().rposition(during) else { continue };
            // The slack before the send can take in the end of the turn before; the turn's own message starts it.
            let first = items.iter().position(during).unwrap_or(last);
            let own = (first..=last).rev().find(|&ix| items[ix]["kind"] == "user").unwrap_or(first);
            let anchor = (own..=last).rev().find(|&ix| is_run_item(&items[ix])).map_or(last, |ix| run_bounds(items, ix).end - 1);
            cards.insert(anchor, turn.clone());
        }
        Cards(cards)
    }

    /// The cards in `self` that `before` did not have and that hang above more of their own turn (its closing
    /// reply), with the item each hangs under. A card at its turn's end pushes down only what comes after the turn.
    pub(super) fn arrived_above<'a>(&'a self, before: &'a Cards, items: &'a [Value]) -> impl Iterator<Item = (usize, &'a Value)> + 'a {
        let same = |a: &Value, b: &Value| a["started_at"] == b["started_at"] && a["after"] == b["after"];
        let known = move |turn: &Value| before.0.values().any(|seen| same(seen, turn));
        let reply_below = |ix: usize, turn: &Value| {
            let end = turn["ended_at"].as_u64().unwrap_or_default();
            items.get(ix + 1).and_then(|item| item["started_at"].as_u64()).is_some_and(|at| at <= end)
        };
        self.0.iter().filter(move |(ix, turn)| !known(turn) && reply_below(**ix, turn)).map(|(ix, turn)| (*ix, turn))
    }

    pub(super) fn get(&self, ix: usize) -> Option<&Value> {
        self.0.get(&ix)
    }

    /// The items whose card came, went or changed between `self` and `other`.
    pub(super) fn moved(&self, other: &Cards) -> Vec<usize> {
        let mut moved: Vec<usize> = self.0.iter().filter(|(ix, turn)| other.0.get(ix) != Some(turn)).map(|(ix, _)| *ix).collect();
        moved.extend(other.0.keys().filter(|ix| !self.0.contains_key(ix)));
        moved
    }
}

/// How much taller a turn's card makes the row it hangs under, worked out before it is laid out so the view can keep
/// the reply under it still in the same frame. It follows `turn_card`'s own sizes; a test holds the two together.
pub(super) fn height(turn: &Value) -> Pixels {
    let listed = turn["files"].as_array().map_or(0, Vec::len).min(SHOWN_FILES);
    let more = usize::from(turn["changed"].as_u64().unwrap_or_default() as usize > listed);
    z(space::BLOCK + 2.0 * space::HAIR + DIM_ROW * (1 + listed + more) as f32) + px(3.0)
}

/// The `diff.target` of a turn's changes.
fn target(turn: &Value) -> Value {
    json!({ "base": "turn", "before": turn["before"], "after": turn["after"] })
}

fn change(status: &str) -> Option<FileChange> {
    FileChange::parse(match status {
        "added" | "untracked" => "A",
        "deleted" => "D",
        "renamed" | "type_changed" => "R",
        "modified" => "M",
        _ => return None,
    })
}

fn line_counts(additions: u64, deletions: u64) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(z(space::TIGHT))
        .font_family(crate::ui::mono())
        .when(additions > 0, |d| d.child(div().text_color(c(FileChange::Added.token())).child(format!("+{additions}"))))
        .when(deletions > 0, |d| d.child(div().text_color(c(FileChange::Deleted.token())).child(format!("-{deletions}"))))
}

impl ConversationView {
    pub(super) fn turn_card(&self, turn: &Value, cx: &mut Context<Self>) -> AnyElement {
        let key = turn["after"].as_str().unwrap_or_default().to_owned();
        let changed = turn["changed"].as_u64().unwrap_or_default() as usize;
        let files = turn["files"].as_array().map(Vec::as_slice).unwrap_or_default();
        let me = cx.entity().downgrade();
        let open = |path: Option<String>| {
            let (me, target) = (me.clone(), target(turn));
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                me.update(cx, |_, cx| cx.emit(ConversationViewEvent::OpenTurnDiff { target: target.clone(), path: path.clone() })).ok();
            }
        };
        let row = |id: String| div().id(SharedString::from(id)).flex().items_center().gap(z(space::ROW)).min_h(z(DIM_ROW)).px(z(space::ROW)).cursor_pointer().hover(|s| s.bg(c("row_step")));
        let header = row(format!("turn-card-{key}"))
            .debug_selector(|| "conversation-turn-card".to_owned())
            .on_click(open(None))
            .child(ui::icon(Icon::Code, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex_1().min_w_0().truncate().text_color(c("muted")).child(crate::confirm::count(changed, "changed file")))
            .child(line_counts(turn["additions"].as_u64().unwrap_or_default(), turn["deletions"].as_u64().unwrap_or_default()));
        let rows = files.iter().take(SHOWN_FILES).map(|file| {
            let path = file["path"].as_str().unwrap_or_default().to_owned();
            let (dir, name) = path.rsplit_once('/').map_or(("", path.as_str()), |(dir, name)| (dir, name));
            let mark = change(file["status"].as_str().unwrap_or_default());
            let selector = format!("conversation-turn-file-{path}");
            row(format!("turn-card-{key}-{path}"))
                .debug_selector(move || selector.clone())
                .tooltip(ui::tip(path.clone()))
                .on_click(open(Some(path.clone())))
                .child(div().flex_none().w(z(10.0)).font_family(crate::ui::mono()).text_color(c(mark.map_or("dim", FileChange::token))).children(mark.map(FileChange::letter)))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap(z(space::TIGHT))
                        .child(div().flex_none().text_color(c("foreground")).child(name.to_owned()))
                        .child(div().min_w_0().truncate().text_color(c("dim")).child(dir.to_owned())),
                )
                .when(!file["binary"].as_bool().unwrap_or_default(), |d| d.child(line_counts(file["additions"].as_u64().unwrap_or_default(), file["deletions"].as_u64().unwrap_or_default())))
        });
        let rows: Vec<_> = rows.collect();
        let more = (changed > SHOWN_FILES.min(files.len())).then(|| {
            row(format!("turn-card-{key}-more"))
                .on_click(open(None))
                .child(div().pl(z(10.0 + space::ROW)).text_color(c("dim")).child(format!("{} more", crate::confirm::count(changed - SHOWN_FILES.min(files.len()), "file"))))
        });
        div()
            .flex()
            .flex_col()
            .mt(z(space::BLOCK))
            .py(z(space::HAIR))
            .border_1()
            .border_color(c("border"))
            .rounded(z(tokens::radius::MD))
            .overflow_hidden()
            .text_size(z(tokens::text::DETAIL))
            .child(header)
            .child(div().h(px(1.0)).mx(z(space::ROW)).bg(c("border")))
            .children(rows)
            .children(more)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // gpui's glob import brings its own `test` attribute.
    use super::*;
    use std::prelude::v1::test;

    fn turn(started_at: u64, ended_at: u64, to: &str) -> Value {
        json!({"started_at": started_at, "ended_at": ended_at, "before": "f", "after": to, "changed": 1, "additions": 1, "deletions": 0, "files": [{"path": "a.rs", "status": "modified", "additions": 1, "deletions": 0, "binary": false}]})
    }

    #[test]
    fn a_card_hangs_under_the_last_item_of_its_turn() {
        let items = [
            json!({"id": "u1", "kind": "user", "started_at": 1_000}),
            json!({"id": "a1", "kind": "assistant", "started_at": 1_500}),
            json!({"id": "u2", "kind": "user", "started_at": 5_000}),
            json!({"id": "t2", "kind": "tool", "started_at": 5_100, "tool": {}}),
            json!({"id": "t3", "kind": "tool", "started_at": 5_200, "tool": {}}),
            json!({"id": "u3", "kind": "user", "started_at": 9_000}),
        ];
        let view = json!({"turns": [turn(1_000, 2_000, "one"), turn(5_000, 6_000, "two"), turn(20_000, 21_000, "gone")]});
        let cards = Cards::of(&items, &view);
        assert_eq!(cards.get(1).map(|t| &t["after"]), Some(&json!("one")), "a turn with no tool call hangs under its last item");
        assert_eq!(cards.get(4).map(|t| &t["after"]), Some(&json!("two")), "a turn hangs under the last row of its run");
        assert!(cards.get(3).is_none() && cards.get(5).is_none(), "{cards:?}");
        assert_eq!(cards.0.len(), 2, "a turn with no item of its own has no card: {cards:?}");
    }

    #[test]
    fn a_card_sits_under_the_turns_last_run_above_the_closing_reply() {
        let items = [
            json!({"id": "u1", "kind": "user", "started_at": 1_000}),
            json!({"id": "t1", "kind": "tool", "started_at": 1_100, "tool": {}}),
            json!({"id": "a1", "kind": "assistant", "started_at": 1_200}),
            json!({"id": "t2", "kind": "tool", "started_at": 1_300, "tool": {}}),
            json!({"id": "h2", "kind": "thinking", "started_at": 1_350}),
            json!({"id": "t3", "kind": "tool", "started_at": 1_400, "tool": {}}),
            json!({"id": "a2", "kind": "assistant", "started_at": 1_500}),
        ];
        let cards = Cards::of(&items, &json!({"turns": [turn(1_000, 2_000, "t")]}));
        assert_eq!(cards.0.keys().copied().collect::<Vec<_>>(), [5], "under the last run's last row, above the closing reply, not under the first run");
    }

    #[test]
    fn a_card_of_a_turn_that_ends_in_a_run_sits_at_its_end() {
        let items = [
            json!({"id": "u1", "kind": "user", "started_at": 1_000}),
            json!({"id": "a1", "kind": "assistant", "started_at": 1_100}),
            json!({"id": "t1", "kind": "tool", "started_at": 1_200, "tool": {}}),
        ];
        assert_eq!(Cards::of(&items, &json!({"turns": [turn(1_000, 2_000, "t")]})).0.keys().copied().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn only_a_new_card_above_its_turns_reply_arrives_above() {
        let items = [
            json!({"id": "u1", "kind": "user", "started_at": 1_000}),
            json!({"id": "t1", "kind": "tool", "started_at": 1_100, "tool": {}}),
            json!({"id": "a1", "kind": "assistant", "started_at": 1_200}),
            json!({"id": "u2", "kind": "user", "started_at": 5_000}),
            json!({"id": "t2", "kind": "tool", "started_at": 5_100, "tool": {}}),
            json!({"id": "a2", "kind": "assistant", "started_at": 5_200}),
            json!({"id": "u3", "kind": "user", "started_at": 9_000}),
            json!({"id": "a3", "kind": "assistant", "started_at": 9_100}),
        ];
        let before = Cards::of(&items, &json!({"turns": [turn(1_000, 2_000, "one")]}));
        let after = Cards::of(&items, &json!({"turns": [turn(1_000, 2_000, "one"), turn(5_000, 6_000, "two"), turn(9_000, 10_000, "three")]}));
        let arrived: Vec<_> = after.arrived_above(&before, &items).map(|(ix, turn)| (ix, turn["after"].clone())).collect();
        assert_eq!(arrived, [(4, json!("two"))], "the first was there before, and the third hangs at its turn's end");
    }

    #[test]
    fn a_turn_without_a_run_never_hangs_under_the_run_before_its_message() {
        let items = [
            json!({"id": "u1", "kind": "user", "started_at": 1_000}),
            json!({"id": "a1", "kind": "assistant", "started_at": 1_100}),
            json!({"id": "t1", "kind": "tool", "started_at": 1_900, "tool": {}}),
            json!({"id": "u2", "kind": "user", "started_at": 2_100}),
            json!({"id": "a2", "kind": "assistant", "started_at": 2_200}),
        ];
        let cards = Cards::of(&items, &json!({"turns": [turn(1_000, 2_000, "one"), turn(2_100, 3_000, "two")]}));
        assert_eq!(cards.0.iter().map(|(ix, turn)| (*ix, turn["after"].clone())).collect::<Vec<_>>(), [(2, json!("one")), (4, json!("two"))]);
    }

    #[test]
    fn a_record_stamped_a_little_before_the_send_still_belongs_to_its_turn() {
        let items = [json!({"id": "u1", "kind": "user", "started_at": 9_200}), json!({"id": "a1", "kind": "assistant", "started_at": 9_400})];
        assert!(Cards::of(&items, &json!({"turns": [turn(10_000, 12_000, "t")]})).get(1).is_some());
    }

    #[test]
    fn the_moved_cards_are_the_ones_that_came_went_or_changed() {
        let items = [json!({"id": "a", "kind": "assistant", "started_at": 1_000}), json!({"id": "b", "kind": "assistant", "started_at": 5_000})];
        let before = Cards::of(&items, &json!({"turns": [turn(900, 2_000, "one")]}));
        let after = Cards::of(&items, &json!({"turns": [turn(900, 2_000, "one"), turn(4_900, 6_000, "two")]}));
        assert_eq!(after.moved(&before), [1]);
        assert_eq!(before.moved(&after), [1]);
        assert!(after.moved(&after).is_empty());
    }

    struct Pane(Entity<ConversationView>);

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(900.0)).h(px(700.0)).child(self.0.clone())
        }
    }

    fn redraw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    /// A conversation of `earlier` short turns, then a turn of the person's message, two tool calls in one run and the
    /// reply. Answers the items and the turn the daemon reports for the last one.
    fn last_turn_after(earlier: usize) -> (Vec<Value>, Value) {
        let mut items = Vec::new();
        for n in 0..earlier as u64 {
            items.push(json!({"id": format!("u{n}"), "kind": "user", "text": format!("Question {n}"), "started_at": 1_000 + n * 10}));
            items.push(json!({"id": format!("a{n}"), "kind": "assistant", "text": "An answer of a few words.\n\nAnd a second paragraph.", "started_at": 1_005 + n * 10}));
        }
        items.push(json!({"id": "ask", "kind": "user", "text": "Change it", "started_at": 100_000}));
        items.push(json!({"id": "t1", "kind": "tool", "started_at": 100_100, "tool": {"name": "Bash", "input": {"command": "ls"}, "status": "completed", "kind": "execute"}}));
        items.push(json!({"id": "t2", "kind": "tool", "started_at": 100_200, "tool": {"name": "Bash", "input": {"command": "cargo fmt"}, "status": "completed", "kind": "execute"}}));
        let reply = (0..40).map(|n| format!("Paragraph {n} of the reply, long enough to run past the bottom of the pane.")).collect::<Vec<_>>().join("\n\n");
        items.push(json!({"id": "reply", "kind": "assistant", "text": reply, "started_at": 100_300}));
        let files = [
            json!({"path": "src/a.rs", "status": "modified", "additions": 3, "deletions": 1, "binary": false}),
            json!({"path": "src/b.rs", "status": "added", "additions": 9, "deletions": 0, "binary": false}),
        ];
        let turn = json!({"started_at": 100_000, "ended_at": 101_000, "before": "aaa", "after": "bbb", "changed": 2, "additions": 12, "deletions": 1, "files": files});
        (items, turn)
    }

    fn conversation(items: &[Value], turns: &[Value]) -> Value {
        json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items, "turns": turns})
    }

    fn open<'a>(session: &str, items: &[Value], cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        daemon::set_conversation(session, "claude", conversation(items, &[]));
        let props = json!({"session": session, "agent": "claude"});
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&props, window, cx))));
        cx.simulate_resize(size(px(900.0), px(700.0)));
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        (view, cx)
    }

    fn turn_ends(view: &Entity<ConversationView>, session: &str, items: &[Value], turn: &Value, cx: &mut VisualTestContext) {
        daemon::set_conversation(session, "claude", conversation(items, std::slice::from_ref(turn)));
        view.update(cx, |view, cx| view.follow_daemon(cx));
        redraw(cx);
    }

    fn row(view: &Entity<ConversationView>, ix: usize, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        view.read_with(cx, |view, _| view.list.bounds_for_item(ix)).unwrap_or_else(|| panic!("row {ix} is drawn"))
    }

    #[gpui::test]
    fn the_card_sits_between_the_run_line_and_the_reply_and_grows_its_row_by_its_height(cx: &mut TestAppContext) {
        let (items, turn) = last_turn_after(0);
        let (view, cx) = open("s-card-place", &items, cx);
        view.update(cx, |view, _| view.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) }));
        redraw(cx);
        let (run_line, last_row, reply) = (1, 2, 3);
        let before = row(&view, last_row, cx).size.height;
        turn_ends(&view, "s-card-place", &items, &turn, cx);

        let card = cx.debug_bounds("conversation-turn-card").expect("the finished turn has its card");
        assert!(row(&view, run_line, cx).top() < card.top() && card.bottom() <= row(&view, reply, cx).top(), "under the run's line, above the reply");
        let grew = row(&view, last_row, cx).size.height - before;
        assert!((grew - height(&turn)).abs() < px(0.5), "the card's row grew by {grew:?}, its height says {:?}", height(&turn));
    }

    #[gpui::test]
    fn a_card_that_comes_while_the_reply_is_read_leaves_the_reply_where_it_is(cx: &mut TestAppContext) {
        let (items, turn) = last_turn_after(30);
        let run_line = items.len() - 3;
        let reply = items.len() - 1;
        // From the row two above the run's line, and from inside the run's line, both with the reply on screen.
        for (top_row, offset) in [(run_line - 2, px(0.0)), (run_line, px(6.0))] {
            let session = format!("s-card-still-{top_row}");
            let (view, window) = open(&session, &items, cx);
            view.update(window, |view, _| view.list.scroll_to(ListOffset { item_ix: top_row, offset_in_item: offset }));
            redraw(window);
            let read = row(&view, reply, window).top();
            assert!(read < view.read_with(window, |view, _| view.list.viewport_bounds().bottom()), "the reply is on screen");

            turn_ends(&view, &session, &items, &turn, window);
            let now = row(&view, reply, window).top();
            assert!((now - read).abs() < px(0.5), "the reply stays put from row {top_row}: {read:?} then {now:?}");
            assert!(window.debug_bounds("conversation-turn-card").is_some_and(|card| card.bottom() <= read + px(0.5)), "the card shows above it");
        }
    }

    #[gpui::test]
    fn a_feed_that_follows_its_end_still_follows_it_after_the_card(cx: &mut TestAppContext) {
        let (items, turn) = last_turn_after(30);
        let (view, cx) = open("s-card-follow", &items, cx);
        assert!(view.read_with(cx, |view, _| view.list.is_following_tail()));
        turn_ends(&view, "s-card-follow", &items, &turn, cx);
        assert!(view.read_with(cx, |view, _| view.list.is_following_tail()), "it still follows the end");
        let (tail, bottom) = (row(&view, items.len(), cx), view.read_with(cx, |view, _| view.list.viewport_bounds().bottom()));
        assert!((tail.bottom() - bottom).abs() < px(0.5), "and shows it: the tail ends at {:?}, the view at {bottom:?}", tail.bottom());
    }

    #[gpui::test]
    fn a_click_on_a_file_opens_the_turns_diff_at_it_and_the_header_the_whole_turn(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let files: Vec<Value> =
            (0..8).map(|n| json!({"path": format!("src/f{n}.rs"), "status": if n == 0 { "added" } else { "modified" }, "additions": n + 1, "deletions": 1, "binary": false})).collect();
        let turn = json!({"started_at": 1_000, "ended_at": 3_000, "before": "aaa", "after": "bbb", "changed": 9, "additions": 44, "deletions": 9, "files": files});
        let items = [json!({"id": "u1", "kind": "user", "text": "Change it", "started_at": 1_000}), json!({"id": "a1", "kind": "assistant", "text": "Done.", "started_at": 2_000})];
        daemon::set_conversation("s-turn-card", "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items, "turns": [turn]}));
        let props = json!({"session": "s-turn-card", "agent": "claude"});
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&props, window, cx))));
        cx.simulate_resize(size(px(900.0), px(700.0)));
        redraw(cx);
        let view = pane.read_with(cx, |p, _| p.0.clone());
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = opened.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ConversationViewEvent, _| {
                if let ConversationViewEvent::OpenTurnDiff { target, path } = event {
                    seen.borrow_mut().push((target.clone(), path.clone()));
                }
            })
        });

        let header = cx.debug_bounds("conversation-turn-card").expect("the finished turn has its card");
        let reply = cx.debug_bounds("conversation-turn-file-src/f0.rs").expect("the first file has a row");
        assert!(header.top() < reply.top());
        assert!(cx.debug_bounds("conversation-turn-file-src/f5.rs").is_some() && cx.debug_bounds("conversation-turn-file-src/f6.rs").is_none(), "six files, then how many more");

        cx.simulate_click(reply.center(), Modifiers::default());
        cx.simulate_click(header.center(), Modifiers::default());
        redraw(cx);
        let target = json!({"base": "turn", "before": "aaa", "after": "bbb"});
        assert_eq!(*opened.borrow(), [(target.clone(), Some("src/f0.rs".to_owned())), (target, None)]);
    }
}
