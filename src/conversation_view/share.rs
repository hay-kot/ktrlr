//! The share chip in a shared conversation's bar and the popover that hangs from it: who is in, and Stop sharing. The shares come from
//! the daemon (`daemon::with_shares`); the full guest list belongs to a later slice, so this only lists guests and their state.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::json;

use super::ConversationView;
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::{Guest, GuestState, Share, ShareState};
use crate::ui::{self, Button, ButtonKind, Icon, tokens};

const ANCHOR: &str = "conversation-share";
const POPOVER_WIDTH: f32 = 280.0;
/// Tiles drawn in the chip before the rest become "+n".
const TILES: usize = 3;
const TILE: f32 = 18.0;

impl ConversationView {
    /// This conversation's share that has not ended, as the daemon last said.
    pub(super) fn live_share(&self) -> Option<Share> {
        daemon::with_shares(|shares| shares.of_conversation(&self.session, &self.agent).cloned())
    }

    /// Whether the shares moved since the last draw, so the cached pane draws again.
    pub(super) fn sync_share(&mut self) -> bool {
        let seen = daemon::share_changes();
        let moved = std::mem::replace(&mut self.seen_shares, seen) != seen;
        if moved && self.share_open && self.live_share().is_none() {
            self.share_open = false;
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
            1 => format!("Shared with {}", guests[0].name),
            n => format!("Shared with {n} guests"),
        };
        div()
            .id(ANCHOR)
            .debug_selector(|| ANCHOR.into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(6.0))
            .h(z(24.0))
            .px(z(6.0))
            .rounded(z(tokens::radius::CONTROL_SM))
            .text_size(z(tokens::text::CAPTION))
            .text_color(c("dim"))
            .cursor_pointer()
            .when(self.share_open, |d| d.bg(c("hover")))
            .hover(|s| s.bg(c("hover")))
            .tooltip(ui::tip(tip))
            .child(ui::icon(Icon::Share, 12.0, c("dim")))
            .children(shown)
            .when(more > 0, |d| d.child(format!("+{more}")))
            .when(guests.is_empty(), |d| d.child("Waiting"))
            .child(self.anchors.track(ANCHOR))
            .on_click(cx.listener(|this, _, _, cx| {
                this.share_open = !this.share_open;
                cx.notify();
            }))
            .into_any_element()
    }

    /// The popover under the chip: each guest with where they stand, and Stop sharing.
    pub(super) fn share_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.share_open {
            return None;
        }
        let share = self.live_share()?;
        let this = cx.entity().downgrade();
        let id = share.qualified_id();
        let rows: Vec<AnyElement> = share.guests.iter().filter(|g| shown_guest(g.state)).map(guest_row).collect();
        let empty = rows.is_empty();
        let body =
            div()
                .id("conversation-share-menu")
                .debug_selector(|| "conversation-share-menu".into())
                .occlude()
                .flex()
                .flex_col()
                .w(z(POPOVER_WIDTH))
                .p(z(4.0))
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
                .child(div().px(z(8.0)).pt(z(6.0)).pb(z(2.0)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(heading(&share)))
                .children(rows)
                .when(empty, |d| d.child(div().min_h(z(tokens::size::MENU_ROW)).px(z(8.0)).flex().items_center().text_color(c("muted")).child("No guests yet")))
                .child(
                    div().mt(z(4.0)).pt(z(6.0)).px(z(4.0)).pb(z(2.0)).border_t_1().border_color(c("border")).child(
                        Button::new("conversation-share-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().on_click(cx.listener(move |this, _, _, cx| this.stop_share(&id, cx))),
                    ),
                );
        Some(deferred(ui::popover::place(self.anchors.below(ANCHOR, Point::default())).child(body)).with_priority(2).into_any_element())
    }

    fn stop_share(&mut self, id: &str, cx: &mut Context<Self>) {
        self.share_open = false;
        let params = json!({ "share": id });
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call("share.stop", params) }).await;
            if let Err(e) = reply {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Couldn't stop sharing: {}", e.message));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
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

fn tile(initials: String, id: (&'static str, usize)) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(TILE))
        .rounded_full()
        .bg(tokens::tint(c("foreground"), tokens::Tint::Fill))
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c("foreground"))
        .child(initials)
}

fn guest_row(guest: &Guest) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .min_h(z(tokens::size::MENU_ROW))
        .px(z(8.0))
        .child(tile(guest.initials(), ("conversation-share-guest", usize::from(guest.id))))
        .child(div().flex_1().min_w_0().truncate().text_color(c("foreground")).child(if guest.name.is_empty() { "A guest".to_owned() } else { guest.name.clone() }))
        .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(guest.state.words()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{heading, shown_guest};
    use crate::sharing::{GuestState, Share};
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div};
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

    struct Host(Entity<super::ConversationView>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn a_shared_conversation_shows_the_chip_with_its_guests_and_a_click_opens_the_popover(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        crate::daemon::set_conversation("chip-s", "claude", json!({ "session": "chip-s", "view": "conversation", "agent": "claude", "status": "idle", "items": [] }));
        let props = json!({ "session": "chip-s", "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| Host(cx.new(|cx| super::ConversationView::from_props(&props, window, cx))));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("conversation-share").is_none(), "an unshared conversation has no chip");

        crate::daemon::apply_share_for_test(json!({
            "id": "sh-chip", "machine": "local", "session": "chip-s", "agent": "claude", "state": "live", "history": true, "created_at": 1,
            "guests": [{ "id": 1, "name": "Mia Lind", "state": "allowed", "words": ["amber", "tiger"] }, { "id": 2, "name": "Jo", "state": "left", "words": ["tin", "moss"] }],
        }));
        host.update(cx, |host, cx| host.0.update(cx, |view, cx| view.follow_daemon(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let chip = cx.debug_bounds("conversation-share").expect("a shared conversation shows its chip");
        assert!(cx.debug_bounds("conversation-share-tile-1").is_some(), "the guest who is in has a tile");
        assert!(cx.debug_bounds("conversation-share-tile-2").is_none(), "the one who left has none");
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "closed until clicked");

        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "a click opens the popover");
        assert!(cx.debug_bounds("conversation-share-stop").is_some(), "with Stop sharing in it");

        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "Esc closes it");
    }
}
