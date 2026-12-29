//! The message tracker (Hayden, t-8sd1wtyn): a thin strip of marks in the free room left of the column, one per
//! message the person sent, to see where they are in a long conversation and find a message again. The pointer or the
//! arrow keys show a message and the start of its answer, a click or Enter goes there.
//!
//! At rest the marks are short and faint, so they don't pull the eye from the text (Hayden, t-t349z6ep). They get
//! clear while the pointer or the keyboard is on the strip.
//!
//! It is not a panel: it takes no width from the conversation and is gone where the column leaves it no room.

use super::*;
use crate::ui::list_nav::{self, Edge, Nav};

/// Fewer messages than this need no finding.
const FEWEST: usize = 3;
/// The free room left of the column the strip needs, in design px. All sizes below are design px too.
const ROOM: f32 = 48.0;
const LEFT: f32 = 12.0;
const WIDTH: f32 = 28.0;
/// Between two marks, and the least before neighbours share one: closer, 2 px marks run together.
const STEP: f32 = 9.0;
const LEAST_STEP: f32 = 5.0;
const MARK: f32 = 2.0;
/// How long a mark is at rest, and on a strip in use when it is neither the current nor the pointed one.
const SHORT: f32 = 10.0;
/// How far the current mark at rest is from the others (`guide`) to `dim`: it can just be told apart (Hayden, t-t349z6ep).
pub(crate) const CURRENT_AT_REST: f32 = 0.5;
/// The strip is at most this much of the feed's height, and takes the pointer this far past its ends.
const SHARE: f32 = 0.7;
const REACH: f32 = 6.0;
const CARD_WIDTH: f32 = 320.0;
const CARD_HEIGHT: f32 = 104.0;
const ANSWER_LINES: usize = 3;
/// How much of an answer is read for its first lines.
const ANSWER_CHARS: usize = 600;

pub(super) struct Tracker {
    /// The message whose card shows, by its place among the marks.
    pointed: Option<usize>,
    /// The item the tracker last went to. Near the end the feed can't put that message at its top, so this keeps its
    /// mark lit until the person scrolls.
    gone_to: Option<usize>,
    /// The mark the last draw lit, so a scroll redraws the cached pane only when another one should be.
    lit: Cell<Option<usize>>,
    pub(super) focus: FocusHandle,
}

impl Tracker {
    pub(super) fn new(cx: &App) -> Self {
        Tracker { pointed: None, gone_to: None, lit: Cell::new(None), focus: cx.focus_handle().tab_stop(true) }
    }

    pub(super) fn forget_jump(&mut self) {
        self.gone_to = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Pointed,
    Current,
    Other,
}

impl Mark {
    /// The mark's length and colour on a strip that is `clear` from 0 (at rest) to 1 (the pointer or the keyboard is on it).
    fn look(self, clear: f32) -> (f32, Hsla) {
        let (quiet, length, color) = match self {
            Mark::Pointed => (c("guide"), 22.0, c("foreground")),
            Mark::Current => (Rgba::interpolate(c("guide").into(), c("dim").into(), CURRENT_AT_REST).into(), 16.0, c("foreground")),
            Mark::Other => (c("guide"), SHORT, c("dim")),
        };
        (f32::interpolate(SHORT, length, clear), Rgba::interpolate(quiet.into(), color.into(), clear).into())
    }
}

/// A fade that ends after about `lasts` and turns around from where it is when the pointer comes and goes quickly.
fn fade(lasts: std::time::Duration) -> SpringConfig {
    // A critically damped spring is within 1% of its target after 6.6 / frequency.
    let frequency = 6.6 / lasts.as_secs_f32();
    SpringConfig::new(frequency * frequency, 2.0 * frequency, 1.0)
}

/// Where the marks sit on a strip `height` px tall.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Strip {
    messages: usize,
    marks: usize,
    height: f32,
}

