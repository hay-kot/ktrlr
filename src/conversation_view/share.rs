//! The share chip in a shared conversation's bar and the popover that hangs from it: who is in, Allow and Deny for a guest who asks, and
//! Stop sharing. The shares come from the daemon (`daemon::with_shares`); the full guest list belongs to a later slice, so this only lists
//! guests and their state.
//!
//! The chip and its popover are not side panels: nothing here has an edge to drag.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{ConversationView, ConversationViewEvent, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::{Guest, GuestState, Share, ShareState};
use crate::ui::{self, Button, ButtonKind, Icon, sidebar_icons, tokens};

const ANCHOR: &str = "conversation-share";
/// Tiles drawn in the chip before the rest become "+n".
const TILES: usize = 3;
/// How long Allow and Deny wait after a click before they take another: the answer normally comes back as news well before.
const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The room the chip keeps for its guests: three tiles and the gaps between them. "Waiting" and one guest take the same room, so the
/// chip never changes width when a guest comes or goes.
fn tiles_room() -> f32 {
    TILES as f32 * tokens::size::GUEST_TILE + (TILES - 1) as f32 * space::TIGHT
}

impl ConversationView {
    /// This conversation's share that has not ended, as the daemon last said.
    pub(super) fn live_share(&self) -> Option<Share> {
        daemon::with_shares(|shares| shares.of_conversation(&self.session, &self.agent).cloned())
    }

    /// Every share of this conversation that has not ended, oldest first.
    pub(super) fn live_shares(&self) -> Vec<Share> {
        daemon::with_shares(|shares| shares.live_of_conversation(&self.session, &self.agent).into_iter().cloned().collect())
    }

    /// Whether the shares moved since the last draw, so the cached pane draws again.
    pub(super) fn sync_share(&mut self) -> bool {
        let seen = daemon::share_changes();
        let moved = std::mem::replace(&mut self.seen_shares, seen) != seen;
        if moved && self.share_open && self.live_share().is_none() {
            self.share_open = false;
        }
        if moved {
            let asking: Vec<u8> = self.live_share().iter().flat_map(|s| s.guests.iter().filter(|g| g.state == GuestState::Requesting).map(|g| g.id)).collect();
            self.answering.retain(|guest| asking.contains(guest));
        }
        moved
    }

    /// The chip of a shared conversation: the share mark and the tiles of the guests who are in. It sits in the bar's trailing slot, left of
    /// the buttons that stay put, so it moves nothing when it comes.
    pub(super) fn share_chip(&self, share: &Share, cx: &mut Context<Self>) -> AnyElement {
        let guests: Vec<&Guest> = share.allowed().collect();
        let shown = guests.iter().take(TILES).map(|g| tile(g.initials(), ("conversation-share-tile", usize::from(g.id)))).collect::<Vec<_>>();
        let more = guests.len().saturating_sub(TILES);
        let tip = match guests.len() {
            0 => "Shared: no guest is in yet".to_owned(),
            1 => format!("Shared with {}", guests[0].shown_name()),
            n => format!("Shared with {n} guests"),
        };
        div()
            .id(ANCHOR)
            .debug_selector(|| ANCHOR.into())
            .track_focus(&self.share_focus)
            .focus_visible(|s| s.bg(c("hover")))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(space::STACK))
            .h(z(sidebar_icons::HEADER_BUTTON))
            .px(z(space::STACK))
            .rounded(z(tokens::radius::CONTROL_SM))
            .text_size(z(tokens::text::CAPTION))
            .text_color(c("dim"))
            .cursor_pointer()
            .when(self.share_open, |d| d.bg(c("hover")))
            .hover(|s| s.bg(c("hover")))
            .tooltip(ui::tip(tip))
            .child(ui::icon(Icon::Share, sidebar_icons::ROW_ICON, c("dim")))
            .child(
                div().flex().items_center().gap(z(space::TIGHT)).min_w(z(tiles_room())).children(shown).when(more > 0, |d| d.child(format!("+{more}"))).when(guests.is_empty(), |d| d.child("Waiting")),
            )
            .child(self.anchors.track(ANCHOR))
            .on_click(cx.listener(|this, _, _, cx| {
                this.share_open = !this.share_open;
                cx.notify();
            }))
            .into_any_element()
    }

    fn answer_guest(&mut self, share: &str, guest: u8, allow: bool, cx: &mut Context<Self>) {
        if !self.answering.insert(guest) {
            return;
        }
        cx.emit(ConversationViewEvent::AnswerGuest { share: share.to_owned(), guest, allow });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWER_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                this.answering.remove(&guest);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The popover under the chip: each guest with where they stand (Allow and Deny for one who asks), and Stop sharing.
    pub(super) fn share_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.share_open {
            return None;
        }
        let share = self.live_share()?;
        let this = cx.entity().downgrade();
        let id = share.qualified_id();
        let rows: Vec<AnyElement> = share.guests.iter().filter(|g| shown_guest(g.state)).map(|g| guest_row(&id, g, self.answering.contains(&g.id), cx)).collect();
        let empty = rows.is_empty();
        let stop_id = id.clone();
        let body = div()
            .id("conversation-share-menu")
            .debug_selector(|| "conversation-share-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .w(z(tokens::size::CHIP_POPOVER))
            .p(z(space::TIGHT))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .shadow_lg()
            .text_size(z(tokens::text::BODY))
            .on_mouse_down_out(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.share_open = false;
                    cx.notify();
                });
            })
            .child(div().px(z(space::ROW)).pt(z(space::STACK)).pb(z(space::HAIR)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(heading(&share)))
            .children(rows)
            .when(empty, |d| d.child(div().min_h(z(tokens::size::MENU_ROW)).px(z(space::ROW)).flex().items_center().text_color(c("muted")).child("No guests yet")))
            .child(div().mt(z(space::TIGHT)).pt(z(space::STACK)).px(z(space::TIGHT)).pb(z(space::HAIR)).border_t_1().border_color(c("border")).child(
                Button::new("conversation-share-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().on_click(cx.listener(move |this, _, _, cx| {
                    this.share_open = false;
                    cx.emit(ConversationViewEvent::StopShare { share: stop_id.clone() });
                    cx.notify();
                })),
            ));
        Some(deferred(ui::popover::place(self.anchors.below(ANCHOR, Point::default())).child(body)).with_priority(2).into_any_element())
    }
}

