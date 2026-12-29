//! The share chip in a shared conversation's bar: the guests who are in, or who types. A click shows the share's People pane. The shares
//! come from the daemon (`daemon::with_shares`).

use std::collections::BTreeMap;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{ConversationView, ConversationViewEvent, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::state::GuestState;
use crate::sharing::typing::{Typist, typing_line};
use crate::sharing::{Guest, Share, chat, chat_view};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::{self, Icon, sidebar_icons, tokens};

const ANCHOR: &str = "conversation-share";
/// Tiles drawn in the chip before the rest become "+n".
const TILES: usize = 3;
/// The room the chip keeps for its guests: three tiles and the gaps between them. "Waiting" and one guest take the same room, so the
/// chip never changes width when a guest comes or goes.
fn tiles_room() -> f32 {
    TILES as f32 * tokens::size::GUEST_TILE + (TILES - 1) as f32 * space::ROW
}

/// The pane width under which the bar of a shared conversation drops its words and folds the tiles: with all three tiles the buttons take
/// about 200 px, and the name needs room beside them.
const NARROW: f32 = 300.0;

/// The room of the folded chip's count: a share has at most four guests, so one digit.
const COUNT_ROOM: f32 = 12.0;

impl ConversationView {
    pub(super) fn bar_is_narrow(&self) -> bool {
        let width = self.pane_width.get();
        width > px(0.0) && width < z(NARROW)
    }

    /// This conversation's share that has not ended, as the daemon last said.
    pub(super) fn live_share(&self) -> Option<Share> {
        daemon::with_shares(|shares| shares.of_conversation(&self.session, &self.agent).cloned())
    }

    /// The host's words changed at `now`: tells the share's guests the host types, the first time and then at most every
    /// `typing::REPEAT`, and that it stopped when the box is empty. A conversation with no live share calls nothing.
    pub(super) fn typing_edited_at(&mut self, now: Instant, cx: &mut Context<Self>) {
        let share = self.live_share().filter(|_| self.guest.is_none());
        let empty = self.composer.read(cx).value().trim().is_empty();
        if let Some(on) = self.typing.edited(now, empty, share.is_some())
            && let Some(share) = share
        {
            cx.emit(ConversationViewEvent::Typing { share: share.qualified_id(), on });
        }
    }

    /// Send or a blur: the host does not type now. A stop goes out only when a ping is out.
    pub(super) fn stop_typing(&mut self, cx: &mut Context<Self>) {
        if let (Some(on), Some(share)) = (self.typing.stop(), self.live_share()) {
            cx.emit(ConversationViewEvent::Typing { share: share.qualified_id(), on });
        }
    }

    /// Every share of this conversation that has not ended, oldest first.
    pub(super) fn live_shares(&self) -> Vec<Share> {
        daemon::with_shares(|shares| shares.live_of_conversation(&self.session, &self.agent).into_iter().cloned().collect())
    }

    /// Whether the shares moved since the last draw, so the cached pane draws again.
    pub(super) fn sync_share(&mut self) -> bool {
        let seen = daemon::share_changes();
        std::mem::replace(&mut self.seen_shares, seen) != seen
    }

    /// The shares that have their Chat pane on screen, each with whether it shows the newest line.
    pub fn set_chats_shown(&mut self, shown: &BTreeMap<String, bool>, cx: &mut Context<Self>) {
        if self.chats_shown != *shown {
            self.chats_shown.clone_from(shown);
            cx.notify();
        }
    }

    /// Opens the share's Chat pane beside this one, or closes it again.
    pub(super) fn chat_button(&self, share: &Share, cx: &mut Context<Self>) -> AnyElement {
        let id = share.qualified_id();
        let pane = self.chats_shown.get(&id).copied();
        let shown = pane.is_some();
        let unread = if pane == Some(true) { 0 } else { chat::unread_of(&id) };
        chat_view::button("conversation-chat", &crate::programs::name(&share.agent), unread, shown)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConversationViewEvent::ToggleChat { share: id.clone() })))
            .into_any_element()
    }

    /// The chip of a shared conversation: the share mark and the tiles of the guests who are in, faded for one whose connection is lost. It sits in the bar's trailing slot, left of
    /// the buttons that stay put, so it moves nothing when it comes. `folded` shows how many guests are in instead of their tiles.
    pub(super) fn share_chip(&self, share: &Share, folded: bool, cx: &mut Context<Self>) -> AnyElement {
        let guests: Vec<&Guest> = share.present().collect();
        let shown = guests
            .iter()
            .take(TILES)
            .map(|g| guest_avatar(g.initials(), Some(g.id), ("conversation-share-tile", usize::from(g.id))).when(g.state == GuestState::Lost, |d| d.opacity(tokens::fade::INACTIVE)))
            .collect::<Vec<_>>();
        let more = guests.len().saturating_sub(TILES);
        let tip = match guests.len() {
            0 => "Shared: no guest is in yet".to_owned(),
            1 => format!("Shared with {}", guests[0].shown_name()),
            n => format!("Shared with {n} guests"),
        };
        let (label, id) = (tip.clone(), share.qualified_id());
        div()
            .id(ANCHOR)
            .debug_selector(|| ANCHOR.into())
            .track_focus(&self.share_focus)
            .focus_visible(|s| s.bg(c("hover")))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::ROW))
            .h(z(sidebar_icons::HEADER_BUTTON))
            .px(z(space::ROW))
            .rounded(z(tokens::radius::CONTROL_SM))
            .text_size(z(tokens::text::CAPTION))
            .text_color(c("dim"))
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .tooltip(ui::tip(tip))
            .aria_label(label)
            .child(div().flex_none().debug_selector(|| "conversation-share-mark".into()).child(ui::icon(Icon::Share, sidebar_icons::ROW_ICON, c("dim"))))
            .child(div().flex().items_center().justify_start().gap(z(space::ROW)).min_w(z(if folded { COUNT_ROOM } else { tiles_room() })).map(|d| {
                if folded {
                    d.child(div().debug_selector(|| "conversation-share-folded".into()).child(guests.len().to_string()))
                } else {
                    d.children(shown)
                        .when(more > 0, |d| d.child(div().flex_none().debug_selector(|| "conversation-share-more".into()).child(format!("+{more}"))))
                        .when(guests.is_empty(), |d| d.child("Waiting"))
                }
            }))
            .child(self.anchors.track(ANCHOR))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConversationViewEvent::ShowPeople { share: id.clone() })))
            .into_any_element()
    }

    /// The line above the message box while the conversation is shared: who of its guests types (`typing::typing_line`).
    pub(super) fn host_typing_line(&self) -> Option<AnyElement> {
        let shares = self.live_shares();
        if shares.is_empty() {
            return None;
        }
        Some(typing_line("conversation-typing-line", &shares.iter().flat_map(typists).collect::<Vec<_>>()))
    }
}