impl Strip {
    fn fit(messages: usize, room: f32, step: f32, least: f32) -> Self {
        let height = (messages.saturating_sub(1) as f32 * step).min(room.max(0.0));
        let marks = messages.min((height / least) as usize + 1);
        Strip { messages, marks, height }
    }

    fn mark_of(&self, message: usize) -> usize {
        if self.marks >= self.messages { message } else { (message as f32 / (self.messages - 1) as f32 * (self.marks - 1) as f32).round() as usize }
    }

    fn y_of(&self, mark: usize) -> f32 {
        if self.marks <= 1 { 0.0 } else { mark as f32 / (self.marks - 1) as f32 * self.height }
    }

    /// The message nearest `y`: each has its own place on the strip, also where neighbours share a mark.
    fn message_at(&self, y: f32) -> usize {
        let last = self.messages.saturating_sub(1);
        if self.height <= 0.0 { 0 } else { ((y / self.height).clamp(0.0, 1.0) * last as f32).round() as usize }
    }
}

/// The message a feed whose top row is `top` is at: the last one at or above it.
fn message_over(messages: &[usize], top: usize) -> Option<usize> {
    (!messages.is_empty()).then(|| messages.partition_point(|ix| *ix <= top).saturating_sub(1))
}

/// The message at item `ix` as one line, and the start of the turn's last reply, which is its answer: earlier ones
/// say what the agent was about to do.
fn card_words(items: &[Value], ix: usize) -> (String, Option<String>) {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let parts = bubble_segments(items[ix]["text"].as_str().unwrap_or_default());
    let typed = parts.iter().find_map(|part| if let Segment::Text(text) = part { Some(one_line(text)) } else { None });
    let caption = || parts.iter().find_map(|part| if let Segment::Caption(line) = part { Some(one_line(line)) } else { None });
    let message = typed.or_else(caption).unwrap_or_else(|| if parts.is_empty() { "Attached files" } else { "Pasted text" }.to_owned());
    let turn = items[ix + 1..].iter().take_while(|i| i["kind"] != "user");
    let answer = turn.filter(|i| i["kind"] == "assistant" && !is_subagents(i)).filter_map(|i| i["text"].as_str()).filter(|t| !t.trim().is_empty()).last();
    let answer = answer.map(|text| one_line(&markdown_to_plain(&text.chars().take(ANSWER_CHARS).collect::<String>())));
    (message, answer)
}

impl ConversationView {
    /// The items the marks stand for. The messages before a folded `/clear` are not in the feed, so they have none.
    pub(super) fn tracked(&self) -> &[usize] {
        let first = match self.facts.cleared {
            Some(cleared) if !self.open.contains(BEFORE_CLEAR) => self.facts.messages.partition_point(|ix| *ix < cleared),
            _ => 0,
        };
        &self.facts.messages[first..]
    }

    fn current_message(&self) -> Option<usize> {
        let messages = self.tracked();
        let top = self.list.logical_scroll_top().item_ix;
        // A dragged scroll bar does not say so: a message that is neither at the top nor held down by the end was left.
        let gone_to = self.tracker.gone_to.filter(|ix| top == *ix || self.below_view() <= px(1.0));
        if let Some(at) = gone_to.and_then(|ix| messages.iter().position(|m| *m == ix)) {
            return Some(at);
        }
        if self.list.is_following_tail() { messages.len().checked_sub(1) } else { message_over(messages, top) }
    }

    pub(super) fn tracker_moved(&self) -> bool {
        self.strip().is_some() && self.current_message() != self.tracker.lit.get()
    }