/// A guest who left or was turned away is history, not someone in the share.
fn shown_guest(state: GuestState) -> bool {
    matches!(state, GuestState::Requesting | GuestState::Allowed | GuestState::Lost)
}

fn heading(share: &Share) -> String {
    match share.state {
        ShareState::Pending if share.code.is_some() => "A code is waiting for a guest".to_owned(),
        _ => "Shared with".to_owned(),
    }
}

pub(super) fn tile(initials: String, id: (&'static str, usize)) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(tokens::size::GUEST_TILE))
        .rounded_full()
        .bg(tokens::tint(c("foreground"), tokens::Tint::Fill))
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c("foreground"))
        .child(initials)
}

fn guest_row(share: &str, guest: &Guest, answering: bool, cx: &mut Context<ConversationView>) -> AnyElement {
    let asking = guest.state == GuestState::Requesting;
    let (id, share) = (guest.id, share.to_owned());
    let answer = |allow: bool, share: String| cx.listener(move |this, _, _, cx| this.answer_guest(&share, id, allow, cx));
    let name = div().truncate().text_color(c("foreground")).child(guest.shown_name());
    div()
        .flex()
        .items_center()
        .gap(z(space::ROW))
        .min_h(z(tokens::size::MENU_ROW))
        .px(z(space::ROW))
        .child(tile(guest.initials(), ("conversation-share-guest", usize::from(id))))
        .child(div().flex().flex_col().flex_1().min_w_0().child(name).when(asking, |d| d.child(check_words(guest))))
        .when(!asking, |d| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(guest.state.words())))
        .when(asking, |d| {
            d.child(Button::new(SharedString::from(format!("conversation-share-deny-{id}")), "Deny", ButtonKind::Secondary).compact().disabled(answering).on_click(answer(false, share.clone())))
                .child(Button::new(SharedString::from(format!("conversation-share-allow-{id}")), "Allow", ButtonKind::Primary).compact().disabled(answering).on_click(answer(true, share)))
        })
        .into_any_element()
}

/// The words a guest who asks reads out, for the host to compare with the toast's.
fn check_words(guest: &Guest) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("conversation-share-words-{}", guest.id)))
        .debug_selector({
            let id = guest.id;
            move || format!("conversation-share-words-{id}")
        })
        .truncate()
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(guest.words_line())
}

#[cfg(test)]
mod tests {
    use super::{heading, shown_guest};
    use crate::conversation_view::{ConversationView, ConversationViewEvent};
    use crate::sharing::{GuestState, Share};
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;