/// The allowed guests who type, in their colours. The host never sees itself.
fn typists(share: &Share) -> Vec<Typist> {
    share.allowed().filter(|g| g.typing).map(|g| Typist { name: g.shown_name(), guest: Some(g.id) }).collect()
}

#[cfg(test)]
mod tests {
    use crate::conversation_view::{ConversationView, ConversationViewEvent};
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;
    use std::time::Duration;

    /// What the conversation asked the window for, as `command share guest`.
    struct Host {
        view: Entity<ConversationView>,
        asked: Vec<String>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    fn open_shared<'a>(cx: &'a mut TestAppContext, session: &str, share: serde_json::Value) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        crate::daemon::set_conversation(session, "claude", json!({ "session": session, "view": "conversation", "agent": "claude", "status": "idle", "items": [] }));
        let props = json!({ "session": session, "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&props, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &ConversationViewEvent, _| match event {
                ConversationViewEvent::ShowPeople { share } => this.asked.push(format!("people {share}")),
                ConversationViewEvent::ToggleChat { share } => this.asked.push(format!("chat {share}")),
                ConversationViewEvent::Typing { share, on } => this.asked.push(format!("typing {share} {on}")),
                _ => {}
            });
            Host { view, asked: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        crate::daemon::apply_share_for_test(share);
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        cx.run_until_parked();
        draw(cx);
        (host, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn share_of(session: &str, id: &str, guests: serde_json::Value) -> serde_json::Value {
        json!({ "id": id, "machine": "local", "session": session, "agent": "claude", "state": "live", "history": true, "created_at": 1, "guests": guests })
    }

    #[gpui::test]
    fn the_chat_button_counts_unread_lines_and_the_feed_draws_none(cx: &mut TestAppContext) {
        let mut share = share_of("chat-button", "sh-chat-button", json!([]));
        share["chat"] = json!([{ "id": "c1", "from": 1, "name": "Mia", "text": "hi", "at": 1 }, { "id": "c2", "from": 0, "name": "Me", "text": "hello", "at": 2 }]);
        let (host, cx) = open_shared(cx, "chat-button", share);
        assert!(cx.debug_bounds("conversation-chat-count").is_some(), "Mia's line is unread");
        let button = cx.debug_bounds("conversation-chat").expect("a shared conversation has the chat button");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        assert_eq!(cx.read(|cx| host.read(cx).asked.clone()), ["chat local/sh-chat-button"]);

        let shown = std::collections::BTreeMap::from([("local/sh-chat-button".to_owned(), false)]);
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.set_chats_shown(&shown, cx)));
        draw(cx);
        assert!(cx.debug_bounds("conversation-chat-count").is_some(), "the person reads further up in the pane: the line below is still unread");
        let shown = shown.into_keys().map(|share| (share, true)).collect();
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.set_chats_shown(&shown, cx)));
        draw(cx);
        assert!(cx.debug_bounds("conversation-chat-count").is_none(), "nothing is unread while the pane shows the newest line");
        assert_eq!(cx.debug_bounds("conversation-chat"), Some(button), "and the button stays where it was");
    }

    #[gpui::test]
    fn a_shared_conversation_shows_the_chip_with_its_guests_and_a_click_asks_for_the_people(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        crate::daemon::set_conversation("chip-s", "claude", json!({ "session": "chip-s", "view": "conversation", "agent": "claude", "status": "idle", "items": [] }));
        let props = json!({ "session": "chip-s", "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&props, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &ConversationViewEvent, _| {
                if let ConversationViewEvent::ShowPeople { share } = event {
                    this.asked.push(format!("people {share}"));
                }
            });
            Host { view, asked: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("conversation-share").is_none(), "an unshared conversation has no chip");

        crate::daemon::apply_share_for_test(share_of(
            "chip-s",
            "sh-chip",
            json!([{ "id": 1, "name": "Mia Lind", "state": "allowed", "words": ["amber", "tiger"] }, { "id": 2, "name": "Jo", "state": "left", "words": ["tin", "moss"] }, { "id": 3, "name": "Sam", "state": "lost", "words": ["oak", "fern"] }]),
        ));
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        cx.run_until_parked();
        draw(cx);
        let chip = cx.debug_bounds("conversation-share").expect("a shared conversation shows its chip");
        assert!(cx.debug_bounds("conversation-share-tile-1").is_some(), "the guest who is in has a tile");
        assert!(cx.debug_bounds("conversation-share-tile-2").is_none(), "the one who left has none");
        assert!(cx.debug_bounds("conversation-share-tile-3").is_some(), "one who may still come back keeps the tile");
        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(asked(&host, cx), ["people local/sh-chip"], "a click shows who is in the share");
    }

    #[gpui::test]
    fn the_chip_keeps_its_width_whether_it_waits_or_has_one_or_three_guests_in(cx: &mut TestAppContext) {
        let guest = |id: u8, name: &str| json!({ "id": id, "name": name, "state": "allowed", "words": ["amber", "tiger"] });
        let (host, cx) = open_shared(cx, "width-s", share_of("width-s", "sh-width", json!([])));
        let width = |cx: &mut VisualTestContext| cx.debug_bounds("conversation-share").expect("the chip is drawn").size.width;
        let waiting = width(cx);
        for guests in [json!([guest(1, "Mia Lind")]), json!([guest(1, "Mia Lind"), guest(2, "Jo Kim"), guest(3, "Sam Roe")])] {
            crate::daemon::apply_share_for_test(share_of("width-s", "sh-width", guests));
            host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
            cx.run_until_parked();
            draw(cx);
            assert_eq!(width(cx), waiting, "guests coming in do not move what is beside the chip");
        }
    }

    #[gpui::test]
    fn a_narrow_pane_folds_the_tiles_and_keeps_every_button_in_the_bar_and_send_in_the_box(cx: &mut TestAppContext) {
        let guests: Vec<_> = (1..=4).map(|id| json!({ "id": id, "name": "Wu Ma", "state": "allowed", "words": ["a", "b"] })).collect();
        let (_host, cx) = open_shared(cx, "slim-s", share_of("slim-s", "sh-slim", json!(guests)));
        let long = json!({ "session": "slim-s", "view": "conversation", "agent": "claude", "status": "idle", "items": [], "model": "a-model-with-a-long-name", "effort": "high" });
        crate::daemon::set_conversation("slim-s", "claude", long);
        assert!(cx.debug_bounds("conversation-share-tile-1").is_some() && cx.debug_bounds("conversation-share-folded").is_none());
        for width in [299.0, 220.0, 180.0] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(600.0)));
            for _ in 0..3 {
                cx.run_until_parked();
                draw(cx);
            }
            assert!(cx.debug_bounds("conversation-share-tile-1").is_none() && cx.debug_bounds("conversation-share-folded").is_some(), "at {width} the tiles are a count");
            for button in ["conversation-chat", "conversation-share", "conversation-interrupt", "conversation-to-terminal"] {
                let at = cx.debug_bounds(button).unwrap_or_else(|| panic!("{button} is not drawn"));
                assert!(at.left() >= gpui::px(0.0) && at.right() <= gpui::px(width), "{button} at {at:?} in a pane of {width}");
            }
            let (area, send) = (cx.debug_bounds("conversation-composer-area").unwrap(), cx.debug_bounds("conversation-send-rest").unwrap());
            assert!(send.right() < area.right() - gpui::px(10.0), "at {width} send {send:?} stays inside the box in {area:?}");
        }
    }

    #[gpui::test]
    fn the_chip_takes_focus_from_the_keyboard_and_enter_and_space_press_it(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "focus-s", share_of("focus-s", "sh-focus", json!([])));
        cx.update(|window, cx| host.read(cx).view.read(cx).share_focus.clone().focus(window, cx));
        crate::ui::switch::tests::press(cx, "enter");
        crate::ui::switch::tests::press(cx, "space");
        assert_eq!(asked(&host, cx), ["people local/sh-focus", "people local/sh-focus"]);
    }

    fn view_of(host: &gpui::Entity<Host>, cx: &mut VisualTestContext) -> Entity<ConversationView> {
        cx.read(|cx| host.read(cx).view.clone())
    }

    fn news(host: &gpui::Entity<Host>, cx: &mut VisualTestContext, share: serde_json::Value) {
        crate::daemon::apply_share_for_test(share);
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        cx.run_until_parked();
        draw(cx);
    }

    fn asked(host: &gpui::Entity<Host>, cx: &mut VisualTestContext) -> Vec<String> {
        host.read_with(cx, |host, _| host.asked.clone())
    }

    fn center_y(bounds: gpui::Bounds<gpui::Pixels>) -> f32 {
        f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0
    }

    fn center_x(bounds: gpui::Bounds<gpui::Pixels>) -> f32 {
        f32::from(bounds.origin.x) + f32::from(bounds.size.width) / 2.0
    }

    #[gpui::test]
    fn initials_sit_centred_inside_their_disc(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Hayden Work", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Wu Ma", "state": "allowed", "words": ["c", "d"] }]);
        let (_host, cx) = open_shared(cx, "disc-s", share_of("disc-s", "sh-disc", guests));
        for disc in ["conversation-share-tile-1", "conversation-share-tile-2"] {
            let outer = cx.debug_bounds(disc).unwrap_or_else(|| panic!("{disc} is not drawn"));
            let text: &'static str = Box::leak(format!("{disc}-initials").into_boxed_str());
            let inner = cx.debug_bounds(text).unwrap_or_else(|| panic!("{text} is not drawn"));
            let air = gpui::px(2.0);
            assert!(inner.left() - outer.left() >= air && outer.right() - inner.right() >= air, "{disc}: also the widest letters keep off the edge: {outer:?} {inner:?}");
            assert!(inner.top() >= outer.top() && inner.bottom() <= outer.bottom(), "{disc}: {outer:?} {inner:?}");
            assert!((center_x(outer) - center_x(inner)).abs() <= 1.0 && (center_y(outer) - center_y(inner)).abs() <= 1.0, "{disc}: the initials are centred: {outer:?} {inner:?}");
        }
    }

    #[gpui::test]
    fn the_mark_the_discs_and_the_count_of_the_chip_have_even_space_between_them(cx: &mut TestAppContext) {
        let guests: Vec<_> = (1..=4).map(|id| json!({ "id": id, "name": "Wu Ma", "state": "allowed", "words": ["a", "b"] })).collect();
        let (_host, cx) = open_shared(cx, "even-s", share_of("even-s", "sh-even", json!(guests)));
        let bounds = |cx: &mut VisualTestContext, id: &'static str| cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
        let parts = ["conversation-share-mark", "conversation-share-tile-1", "conversation-share-tile-2", "conversation-share-tile-3", "conversation-share-more"].map(|id| bounds(cx, id));
        let gaps: Vec<f32> = parts.windows(2).map(|pair| f32::from(pair[1].left() - pair[0].right())).collect();
        assert!(gaps.iter().all(|gap| (gap - gaps[0]).abs() <= 0.5 && *gap >= 6.0), "{gaps:?}");
    }

    fn type_words(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str) {
        let view = view_of(host, cx);
        cx.update(|window, cx| {
            let composer = view.read(cx).composer.clone();
            composer.update(cx, |field, cx| field.set_value(text, window, cx));
        });
    }

    fn edited(host: &Entity<Host>, cx: &mut VisualTestContext, now: std::time::Instant) {
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.typing_edited_at(now, cx)));
    }

    #[gpui::test]
    fn the_hosts_composer_pings_on_the_first_edit_then_every_three_seconds_and_stops_on_empty_blur_and_send(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "tp-s", share_of("tp-s", "sh-tp", json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }])));
        let t0 = std::time::Instant::now();
        type_words(&host, cx, "h");
        edited(&host, cx, t0);
        edited(&host, cx, t0 + Duration::from_secs(1));
        assert_eq!(asked(&host, cx), ["typing local/sh-tp true"], "the first edit pings once and the next within three seconds does not");
        edited(&host, cx, t0 + Duration::from_secs(60));
        assert_eq!(asked(&host, cx).len(), 2, "an edit after three seconds pings again");
        type_words(&host, cx, "");
        edited(&host, cx, t0 + Duration::from_secs(61));
        assert_eq!(asked(&host, cx).last().map(String::as_str), Some("typing local/sh-tp false"), "an empty box stops it");
        edited(&host, cx, t0 + Duration::from_secs(62));
        assert_eq!(asked(&host, cx).len(), 3, "and says so once");

        type_words(&host, cx, "again");
        edited(&host, cx, t0 + Duration::from_secs(120));
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        composer.update(cx, |_, cx| cx.emit(gpui_base::input::InputEvent::Blur));
        assert_eq!(asked(&host, cx).last().map(String::as_str), Some("typing local/sh-tp false"), "a blur stops it");
        assert_eq!(asked(&host, cx).len(), 5);

        edited(&host, cx, t0 + Duration::from_secs(180));
        view_of(&host, cx).update(cx, |view, cx| view.stop_typing(cx));
        assert_eq!(asked(&host, cx).iter().rev().take(2).cloned().collect::<Vec<_>>(), ["typing local/sh-tp false", "typing local/sh-tp true"], "a send stops it");
    }

    #[gpui::test]
    fn a_conversation_with_no_live_share_makes_no_typing_call(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "tn-s", share_of("another-s", "sh-other", json!([])));
        type_words(&host, cx, "hello");
        edited(&host, cx, std::time::Instant::now());
        let view = view_of(&host, cx);
        let composer = cx.read(|cx| view.read(cx).composer.clone());
        composer.update(cx, |_, cx| cx.emit(gpui_base::input::InputEvent::Blur));
        view_of(&host, cx).update(cx, |view, cx| view.stop_typing(cx));
        assert!(asked(&host, cx).is_empty());
    }

    fn typing_guests(typing: &[u8]) -> serde_json::Value {
        let guest = |id: u8, name: &str| json!({ "id": id, "name": name, "state": "allowed", "words": ["a", "b"], "typing": typing.contains(&id) });
        json!([guest(1, "Alex"), guest(2, "Sam"), guest(3, "Jo")])
    }

    #[gpui::test]
    fn the_line_above_the_box_names_who_types_while_the_chip_stays_put(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "tw-s", share_of("tw-s", "sh-tw", typing_guests(&[])));
        draw(cx);
        let rest: Vec<_> = ["conversation-share", "conversation-share-tile-1", "conversation-typing-line", "conversation-composer-area"].iter().map(|s| (*s, cx.debug_bounds(s))).collect();
        assert!(rest.iter().all(|(_, b)| b.is_some()), "the chip, its tiles and the reserved line are drawn: {rest:?}");
        assert!(cx.debug_bounds("conversation-typing-line-words").is_none(), "nobody types: the line is empty");
        for (who, words) in [(&[1u8][..], "Alex is typing"), (&[1, 2][..], "Alex and Sam are typing"), (&[1, 2, 3][..], "3 people are typing")] {
            news(&host, cx, share_of("tw-s", "sh-tw", typing_guests(who)));
            let share = view_of(&host, cx).read_with(cx, |view, _| view.live_share().expect("the share"));
            let typists = super::typists(&share);
            assert_eq!(typists.iter().map(|t| t.guest).collect::<Vec<_>>(), who.iter().map(|id| Some(*id)).collect::<Vec<_>>(), "each typist in its guest colour");
            let names: Vec<String> = typists.iter().map(|t| t.name.clone()).collect();
            assert_eq!(crate::sharing::typing::typing_words(&names).as_deref(), Some(words));
            assert!(cx.debug_bounds("conversation-typing-line-words").is_some(), "the line shows the words");
            let tiles = ["conversation-typing-tile-0", "conversation-typing-tile-1", "conversation-typing-tile-2"];
            assert_eq!(tiles.iter().filter(|tile| cx.debug_bounds(tile).is_some()).count(), who.len(), "a disc per typist");
            for (selector, before) in &rest {
                assert_eq!(cx.debug_bounds(selector), *before, "{selector} keeps its bounds while {words}");
            }
        }
        news(&host, cx, share_of("tw-s", "sh-tw", typing_guests(&[])));
        assert!(cx.debug_bounds("conversation-typing-line-words").is_none(), "when the typing stops the line is empty again");
        for (selector, before) in &rest {
            assert_eq!(cx.debug_bounds(selector), *before, "{selector}");
        }
    }

    #[gpui::test]
    fn a_long_name_typing_is_cut_in_the_line_and_whole_in_its_tooltip_and_label(cx: &mut TestAppContext) {
        let long = "Maximiliana Featherstonehaugh-Delacroix";
        let guests = |typing: bool| json!([{ "id": 1, "name": long, "state": "allowed", "words": ["a", "b"], "typing": typing }, { "id": 2, "name": "Sam", "state": "allowed", "words": ["c", "d"], "typing": typing }]);
        let (host, cx) = open_shared(cx, "tl-s", share_of("tl-s", "sh-tl", guests(false)));
        // Narrow enough that the words cannot fit, so the cut is what keeps them on one line.
        cx.simulate_resize(gpui::size(gpui::px(320.), gpui::px(600.)));
        draw(cx);
        let line = cx.debug_bounds("conversation-typing-line").expect("the reserved line");
        news(&host, cx, share_of("tl-s", "sh-tl", guests(true)));
        let words = cx.debug_bounds("conversation-typing-line-words").expect("the words");
        assert_eq!(cx.debug_bounds("conversation-typing-line"), Some(line), "the line keeps its bounds");
        assert!(words.right() <= line.right(), "the words are cut at the line's end: {words:?} in {line:?}");
        assert!(words.size.height <= line.size.height, "the words stay on one line instead of wrapping: {words:?} in {line:?}");
        let share = view_of(&host, cx).read_with(cx, |view, _| view.live_share().expect("the share"));
        let names: Vec<String> = super::typists(&share).into_iter().map(|t| t.name).collect();
        assert_eq!(crate::sharing::typing::typing_names(&names), Some(format!("{long} and Sam are typing")), "the tooltip and label name everyone, whole");
    }

    #[gpui::test]
    fn a_conversation_with_no_live_share_reserves_no_typing_line(cx: &mut TestAppContext) {
        let mut ended = share_of("tn-s", "sh-tn", typing_guests(&[1]));
        ended["state"] = json!("ended");
        let (_host, cx) = open_shared(cx, "tn-s", ended);
        draw(cx);
        assert!(cx.debug_bounds("conversation-composer-area").is_some());
        assert!(cx.debug_bounds("conversation-typing-line").is_none(), "an unshared conversation looks as it did");
    }
}