    /// A strip that goes while it has the keyboard gives it to the composer, or keys would reach nothing.
    pub(super) fn leave_hidden_tracker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let feed_shows = daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| c.view["view"] == "conversation"));
        if !(feed_shows && self.strip().is_some()) && self.tracker.focus.is_focused(window) {
            self.tracker.pointed = None;
            window.focus(&self.composer.read(cx).focus_handle(cx), cx);
        }
    }

    fn strip(&self) -> Option<Strip> {
        let messages = self.tracked().len();
        if messages < FEWEST || self.lane_padding() < z(ROOM) {
            return None;
        }
        Some(Strip::fit(messages, f32::from(self.feed_height.get()) * SHARE, f32::from(z(STEP)), f32::from(z(LEAST_STEP))))
    }

    fn strip_top(&self, strip: Strip) -> f32 {
        (f32::from(self.feed_height.get()) - strip.height) / 2.0
    }

    fn message_under(&self, position: Point<Pixels>) -> Option<usize> {
        let strip = self.strip()?;
        Some(strip.message_at(f32::from(position.y - self.list.viewport_bounds().top()) - self.strip_top(strip)))
    }

    pub(super) fn point_at(&mut self, message: Option<usize>, cx: &mut Context<Self>) {
        if self.tracker.pointed != message {
            self.tracker.pointed = message;
            cx.notify();
        }
    }

    fn go_to_message(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(ix) = self.tracked().get(at).copied() else { return };
        self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        self.tracker.gone_to = Some(ix);
        cx.notify();
    }

    /// Goes to the person's message before or after the one the feed is at. Past the newest one is the end of the feed.
    pub(super) fn step_message(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(at) = self.current_message() else { return };
        let count = self.tracked().len();
        if older {
            // Inside a long turn, its own message is the one before what shows.
            let inside = self.list.logical_scroll_top();
            let own_is_above = self.tracker.gone_to.is_none() && self.tracked().get(at).is_some_and(|ix| *ix < inside.item_ix || (*ix == inside.item_ix && inside.offset_in_item > px(0.0)));
            self.go_to_message(if own_is_above { at } else { at.saturating_sub(1) }, cx);
        } else if at + 1 < count {
            self.go_to_message(at + 1, cx);
        } else {
            self.jump_to_latest(cx);
        }
    }

    fn tracker_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        if keystroke.key == "escape" {
            self.point_at(None, cx);
            window.focus(&self.composer.read(cx).focus_handle(cx), cx);
            return true;
        }
        let Some(key) = list_nav::nav_key(&keystroke.key) else { return false };
        let at = self.tracker.pointed.or_else(|| self.current_message());
        match list_nav::step(at, key, &list_nav::flat(self.tracked().len()), list_nav::PAGE, Edge::Clamp) {
            Nav::Move(to) => self.point_at(Some(to), cx),
            Nav::Activate(to) => self.go_to_message(to, cx),
            Nav::Fold(..) => {}
            Nav::Stay => self.point_at(at, cx),
        }
        true
    }

    pub(super) fn tracker_strip(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let current = self.current_message();
        self.tracker.lit.set(current);
        let strip = self.strip()?;
        let top = px(self.strip_top(strip));
        let pointed = self.tracker.pointed.map(|at| at.min(strip.messages - 1));
        let (lit, under) = (current.map(|at| strip.mark_of(at)), pointed.map(|at| strip.mark_of(at)));
        let in_use = pointed.is_some() || self.tracker.focus.is_focused(window);
        let found = self.find_marks(self.tracked()).map(|(marked, current)| (marked.into_iter().map(|at| strip.mark_of(at)).collect::<HashSet<usize>>(), current.map(|at| strip.mark_of(at))));
        let mark = move |mark: usize, clear: f32| {
            let kind = if under == Some(mark) {
                Mark::Pointed
            } else if lit == Some(mark) {
                Mark::Current
            } else {
                Mark::Other
            };
            let (width, color) = kind.look(clear);
            // A turn that holds a match keeps its mark's length and takes the find's colour, so the strip shows where they are.
            let color = match &found {
                Some((_, current)) if *current == Some(mark) => c("search_match_current"),
                Some((marked, _)) if marked.contains(&mark) => c("search_match"),
                _ => color,
            };
            div()
                .absolute()
                .left_0()
                .top(z(REACH) + px(strip.y_of(mark)) - z(MARK / 2.0))
                .w(z(width))
                .h(z(MARK))
                .rounded_full()
                .bg(color)
                .when(lit == Some(mark), |d| d.debug_selector(|| "conversation-tracker-current".into()))
        };
        let marks = div().absolute().inset_0().with_spring(
            "conversation-tracker-marks",
            SpringAnimation::new(fade(tokens::motion::SHORT)).to(if in_use { 1.0 } else { 0.0 }).with_epsilon(0.01),
            move |d, clear: f32| d.children((0..strip.marks).map(|at| mark(at, clear.clamp(0.0, 1.0)))),
        );
        let hit = div()
            .id("conversation-tracker")
            .debug_selector(|| "conversation-tracker".into())
            .track_focus(&self.tracker.focus)
            .role(gpui::Role::Button)
            .aria_label("Your messages: arrows choose one, Enter goes there")
            .absolute()
            .left(z(LEFT))
            .top(top - z(REACH))
            .w(z(WIDTH))
            .h(px(strip.height) + z(REACH * 2.0))
            .rounded(z(tokens::radius::SM))
            .cursor_pointer()
            .focus_visible(|s| s.bg(c("hover")))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                // A press that began elsewhere is a text selection passing by.
                if event.pressed_button.is_none() {
                    let under = this.message_under(event.position);
                    this.point_at(under, cx);
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.point_at(None, cx);
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // Enter and Space come through `tracker_key`.
                if event.is_keyboard() {
                    return;
                }
                if let Some(at) = this.message_under(event.position()) {
                    this.go_to_message(at, cx);
                }
                // The press took the keyboard; typing goes on in the composer.
                window.focus(&this.composer.read(cx).focus_handle(cx), cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.tracker_key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(marks);
        let card = pointed.and_then(|at| self.tracker_card(at, f32::from(top) + strip.y_of(strip.mark_of(at))));
        Some(div().absolute().inset_0().child(hit).children(card).into_any_element())
    }

    /// The card beside the mark at `y`. It only shows: the pointer goes through it to the feed.
    fn tracker_card(&self, at: usize, y: f32) -> Option<AnyElement> {
        let ix = *self.tracked().get(at)?;
        let (message, answer) = daemon::with_conversation(&self.session, &self.agent, |c| c.filter(|c| ix < c.items.len()).map(|c| card_words(&c.items, ix)))?;
        let (height, edge) = (f32::from(z(CARD_HEIGHT)), f32::from(z(space::ROW)));
        let lowest = (f32::from(self.feed_height.get()) - height - edge).max(edge);
        Some(
            div()
                .debug_selector(|| "conversation-tracker-card".into())
                .absolute()
                .left(z(LEFT + WIDTH + space::ROW))
                .top(px((y - height / 2.0).clamp(edge, lowest)))
                .w(z(CARD_WIDTH))
                .max_h(z(CARD_HEIGHT))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(z(space::TIGHT))
                .px(z(space::CARD))
                .py(z(12.0))
                .rounded(z(tokens::radius::XL))
                .bg(c("popover"))
                .border_1()
                .border_color(c("panel_border"))
                .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(4.0)), blur_radius: px(16.0), spread_radius: px(0.0), inset: false }])
                .child(div().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(message))
                .children(answer.map(|answer| div().line_clamp(ANSWER_LINES).text_ellipsis().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(answer)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    // gpui's glob import brings its own `test` attribute.
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn every_message_of_a_long_conversation_has_a_place_on_the_strip() {
        let strip = Strip::fit(200, 400.0, 9.0, 5.0);
        assert_eq!((strip.marks, strip.height), (81, 400.0), "marks stay 5 px apart");
        assert_eq!((strip.mark_of(0), strip.mark_of(199)), (0, 80));
        for message in 0..200 {
            assert_eq!(strip.message_at(message as f32 / 199.0 * 400.0), message);
        }
        assert_eq!((strip.message_at(-20.0), strip.message_at(900.0)), (0, 199));
    }

    #[test]
    fn a_short_conversation_keeps_its_marks_together() {
        let strip = Strip::fit(4, 400.0, 9.0, 5.0);
        assert_eq!(strip, Strip { messages: 4, marks: 4, height: 27.0 });
        assert_eq!((0..4).map(|m| strip.y_of(strip.mark_of(m))).collect::<Vec<_>>(), [0.0, 9.0, 18.0, 27.0]);
    }

    #[test]
    fn a_feed_without_a_height_yet_has_one_mark_and_no_division_by_zero() {
        let strip = Strip::fit(5, 0.0, 9.0, 5.0);
        assert_eq!((strip.marks, strip.mark_of(4), strip.y_of(0), strip.message_at(3.0)), (1, 0, 0.0, 0));
    }

    #[test]
    fn the_place_is_the_message_whose_turn_is_at_the_top() {
        let messages = [2, 5, 9];
        assert_eq!([0, 2, 4, 5, 8, 9, 40].map(|top| message_over(&messages, top)), [0, 0, 0, 1, 1, 2, 2].map(Some));
        assert_eq!(message_over(&[], 3), None);
    }

    #[test]
    fn the_card_has_the_message_and_the_start_of_the_turns_last_reply() {
        let items = [
            json!({"kind": "user", "text": "Fix\nthe login"}),
            json!({"kind": "assistant", "text": "Let me look."}),
            json!({"kind": "tool", "tool": {}}),
            json!({"kind": "assistant", "text": "## Done\n\nThe **login** works."}),
            json!({"kind": "user", "text": ""}),
        ];
        assert_eq!(card_words(&items, 0), ("Fix the login".to_owned(), Some("Done The login works.".to_owned())));
        assert_eq!(card_words(&items, 4), ("Attached files".to_owned(), None));
    }

    struct Pane(Entity<ConversationView>, Pixels);

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.1).h(px(600.0)).child(self.0.clone())
        }
    }

    fn redraw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    /// A pane `width` px wide with `turns` messages, each with an answer of a few lines.
    fn pane<'a>(session: &str, turns: usize, width: f32, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        let items: Vec<Value> = (0..turns)
            .flat_map(|n| {
                [
                    json!({"id": format!("u{n}"), "kind": "user", "text": format!("Question {n}")}),
                    json!({"id": format!("a{n}"), "kind": "assistant", "text": format!("Answer {n}.\n\nMore.\n\nAnd more.")}),
                ]
            })
            .collect();
        daemon::set_conversation(session, "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        let props = json!({"session": session, "agent": "claude"});
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&props, window, cx)), px(width)));
        cx.simulate_resize(size(px(width), px(600.0)));
        redraw(cx);
        (pane.read_with(cx, |p, _| p.0.clone()), cx)
    }

    #[gpui::test]
    fn the_strip_shows_only_with_room_beside_the_column_and_messages_to_find(cx: &mut TestAppContext) {
        let (_, cx) = pane("s-tracker-narrow", 20, 720.0, cx);
        assert!(cx.debug_bounds("conversation-tracker").is_none(), "no room beside the column");
    }

    #[gpui::test]
    fn a_short_conversation_has_no_strip(cx: &mut TestAppContext) {
        let (_, cx) = pane("s-tracker-short", FEWEST - 1, 1400.0, cx);
        assert!(cx.debug_bounds("conversation-tracker").is_none());
    }

    #[gpui::test]
    fn the_pointer_shows_a_message_and_a_click_goes_there(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-click", 200, 1400.0, cx);
        let strip = cx.debug_bounds("conversation-tracker").expect("200 messages have a strip");
        assert!(strip.size.height < px(440.0), "the strip stays inside the feed: {strip:?}");
        assert_eq!(view.read_with(cx, |v, _| v.current_message()), Some(199), "a feed at its end is at the newest message");

        let first = point(strip.center().x, strip.top() + px(2.0));
        cx.simulate_mouse_move(first, None, Modifiers::default());
        redraw(cx);
        let card = cx.debug_bounds("conversation-tracker-card").expect("the pointer opens the card");
        assert!(card.left() >= strip.right(), "the card leaves the strip free: {card:?}");
        assert_eq!(view.read_with(cx, |v, _| v.tracker.pointed), Some(0));

        cx.simulate_click(first, Modifiers::default());
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| (v.list.logical_scroll_top().item_ix, v.current_message())), (0, Some(0)));
        let composer = view.read_with(cx, |v, cx| v.composer.read(cx).focus_handle(cx));
        assert!(cx.update(|window, _| composer.is_focused(window)), "typing goes on in the composer");

        cx.simulate_mouse_move(point(px(700.0), px(300.0)), None, Modifiers::default());
        redraw(cx);
        assert!(cx.debug_bounds("conversation-tracker-card").is_none(), "the card goes with the pointer");
    }

    #[test]
    fn marks_are_short_and_fainter_at_rest_than_on_a_strip_in_use() {
        for mark in [Mark::Pointed, Mark::Current, Mark::Other] {
            assert_eq!(mark.look(0.0).0, SHORT, "{mark:?}: no mark is longer than the others at rest");
        }
        let close = |drawn: Hsla, wanted: Rgba| {
            let drawn = drawn.to_rgb();
            (drawn.r - wanted.r).abs().max((drawn.g - wanted.g).abs()).max((drawn.b - wanted.b).abs()) < 0.005
        };
        for (mark, clear, token) in [(Mark::Pointed, 0.0, "guide"), (Mark::Other, 0.0, "guide"), (Mark::Pointed, 1.0, "foreground"), (Mark::Current, 1.0, "foreground"), (Mark::Other, 1.0, "dim")] {
            assert!(close(mark.look(clear).1, c(token).to_rgb()), "{mark:?} at {clear} is {token}");
        }
        let between = Rgba::interpolate(c("guide").to_rgb(), c("dim").to_rgb(), CURRENT_AT_REST);
        assert!(close(Mark::Current.look(0.0).1, between), "at rest the current mark is between the others and dim");
        assert!(Mark::Pointed.look(1.0).0 > Mark::Current.look(1.0).0 && Mark::Current.look(1.0).0 > SHORT);
    }

    #[gpui::test]
    fn the_strip_gets_clear_with_the_pointer_or_the_keyboard_and_rests_without(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-quiet", 30, 1400.0, cx);
        let current = |cx: &mut VisualTestContext| {
            for _ in 0..60 {
                cx.executor().advance_clock(std::time::Duration::from_millis(16));
                redraw(cx);
            }
            cx.debug_bounds("conversation-tracker-current").expect("one mark is the current one")
        };
        let (rest, strip) = (current(cx), cx.debug_bounds("conversation-tracker").unwrap());
        assert_eq!(rest.size.width, z(SHORT));

        cx.simulate_mouse_move(point(strip.center().x, strip.top() + px(2.0)), None, Modifiers::default());
        let clear = current(cx);
        assert_eq!(clear.size.width, z(16.0), "the pointer on another mark makes the whole strip clear");
        assert_eq!((clear.origin, cx.debug_bounds("conversation-tracker")), (rest.origin, Some(strip)), "nothing moves");
        cx.simulate_mouse_move(point(px(700.0), px(300.0)), None, Modifiers::default());
        assert_eq!(current(cx), rest, "the strip rests when the pointer goes");

        view.update_in(cx, |v, window, cx| window.focus(&v.tracker.focus, cx));
        assert_eq!(current(cx), clear, "the keyboard makes it clear before an arrow is pressed");
        cx.simulate_keystrokes("escape");
        assert_eq!(current(cx), rest);

        cx.update(|_, cx| cx.set_reduce_motion(true));
        view.update_in(cx, |v, window, cx| window.focus(&v.tracker.focus, cx));
        redraw(cx);
        assert_eq!(cx.debug_bounds("conversation-tracker-current"), Some(clear), "with reduced motion there is no fade");
    }

    #[gpui::test]
    fn a_message_the_end_holds_down_stays_lit_until_the_person_scrolls(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-end", 40, 1400.0, cx);
        view.update(cx, |v, cx| v.go_to_message(38, cx));
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.current_message()), Some(38));
        let feed = cx.debug_bounds("conversation-items").unwrap();
        cx.simulate_event(ScrollEvent { position: feed.center(), delta: ScrollDelta::Pixels(point(px(0.0), px(400.0))), ..Default::default() });
        redraw(cx);
        let (at, over) = view.read_with(cx, |v, _| (v.current_message(), message_over(v.tracked(), v.list.logical_scroll_top().item_ix)));
        assert_eq!(at, over, "after a scroll the place is what shows");
        assert_eq!(view.read_with(cx, |v, _| v.tracker.lit.get()), at, "and the strip was drawn again for it");
    }

    #[gpui::test]
    fn the_keyboard_walks_the_messages_and_esc_returns_to_the_composer(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-keys", 30, 1400.0, cx);
        view.update_in(cx, |v, window, cx| window.focus(&v.tracker.focus, cx));
        redraw(cx);
        cx.simulate_keystrokes("up up");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.tracker.pointed), Some(27));
        assert!(cx.debug_bounds("conversation-tracker-card").is_some());
        cx.simulate_keystrokes("home enter");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.list.logical_scroll_top().item_ix), 0);
        cx.simulate_keystrokes("escape");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.tracker.pointed), None);
        let composer = view.read_with(cx, |v, cx| v.composer.read(cx).focus_handle(cx));
        assert!(cx.update(|window, _| composer.is_focused(window)));

        cx.simulate_keystrokes("alt-down alt-down");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.current_message()), Some(2), "Alt and the arrows step from the composer");
        cx.simulate_keystrokes("alt-up");
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.current_message()), Some(1));
    }

    #[gpui::test]
    fn a_strip_that_goes_gives_the_keyboard_to_the_composer(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-gone", 5, 1400.0, cx);
        let (strip, composer) = view.read_with(cx, |v, cx| (v.tracker.focus.clone(), v.composer.read(cx).focus_handle(cx)));
        let show = |kind: &str, messages: usize, cx: &mut VisualTestContext| {
            let items: Vec<Value> = (0..messages).map(|n| json!({"id": format!("u{n}"), "kind": "user", "text": "Hi"})).collect();
            daemon::set_conversation("s-tracker-gone", "claude", json!({"view": kind, "agent": "claude", "status": "idle", "items": items}));
            view.update(cx, |_, cx| cx.notify());
            redraw(cx);
        };
        for (kind, messages) in [("conversation", 1), ("terminal", 5)] {
            show("conversation", 5, cx);
            cx.update(|window, cx| window.focus(&strip, cx));
            redraw(cx);
            assert!(cx.debug_bounds("conversation-tracker").is_some() && cx.update(|window, _| strip.is_focused(window)));
            show(kind, messages, cx);
            assert!(cx.debug_bounds("conversation-tracker").is_none(), "{kind} with {messages}");
            assert!(cx.update(|window, _| composer.is_focused(window)), "{kind} with {messages}");
        }
    }

    #[gpui::test]
    fn messages_before_a_folded_clear_have_no_mark(cx: &mut TestAppContext) {
        let (view, cx) = pane("s-tracker-clear", 1, 1400.0, cx);
        let message = |n: usize| json!({"id": format!("u{n}"), "kind": "user", "text": "Hi"});
        let clear = json!({"id": "clear", "kind": "event", "event": {"kind": "cleared", "summary": "Context cleared"}});
        let items = json!([message(0), message(1), clear, message(2), message(3), message(4)]);
        daemon::set_conversation("s-tracker-clear", "claude", json!({"view": "conversation", "agent": "claude", "status": "idle", "items": items}));
        view.update(cx, |_, cx| cx.notify());
        redraw(cx);
        assert_eq!(view.read_with(cx, |v, _| v.tracked().to_vec()), [3, 4, 5]);
        view.update(cx, |v, cx| v.toggle_before_clear(2, cx));
        assert_eq!(view.read_with(cx, |v, _| v.tracked().len()), 5);
    }
}