    fn share(state: &str, code: Option<&str>) -> Share {
        serde_json::from_value(json!({ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": state, "code": code })).unwrap()
    }

    #[test]
    fn the_popover_lists_guests_who_ask_or_are_in_and_drops_the_ones_who_are_gone() {
        for (state, listed) in
            [(GuestState::Requesting, true), (GuestState::Allowed, true), (GuestState::Lost, true), (GuestState::Left, false), (GuestState::Denied, false), (GuestState::Removed, false)]
        {
            assert_eq!(shown_guest(state), listed, "{state:?}");
        }
        assert_eq!(heading(&share("pending", Some("4821-7730"))), "A code is waiting for a guest");
        assert_eq!(heading(&share("live", None)), "Shared with");
    }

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
                ConversationViewEvent::AnswerGuest { share, guest, allow } => this.asked.push(format!("{} {share} {guest}", if *allow { "allow" } else { "deny" })),
                ConversationViewEvent::StopShare { share } => this.asked.push(format!("stop {share}")),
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

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    }

    #[gpui::test]
    fn a_shared_conversation_shows_the_chip_with_its_guests_and_a_click_opens_the_popover(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        crate::daemon::set_conversation("chip-s", "claude", json!({ "session": "chip-s", "view": "conversation", "agent": "claude", "status": "idle", "items": [] }));
        let props = json!({ "session": "chip-s", "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&props, window, cx));
            let events = cx.subscribe(&view, |_: &mut Host, _, _: &ConversationViewEvent, _| {});
            Host { view, asked: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("conversation-share").is_none(), "an unshared conversation has no chip");

        crate::daemon::apply_share_for_test(share_of(
            "chip-s",
            "sh-chip",
            json!([{ "id": 1, "name": "Mia Lind", "state": "allowed", "words": ["amber", "tiger"] }, { "id": 2, "name": "Jo", "state": "left", "words": ["tin", "moss"] }]),
        ));
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        cx.run_until_parked();
        draw(cx);
        let chip = cx.debug_bounds("conversation-share").expect("a shared conversation shows its chip");
        assert!(cx.debug_bounds("conversation-share-tile-1").is_some(), "the guest who is in has a tile");
        assert!(cx.debug_bounds("conversation-share-tile-2").is_none(), "the one who left has none");
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "closed until clicked");

        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "a click opens the popover");
        assert!(cx.debug_bounds("conversation-share-stop").is_some(), "with Stop sharing in it");

        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "Esc closes it");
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
    fn the_chip_takes_focus_from_the_keyboard_and_enter_opens_the_popover(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "focus-s", share_of("focus-s", "sh-focus", json!([])));
        cx.update(|window, cx| host.read(cx).view.read(cx).share_focus.clone().focus(window, cx));
        crate::ui::switch::tests::press(cx, "enter");
        draw(cx);
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "Enter on the focused chip opens the popover");
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| host.read(cx).view.read(cx).share_focus.clone().focus(window, cx));
        crate::ui::switch::tests::press(cx, "space");
        draw(cx);
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "and so does Space");
    }

    #[gpui::test]
    fn a_guest_who_asks_has_allow_and_deny_in_the_popover_and_stop_sharing_asks_the_window(cx: &mut TestAppContext) {
        let asking = json!([{ "id": 1, "name": "Mia\u{202e} Lind\u{200b}", "state": "requesting", "words": ["am\u{200b}ber", "tiger"] }, { "id": 2, "name": "Jo", "state": "allowed", "words": ["tin", "moss"] }]);
        let (host, cx) = open_shared(cx, "ask-s", share_of("ask-s", "sh-ask", asking));
        click(cx, "conversation-share");
        assert!(cx.debug_bounds("conversation-share-allow-1").is_some() && cx.debug_bounds("conversation-share-deny-1").is_some(), "the guest who asks has both answers");
        assert!(cx.debug_bounds("conversation-share-allow-2").is_none(), "a guest who is in has none");
        assert!(cx.debug_bounds("conversation-share-words-1").is_some(), "the check words are in the row, as in the toast");
        let guest = host.read_with(cx, |_, _| crate::daemon::with_shares(|shares| shares.get("local/sh-ask").and_then(|s| s.guest(1).cloned())).expect("the guest is known"));
        assert_eq!((guest.shown_name().as_str(), guest.words_line().as_str(), guest.initials().as_str()), ("Mia Lind", "Words: amber-tiger", "ML"), "the row draws the cleaned name and words");

        click(cx, "conversation-share-allow-1");
        click(cx, "conversation-share-deny-1");
        assert_eq!(host.read_with(cx, |host, _| host.asked.clone()), ["allow local/sh-ask 1"], "a second click while the first answer is on its way is not a second call");
        cx.executor().advance_clock(super::ANSWER_WAIT);
        cx.run_until_parked();
        click(cx, "conversation-share-deny-1");
        assert_eq!(
            host.read_with(cx, |host, _| host.asked.clone()),
            ["allow local/sh-ask 1", "deny local/sh-ask 1"],
            "each names the share with its machine, and the buttons take another click after a while"
        );
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "answering leaves the popover open");

        click(cx, "conversation-share-stop");
        assert_eq!(host.read_with(cx, |host, _| host.asked.last().cloned()).as_deref(), Some("stop local/sh-ask"), "Stop sharing goes to the window, which asks first");
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "and the popover closes");
    }
}
