//! The share chip in a shared conversation's bar and the popover that hangs from it: when the share ends (+1 hour), each guest with
//! their path and what they have waiting (Allow and Deny for one who asks, Remove for one who is in or lost), Invite another and Stop
//! sharing. The shares come from the daemon (`daemon::with_shares`).
//!
//! The chip and its popover are not side panels: nothing here has an edge to drag.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{ConversationView, ConversationViewEvent, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::dialog::{countdown, invite_left_words};
use crate::sharing::state::{Invite, InviteOff, MAX_GUESTS, Role};
use crate::sharing::typing::typing_names;
use crate::sharing::{Guest, GuestState, Share, ShareState};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::{self, Button, ButtonKind, Icon, Select, SelectEvent, SelectItem, sidebar_icons, tokens};

const ANCHOR: &str = "conversation-share";
/// Tiles drawn in the chip before the rest become "+n".
const TILES: usize = 3;
/// How long Allow and Deny wait after a click before they take another: the answer normally comes back as news well before.
const ANSWER_WAIT: Duration = Duration::from_secs(3);
/// The second line of a guest row is always this tall, drawn or not, so a row's height never depends on its words.
const DETAIL_LINE: f32 = tokens::text::DETAIL * 1.4;
/// The width of the role list on a guest's row: its longest word with the chevron.
const ROLE_LIST: f32 = 104.0;
const EXTEND: &str = "extend";
const COPY_LINK: &str = "copy-link";
const TURN_OFF_LINK: &str = "turn-off-link";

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
        let moved = std::mem::replace(&mut self.seen_shares, seen) != seen;
        if moved && self.share_open && self.live_share().is_none() {
            self.share_open = false;
            self.share_clock = None;
        }
        if moved {
            let kept: Vec<(String, u8)> = self.live_share().iter().flat_map(|s| s.guests.iter().filter(|g| shown_guest(g.state)).map(|g| (s.qualified_id(), g.id))).collect();
            self.role_selects.retain(|key, _| kept.contains(key));
            self.role_picks.retain(|key, _| kept.contains(key));
            let asking: Vec<u8> = self.live_share().iter().flat_map(|s| s.guests.iter().filter(|g| g.state == GuestState::Requesting).map(|g| g.id)).collect();
            self.answering.retain(|guest| asking.contains(guest));
        }
        moved
    }

    /// The chip of a shared conversation: the share mark and the tiles of the guests who are in. It sits in the bar's trailing slot, left of
    /// the buttons that stay put, so it moves nothing when it comes.
    pub(super) fn share_chip(&self, share: &Share, cx: &mut Context<Self>) -> AnyElement {
        let guests: Vec<&Guest> = share.allowed().collect();
        let shown = guests.iter().take(TILES).map(|g| guest_avatar(g.initials(), Some(g.id), ("conversation-share-tile", usize::from(g.id)))).collect::<Vec<_>>();
        let more = guests.len().saturating_sub(TILES);
        let typing = typing_line(share);
        let tip = match guests.len() {
            _ if typing.is_some() => typing.clone().unwrap_or_default(),
            0 => "Shared: no guest is in yet".to_owned(),
            1 => format!("Shared with {}", guests[0].shown_name()),
            n => format!("Shared with {n} guests"),
        };
        let label = tip.clone();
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
            .when(self.share_open, |d| d.bg(c("hover")))
            .hover(|s| s.bg(c("hover")))
            .tooltip(ui::tip(tip))
            .aria_label(label)
            .child(ui::icon(Icon::Share, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex().items_center().justify_start().gap(z(space::TIGHT)).min_w(z(tiles_room())).map(|d| match typing {
                Some(_) => d.w(z(tiles_room())).child(div().id("conversation-share-typing").debug_selector(|| "conversation-share-typing".into()).child(CHIP_TYPING)),
                None => d.children(shown).when(more > 0, |d| d.child(format!("+{more}"))).when(guests.is_empty(), |d| d.child("Waiting")),
            }))
            .child(self.anchors.track(ANCHOR))
            .on_click(cx.listener(|this, _, _, cx| this.set_share_open(!this.share_open, cx)))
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

    /// `conversation.guests`: shows or hides the share popover as a click on the header's guests does (`shown`, else it toggles), and
    /// opens guest `role_list`'s role list in it. A role list exists once the popover has drawn its guest, so open the popover first.
    pub(crate) fn guests_act(&mut self, shown: Option<bool>, role_list: Option<u8>, window: &mut Window, cx: &mut Context<Self>) -> Result<serde_json::Value, String> {
        let share = self.live_share().ok_or("this conversation is not shared")?.qualified_id();
        let role_select = match role_list {
            Some(guest) => Some(self.role_selects.get(&(share.clone(), guest)).map(|(select, _)| select.clone()).ok_or_else(|| format!("guest {guest} has no role list yet: show the popover first"))?),
            None => None,
        };
        let shown = shown.unwrap_or(role_list.is_some() || !self.share_open);
        if !shown {
            for (select, _) in self.role_selects.values() {
                select.update(cx, |select, cx| select.close(window, cx));
            }
        }
        if shown != self.share_open {
            self.set_share_open(shown, cx);
        }
        if let Some(select) = role_select {
            select.update(cx, |select, cx| select.open("", window, cx));
        }
        cx.notify();
        Ok(serde_json::json!({ "shown": self.share_open, "share": share }))
    }

    pub(super) fn set_share_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.share_open = open;
        if !open {
            self.role_errors.clear();
        }
        self.share_now = Instant::now();
        self.share_clock = (open && !cfg!(test)).then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |this, cx| this.tick_share(Instant::now(), cx)).is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
    }

    /// Moves the popover's clock, which the lost guests' countdowns read. Under test the clock is set by hand.
    pub(crate) fn tick_share(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.share_now = now;
        cx.notify();
    }

    /// The window wrote the invite link to the clipboard: the row says Copied for as long as a copy button does.
    pub(crate) fn invite_link_copied(&mut self, cx: &mut Context<Self>) {
        self.invite_link_copy_count += 1;
        let copy = self.invite_link_copy_count;
        self.invite_link_copies = Some(copy);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::ui::copy_button::SHOWN).await;
            let _ = this.update(cx, |this, cx| {
                if this.invite_link_copies == Some(copy) {
                    this.invite_link_copies = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Takes a click on a button that calls the daemon, such as +1 hour. False while the last one has not had time to come back as news.
    fn hold_share_call(&mut self, call: &'static str, cx: &mut Context<Self>) -> bool {
        if !self.share_calls.insert(call) {
            return false;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWER_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                this.share_calls.remove(call);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// The popover under the chip: when the share ends, each guest with where they stand and what the host can do about it, then
    /// Invite another and Stop sharing. Rows keep their height whatever a guest's state, so nothing moves when one changes.
    pub(super) fn share_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.share_open {
            return None;
        }
        let share = self.live_share()?;
        let this = cx.entity().downgrade();
        let id = share.qualified_id();
        for guest in share.guests.iter().filter(|g| has_role_list(g.state)) {
            self.sync_role_select(&id, guest, window, cx);
        }
        let rows: Vec<AnyElement> = share
            .guests
            .iter()
            .filter(|g| shown_guest(g.state))
            .map(|g| guest_row(&id, g, self.row_facts(&share, g), self.role_selects.get(&(id.clone(), g.id)).map(|(select, _)| select.clone()), cx))
            .collect();
        let invite_row = share.invite.as_ref().map(|invite| self.invite_row(&id, invite, share.holding_a_place() >= MAX_GUESTS, cx));
        let empty = rows.is_empty() && invite_row.is_none();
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
            // A pick in a guest's role list is a mouse-down outside this box too: the list hangs below the row, past the popover's
            // end, and a close here would take the list away before its click lands.
            .on_mouse_down_out(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if !this.role_selects.values().any(|(select, _)| select.read(cx).is_open()) {
                        this.set_share_open(false, cx);
                    }
                });
            })
            .child(self.share_head(&share, cx))
            .children(invite_row)
            .children(rows)
            .when(empty, |d| d.child(div().min_h(z(tokens::size::MENU_ROW)).px(z(space::ROW)).flex().items_center().text_color(c("muted")).child("No guests yet")))
            .child(
                div()
                    .mt(z(space::TIGHT))
                    .pt(z(space::TIGHT))
                    .px(z(space::ROW))
                    .border_t_1()
                    .border_color(c("border"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.invite_button(&share, cx))
                    .child(Button::new("conversation-share-stop", "Stop sharing", ButtonKind::Secondary).compact().danger_ink().on_click(cx.listener(move |this, _, _, cx| {
                        this.set_share_open(false, cx);
                        cx.emit(ConversationViewEvent::StopShare { share: stop_id.clone() });
                    }))),
            );
        Some(deferred(ui::popover::place(self.anchors.below(ANCHOR, Point::default())).child(body)).with_priority(2).into_any_element())
    }

    /// The guest's role list, made the first time the popover draws the guest and kept in step with the role the daemon last said. A
    /// pick shows at once and stays while its call runs, since the popover redraws every second and a share on another machine answers
    /// slower; the daemon's news confirms it, or `forget_role_pick` puts the daemon's role back when the call failed.
    fn sync_role_select(&mut self, share: &str, guest: &Guest, window: &mut Window, cx: &mut Context<Self>) {
        let key = (share.to_owned(), guest.id);
        if !self.role_selects.contains_key(&key) {
            let select = cx.new(|cx| {
                let mut select = Select::new(format!("conversation-share-role-{}", guest.id), window, cx);
                select.set_compact(true);
                select.set_items(Role::HOSTABLE.into_iter().map(|role| SelectItem::new(role.word(), role.label()).detail(role.detail())).collect(), cx);
                select
            });
            let (share, id) = key.clone();
            let picked = cx.subscribe(&select, move |this, _, SelectEvent::Change(item), cx| {
                if let Some(role) = Role::from_hosted_word(&item.value) {
                    this.role_errors.remove(&(share.clone(), id));
                    this.role_picks.insert((share.clone(), id), role);
                    cx.emit(ConversationViewEvent::SetGuestRole { share: share.clone(), guest: id, role });
                }
            });
            self.role_selects.insert(key.clone(), (select, picked));
        }
        match self.role_picks.get(&key) {
            Some(picked) if *picked != guest.role => return,
            Some(_) => {
                self.role_picks.remove(&key);
            }
            None => {}
        }
        let select = &self.role_selects[&key].0;
        let wanted = Role::HOSTABLE.into_iter().find(|role| *role == guest.role);
        if select.read(cx).selected().and_then(|item| Role::from_hosted_word(&item.value)) != wanted {
            select.update(cx, |select, cx| select.set_selected(wanted.map(|role| SelectItem::new(role.word(), role.label())), cx));
        }
    }

    /// A `share.role` call failed: the list shows the daemon's role again, and the guest's row says why while the popover that took the
    /// pick is open. False when it is not, so the window says it in a toast instead.
    pub fn role_failed(&mut self, share: &str, guest: u8, why: &str, cx: &mut Context<Self>) -> bool {
        self.forget_role_pick(share, guest, cx);
        let shown = self.share_open && self.live_share().is_some_and(|live| live.qualified_id() == share);
        if shown {
            self.role_errors.insert((share.to_owned(), guest), why.to_owned());
            cx.notify();
        }
        shown
    }

    /// Drops a pick whose `share.role` failed or was cancelled, so the list shows the daemon's role again.
    pub fn forget_role_pick(&mut self, share: &str, guest: u8, cx: &mut Context<Self>) {
        if self.role_picks.remove(&(share.to_owned(), guest)).is_some() {
            cx.notify();
        }
    }

    /// Forwards a key to the role list that has the keyboard or is open. True when one took it.
    pub(super) fn role_select_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.share_open {
            return false;
        }
        let selects: Vec<Entity<Select>> = self.role_selects.values().map(|(select, _)| select.clone()).collect();
        selects.iter().any(|select| select.update(cx, |select, cx| select.handle_key(keystroke, window, cx)))
    }

    /// The share's invite link as a row among the guests: its role, uses and time left while it works, or why it is off. Copy and Turn off
    /// fade in place once it is off, so the row keeps its shape.
    fn invite_row(&self, share: &str, invite: &Invite, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let live = invite.is_live();
        let (copy_share, share) = (share.to_owned(), share.to_owned());
        // A link whose room someone else holds has nothing to copy: its button slot asks for the replacement instead of moving the row.
        let copy = if invite.taken && live {
            let button = Button::new("conversation-share-invite-new", "New invite", ButtonKind::Secondary).in_row().disabled(full).on_click(cx.listener(|this, _, _, cx| this.ask_for_invite(cx)));
            if full { button.tip("Four guests is the most at once") } else { button }
        } else {
            Button::new("conversation-share-invite-copy", if self.invite_link_copies.is_some() { "Copied" } else { "Copy" }, ButtonKind::Secondary)
                .in_row()
                .disabled(self.copy_is_faded(invite))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.hold_share_call(COPY_LINK, cx) {
                        cx.emit(ConversationViewEvent::CopyInviteLink { share: copy_share.clone() });
                    }
                }))
        };
        let turn_off = Button::new("conversation-share-invite-off", "Turn off", ButtonKind::Secondary).in_row().danger_ink().disabled(!live || self.share_calls.contains(TURN_OFF_LINK)).on_click(
            cx.listener(move |this, _, _, cx| {
                if this.hold_share_call(TURN_OFF_LINK, cx) {
                    cx.emit(ConversationViewEvent::UninviteShare { share: share.clone() });
                }
            }),
        );
        let tile = div().flex().flex_none().items_center().justify_center().size(z(tokens::size::GUEST_TILE)).rounded_full().bg(tokens::tint(c("foreground"), tokens::Tint::Fill)).child(ui::icon(
            Icon::Share,
            sidebar_icons::ROW_ICON,
            c("foreground"),
        ));
        div()
            .id("conversation-share-invite-row")
            .debug_selector(|| "conversation-share-invite-row".into())
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .min_h(z(tokens::size::LIST_ROW))
            .px(z(space::ROW))
            .child(tile)
            .child(
                div().flex().flex_col().flex_1().min_w_0().child(div().truncate().text_color(c("foreground")).child("Invite")).child(
                    div()
                        .id("conversation-share-invite-line")
                        .debug_selector(|| "conversation-share-invite-line".into())
                        .h(z(DETAIL_LINE))
                        .truncate()
                        .text_size(z(tokens::text::DETAIL))
                        .line_height(z(DETAIL_LINE))
                        .text_color(c("dim"))
                        .child(invite_words(invite, self.share_now)),
                ),
            )
            .child(copy)
            .child(turn_off)
            .into_any_element()
    }

    /// Copy fades while the link is off and while its last click has not had time to come back, as the other buttons of the row do.
    fn copy_is_faded(&self, invite: &Invite) -> bool {
        !invite.is_live() || self.share_calls.contains(COPY_LINK)
    }

    fn row_facts(&self, share: &Share, guest: &Guest) -> RowFacts {
        RowFacts {
            answering: self.answering.contains(&guest.id),
            waiting: share.waiting_of(guest.id),
            lost_left: share.lost_left(guest.id, self.share_now),
            role_error: self.role_errors.get(&(share.qualified_id(), guest.id)).cloned(),
        }
    }

    /// The second line of each row the popover draws, by guest.
    #[cfg(test)]
    pub(crate) fn share_row_lines(&self) -> Vec<(u8, String)> {
        let Some(share) = self.live_share() else { return Vec::new() };
        share.guests.iter().filter(|g| shown_guest(g.state) && g.state != GuestState::Requesting).map(|g| (g.id, detail_words(g, &self.row_facts(&share, g)))).collect()
    }

    /// What the popover says first, and when the share ends with +1 hour. A share the host stops by hand has nothing to extend, so the
    /// end and its button are not drawn; the row keeps its height.
    fn share_head(&self, share: &Share, cx: &mut Context<Self>) -> impl IntoElement {
        let id = share.qualified_id();
        let ends = share.ends_in(self.share_now).map(crate::sharing::state::ends_in_words);
        let extend = ends.is_some().then(|| {
            Button::new("conversation-share-extend", "+1 hour", ButtonKind::Secondary).in_row().disabled(self.share_calls.contains(EXTEND)).on_click(cx.listener(move |this, _, _, cx| {
                if this.hold_share_call(EXTEND, cx) {
                    cx.emit(ConversationViewEvent::ExtendShare { share: id.clone() });
                }
            }))
        });
        div().px(z(space::ROW)).py(z(space::TIGHT)).child(
            div()
                .flex()
                .items_center()
                .gap(z(space::ROW))
                .h(z(sidebar_icons::ROW_BUTTON))
                .text_size(z(tokens::text::CAPTION))
                .text_color(c("dim"))
                .child(div().flex_1().min_w_0().truncate().child(heading(share)))
                .children(ends.map(|words| div().id("conversation-share-ends").debug_selector(|| "conversation-share-ends".into()).flex_none().child(words)))
                .children(extend),
        )
    }

    /// Invite another opens the Share dialog, which asks for the guests and the role of a new link. It fades in place, with the reason as its
    /// tooltip, while a code or a link is still working and at four guests.
    fn invite_button(&self, share: &Share, cx: &mut Context<Self>) -> Button {
        let invite = share.invite.as_ref();
        let why_not = if share.holding_a_place() >= MAX_GUESTS {
            Some("Four guests is the most at once")
        } else if invite.is_some_and(Invite::is_live) {
            Some("Your invite link is still on")
        } else if invite.is_none() && share.code.is_some() {
            Some("A code is waiting for a guest already")
        } else {
            None
        };
        let button =
            Button::new("conversation-share-invite", "Invite another", ButtonKind::Secondary).compact().disabled(why_not.is_some()).on_click(cx.listener(|this, _, _, cx| this.ask_for_invite(cx)));
        match why_not {
            Some(why) => button.tip(why),
            None => button,
        }
    }

    fn ask_for_invite(&mut self, cx: &mut Context<Self>) {
        self.set_share_open(false, cx);
        cx.emit(ConversationViewEvent::InviteGuests { session: self.session.clone(), agent: self.agent.clone() });
    }
}

/// What the chip's text slot reads while allowed guests type. The slot holds the tiles' width, so the chip shows this short word and its
/// tooltip and accessible label name who types (`typing_line`): a name never shows clipped.
const CHIP_TYPING: &str = "typing";

/// Who types among the allowed guests, every one by name, for the chip's tooltip and accessible label.
fn typing_line(share: &Share) -> Option<String> {
    typing_names(&share.allowed().filter(|g| g.typing).map(Guest::shown_name).collect::<Vec<_>>())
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

/// The words under the invite row: how the link stands while it works, and why it is off when it is not.
fn invite_words(invite: &Invite, now: Instant) -> String {
    let role = invite.role.label();
    if invite.taken && invite.off.is_none() {
        return format!("{role} link, someone else holds its room; make a new one");
    }
    match invite.off {
        None => {
            let used = format!("{} of {} used", invite.used, invite.uses);
            match (invite.deadline, invite.left(now).filter(|left| !left.is_zero())) {
                (None, _) => format!("{role} link, {used}, lasts with the share"),
                (Some(_), Some(left)) => format!("{role} link, {used}, expires in {}", invite_left_words(left)),
                (Some(_), None) => format!("{role} link, expired"),
            }
        }
        Some(InviteOff::Expired) => format!("{role} link, expired"),
        Some(InviteOff::UsedUp) if invite.uses == 1 => format!("{role} link, used"),
        Some(InviteOff::UsedUp) => format!("{role} link, all {} used", invite.uses),
        Some(InviteOff::Off) => format!("{role} link, turned off"),
        Some(InviteOff::Denials) => format!("{role} link, off after {} denied or failed joins", invite.denials),
        Some(InviteOff::Unknown) => format!("{role} link, off"),
    }
}

/// What a guest's row shows besides the guest.
struct RowFacts {
    answering: bool,
    waiting: usize,
    /// For a lost guest: the time left before the host counts them as gone.
    lost_left: Option<Duration>,
    /// Why the host's last role change for this guest failed.
    role_error: Option<String>,
}

fn guest_row(share: &str, guest: &Guest, facts: RowFacts, roles: Option<Entity<Select>>, cx: &mut Context<ConversationView>) -> AnyElement {
    let asking = guest.state == GuestState::Requesting;
    let (id, share) = (guest.id, share.to_owned());
    let name = div().truncate().text_color(c("foreground")).child(guest.shown_name());
    let who = div()
        .flex()
        .items_center()
        .gap(z(space::ROW))
        .flex_1()
        .min_w_0()
        .when_some(guest_fade(guest.state), |d, fade| d.opacity(fade))
        .child(guest_avatar(guest.initials(), Some(id), ("conversation-share-guest", usize::from(id))))
        .child(div().flex().flex_col().flex_1().min_w_0().child(name).child(if asking { check_words(guest).into_any_element() } else { detail_line(guest, &facts).into_any_element() }));
    let trailing: Vec<AnyElement> = if asking {
        let (deny_share, allow_share) = (share.clone(), share.clone());
        let deny = cx.listener(move |this, _, _, cx| this.answer_guest(&deny_share, id, false, cx));
        let allow = cx.listener(move |this, _, _, cx| this.answer_guest(&allow_share, id, true, cx));
        vec![
            Button::new(SharedString::from(format!("conversation-share-deny-{id}")), "Deny", ButtonKind::Secondary).compact().disabled(facts.answering).on_click(deny).into_any_element(),
            Button::new(SharedString::from(format!("conversation-share-allow-{id}")), "Allow", ButtonKind::Primary).compact().disabled(facts.answering).on_click(allow).into_any_element(),
        ]
    } else {
        let name = guest.shown_name();
        let remove = cx.listener(move |_, _, _, cx| cx.emit(ConversationViewEvent::RemoveGuest { share: share.clone(), guest: id, name: name.clone() }));
        let role_list = roles.map(|select| div().flex_none().w(z(ROLE_LIST)).child(select).into_any_element());
        role_list
            .into_iter()
            .chain([Button::new(SharedString::from(format!("conversation-share-remove-{id}")), "Remove", ButtonKind::Secondary).in_row().danger_ink().on_click(remove).into_any_element()])
            .collect()
    };
    div()
        .id(("conversation-share-row", usize::from(id)))
        .debug_selector(move || format!("conversation-share-row-{id}"))
        .flex()
        .items_center()
        .gap(z(space::ROW))
        .min_h(z(tokens::size::LIST_ROW))
        .px(z(space::ROW))
        .child(who)
        .children(trailing)
        .into_any_element()
}

/// A guest who is in or lost has a role the host can change; one who asks joins with the role of the code and gets no list.
fn has_role_list(state: GuestState) -> bool {
    matches!(state, GuestState::Allowed | GuestState::Lost)
}

/// A lost guest fades like any inactive row; the others draw at full opacity.
fn guest_fade(state: GuestState) -> Option<f32> {
    (state == GuestState::Lost).then_some(tokens::fade::INACTIVE)
}

/// The words under a guest who is in or lost: the path and what waits, or how long a lost guest has to come back.
fn detail_words(guest: &Guest, facts: &RowFacts) -> String {
    if let Some(why) = &facts.role_error {
        return format!("Couldn't change the role: {why}");
    }
    match (guest.state, facts.lost_left) {
        (GuestState::Lost, left) => match left {
            Some(left) => format!("lost connection, {} left", countdown(left).unwrap_or_else(|| "0:00".to_owned())),
            None => "lost connection".to_owned(),
        },
        (GuestState::Allowed, _) if guest.typing => "typing a suggestion".to_owned(),
        _ => {
            let waiting = (facts.waiting > 0).then(|| format!("{} {} waiting", facts.waiting, if facts.waiting == 1 { "message" } else { "messages" }));
            guest.approval_line().into_iter().chain(guest.path.map(|path| path.words())).chain(waiting).collect::<Vec<_>>().join(", ")
        }
    }
}

/// The line under a guest who is in or lost. It is drawn empty when there is nothing to say, so the row keeps its height.
fn detail_line(guest: &Guest, facts: &RowFacts) -> impl IntoElement {
    let words = detail_words(guest, facts);
    let id = guest.id;
    let failed = facts.role_error.is_some();
    div()
        .id(SharedString::from(format!("conversation-share-line-{id}")))
        .debug_selector(move || format!("conversation-share-line-{id}"))
        .h(z(DETAIL_LINE))
        .truncate()
        .text_size(z(tokens::text::DETAIL))
        .line_height(z(DETAIL_LINE))
        .text_color(if failed { crate::ui::danger() } else { c("dim") })
        .when(failed, |d| {
            let whole = SharedString::from(words.clone());
            d.tooltip(move |_, cx| cx.new(|_| crate::ui::Tip(whole.clone())).into())
        })
        .child(words)
}

/// The line under a guest who asks: the role they join with, and the words that show the link is up.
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
        .child(guest.request_line())
}

#[cfg(test)]
mod tests {
    use super::{guest_fade, heading, invite_words, shown_guest};
    use crate::conversation_view::{ConversationView, ConversationViewEvent};
    use crate::sharing::state::Invite;
    use crate::sharing::{GuestState, Share};
    use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::json;
    use std::time::Duration;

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
                ConversationViewEvent::RemoveGuest { share, guest, name } => this.asked.push(format!("remove {share} {guest} {name}")),
                ConversationViewEvent::InviteGuests { session, agent } => this.asked.push(format!("invite {session} {agent}")),
                ConversationViewEvent::SetGuestRole { share, guest, role } => this.asked.push(format!("role {share} {guest} {}", role.word())),
                ConversationViewEvent::ExtendShare { share } => this.asked.push(format!("extend {share}")),
                ConversationViewEvent::UninviteShare { share } => this.asked.push(format!("uninvite {share}")),
                ConversationViewEvent::CopyInviteLink { share } => this.asked.push(format!("copy-link {share}")),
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
        assert_eq!(
            (guest.shown_name().as_str(), guest.request_line().as_str(), guest.initials().as_str()),
            ("Mia Lind", "Joins as Participant. Words: amber-tiger", "ML"),
            "the row draws the cleaned name and words"
        );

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

    #[gpui::test]
    fn the_popover_says_when_the_share_ends_and_plus_one_hour_asks_once_and_a_manual_share_has_neither(cx: &mut TestAppContext) {
        let mut timed = share_of("end-s", "sh-end", json!([]));
        timed["ends_in_ms"] = json!(41 * 60_000 + 30_000);
        let (host, cx) = open_shared(cx, "end-s", timed.clone());
        click(cx, "conversation-share");
        assert!(cx.debug_bounds("conversation-share-ends").is_some() && cx.debug_bounds("conversation-share-extend").is_some(), "a share that ends by itself says when, with +1 hour");
        let head = cx.debug_bounds("conversation-share-menu").unwrap().size.height;
        click(cx, "conversation-share-extend");
        click(cx, "conversation-share-extend");
        assert_eq!(asked(&host, cx), ["extend local/sh-end"], "a second click before the news is not a second hour");
        cx.executor().advance_clock(super::ANSWER_WAIT);
        cx.run_until_parked();
        click(cx, "conversation-share-extend");
        assert_eq!(asked(&host, cx).len(), 2, "and it works again after a while");

        news(&host, cx, share_of("end-s", "sh-end", json!([])));
        assert!(cx.debug_bounds("conversation-share-ends").is_none() && cx.debug_bounds("conversation-share-extend").is_none(), "a share the host stops by hand has nothing to extend");
        assert_eq!(cx.debug_bounds("conversation-share-menu").unwrap().size.height, head, "and the popover keeps its height");
    }

    fn lost_and_in(path: serde_json::Value) -> serde_json::Value {
        let mut raw = share_of(
            "rows-s",
            "sh-rows",
            json!([
                { "id": 1, "name": "Alex Kim", "state": "allowed", "words": ["a", "b"], "path": path },
                { "id": 2, "name": "Sam Ortiz", "state": "lost", "words": ["c", "d"], "back_within_ms": 90_000 },
                { "id": 3, "name": "Mia", "state": "requesting", "words": ["e", "f"] },
            ]),
        );
        raw["proposals"] = json!([{ "id": "p1", "guest": 1, "state": "waiting" }, { "id": "p2", "guest": 1, "state": "waiting" }, { "id": "p3", "guest": 1, "state": "approved" }]);
        raw
    }

    #[gpui::test]
    fn each_guest_row_has_its_path_what_waits_and_remove_and_a_lost_row_counts_down_with_the_height_of_the_others(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "rows-s", lost_and_in(json!({ "direct": true, "rtt_ms": 12 })));
        click(cx, "conversation-share");
        let lines = |cx: &mut VisualTestContext| cx.read(|cx| host.read(cx).view.read(cx).share_row_lines());
        let first = lines(cx);
        assert!(first[1].1.contains(" 1:"), "the host said 30 s of 120 are gone: {first:?}");
        assert_eq!(first[0], (1, "direct, 12 ms, 2 messages waiting".to_owned()));
        assert!(first[1].1.starts_with("lost connection, ") && first[1].1.ends_with(" left"), "{first:?}");
        assert!(cx.debug_bounds("conversation-share-remove-1").is_some() && cx.debug_bounds("conversation-share-remove-2").is_some(), "Remove for a guest who is in and for one who is lost");
        assert!(cx.debug_bounds("conversation-share-remove-3").is_none() && cx.debug_bounds("conversation-share-allow-3").is_some(), "a guest who asks has Allow and Deny instead");
        assert!(cx.debug_bounds("conversation-share-role-1").is_some() && cx.debug_bounds("conversation-share-role-2").is_some(), "a guest who is in and one who is lost each have a role list");
        assert!(cx.debug_bounds("conversation-share-role-3").is_none(), "a guest who asks has none: the line under the name says the role they join with");
        let heights: Vec<_> = (1..=3).map(|id| cx.debug_bounds(Box::leak(format!("conversation-share-row-{id}").into_boxed_str())).unwrap().size.height).collect();
        assert!(heights.windows(2).all(|pair| pair[0] == pair[1]), "rows keep one height whatever their state: {heights:?}");

        let view = view_of(&host, cx);
        view.update(cx, |view, cx| view.tick_share(std::time::Instant::now() + std::time::Duration::from_secs(60), cx));
        assert!(lines(cx)[1].1.contains(" 0:"), "30 s lost when the view came and 60 s since: about 30 s is left: {:?}", lines(cx));
        view.update(cx, |view, cx| view.tick_share(std::time::Instant::now() + std::time::Duration::from_secs(500), cx));
        assert!(lines(cx)[1].1.contains(" 0:00 left"), "past the grace nothing is left: {:?}", lines(cx));

        news(&host, cx, lost_and_in(json!({ "direct": false, "rtt_ms": 84 })));
        assert_eq!(lines(cx)[0], (1, "relay, 84 ms, 2 messages waiting".to_owned()));
        let mut quiet = lost_and_in(json!(null));
        quiet["proposals"] = json!([{ "id": "p1", "guest": 1, "state": "waiting" }]);
        news(&host, cx, quiet);
        assert_eq!(lines(cx)[0], (1, "1 message waiting".to_owned()), "no path known: only what waits, in the singular");
        click(cx, "conversation-share-remove-1");
        assert_eq!(asked(&host, cx), ["remove local/sh-rows 1 Alex Kim"], "Remove asks the window, which asks the person first");
    }

    #[gpui::test]
    fn the_role_list_on_a_guests_row_picks_by_keys_and_asks_the_window_to_set_it_and_a_guest_who_goes_loses_it(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Sam", "state": "lost", "words": ["c", "d"], "role": "viewer" }]);
        let (host, cx) = open_shared(cx, "role-s", share_of("role-s", "sh-role", guests.clone()));
        click(cx, "conversation-share");
        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("up enter");
        assert_eq!(asked(&host, cx), ["role local/sh-role 1 viewer"], "Up and Enter pick Viewer for that guest and the window runs share.role");
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "picking leaves the popover open");
        let shown = |cx: &mut VisualTestContext, id: u8| {
            let view = view_of(&host, cx);
            cx.read(|cx| view.read(cx).role_selects.get(&("local/sh-role".to_owned(), id)).map(|(select, _)| select.read(cx).selected().map(|item| item.label.to_string())))
        };
        assert_eq!(shown(cx, 2), Some(Some("Viewer".to_owned())), "a guest the host made a viewer shows Viewer");

        news(&host, cx, share_of("role-s", "sh-role", json!([{ "id": 2, "name": "Sam", "state": "allowed", "words": ["c", "d"], "role": "participant" }])));
        assert_eq!(shown(cx, 1), None, "a guest who is gone loses their list");
        assert_eq!(shown(cx, 2), Some(Some("Participant".to_owned())), "and the daemon's word is what the list shows");
    }

    #[gpui::test]
    fn the_role_list_offers_editor_after_participant_and_a_guest_row_says_why_an_editors_messages_still_wait_without_moving_anything(cx: &mut TestAppContext) {
        let alex = json!({ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"], "role": "editor" });
        let (host, cx) = open_shared(cx, "editor-s", share_of("editor-s", "sh-editor", json!([alex])));
        click(cx, "conversation-share");
        let view = view_of(&host, cx);
        let offered = cx.read(|cx| view.read(cx).role_selects.values().next().map(|(select, _)| select.read(cx).items_for_test().iter().map(|item| item.label.to_string()).collect::<Vec<_>>()));
        assert_eq!(offered, Some(vec!["Viewer".to_owned(), "Participant".to_owned(), "Editor".to_owned()]), "Editor is the third choice, and there is no Admin");
        let lines = |cx: &mut VisualTestContext| cx.read(|cx| host.read(cx).view.read(cx).share_row_lines());
        assert_eq!(lines(cx)[0].1, "", "an Editor whose messages go straight through has nothing to explain");
        let (row, line, role) = (cx.debug_bounds("conversation-share-row-1").unwrap(), cx.debug_bounds("conversation-share-line-1").unwrap(), cx.debug_bounds("conversation-share-role-1").unwrap());

        let waiting = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"], "role": "editor", "approval_on": "approval on: codex is in Auto" }]);
        news(&host, cx, share_of("editor-s", "sh-editor", waiting));
        assert_eq!(lines(cx)[0].1, "approval on: codex is in Auto", "the reason shows under the name while it is set");
        assert_eq!(
            (cx.debug_bounds("conversation-share-row-1"), cx.debug_bounds("conversation-share-line-1"), cx.debug_bounds("conversation-share-role-1")),
            (Some(row), Some(line), Some(role)),
            "and nothing moves"
        );

        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("up enter");
        assert_eq!(asked(&host, cx), ["role local/sh-editor 1 participant"], "a pick of a lower role goes to the window like any other");
    }

    /// Picks a role in the open list of guest 1 with the mouse, at `from_bottom` px over the list's lower edge, and says whether that
    /// point is outside the share popover.
    fn click_in_role_list(cx: &mut VisualTestContext, from_bottom: f32) -> bool {
        draw(cx);
        let list = cx.debug_bounds("conversation-share-role-1-popover").expect("the role list is open");
        let menu = cx.debug_bounds("conversation-share-menu").expect("the share popover is open");
        let at = gpui::point(list.center().x, list.bottom() - gpui::px(from_bottom));
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        !menu.contains(&at)
    }

    #[gpui::test]
    fn a_click_on_a_role_in_the_list_picks_it_also_where_the_list_hangs_below_the_popover(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Sam", "state": "allowed", "words": ["c", "d"] }]);
        let (host, cx) = open_shared(cx, "mouse-role-s", share_of("mouse-role-s", "sh-mouse-role", guests));
        click(cx, "conversation-share");
        click(cx, "conversation-share-role-1");
        let outside = click_in_role_list(cx, 12.0);
        assert!(outside, "Editor, the last row, hangs below the share popover, which is the case that failed");
        assert_eq!(asked(&host, cx), ["role local/sh-mouse-role 1 editor"], "a click on Editor picks it");
        assert!(cx.debug_bounds("conversation-share-menu").is_some(), "and the share popover stays open");

        click(cx, "conversation-share-role-1");
        let list = cx.debug_bounds("conversation-share-role-1-popover").unwrap();
        click_in_role_list(cx, f32::from(list.size.height) / 2.0);
        assert_eq!(asked(&host, cx)[1], "role local/sh-mouse-role 1 participant", "a click on Participant, the middle row, picks it");

        click(cx, "conversation-share-role-1");
        draw(cx);
        let menu = cx.debug_bounds("conversation-share-menu").unwrap();
        cx.simulate_click(gpui::point(menu.right() + gpui::px(40.0), menu.top() + gpui::px(4.0)), gpui::Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("conversation-share-role-1-popover").is_none(), "a click away from both closes the list");
        assert_eq!(asked(&host, cx).len(), 2, "and picks nothing");
    }

    #[gpui::test]
    fn a_failed_role_change_says_why_on_the_guests_row_until_the_next_pick_and_moves_nothing(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }]);
        let (host, cx) = open_shared(cx, "fail-role-s", share_of("fail-role-s", "sh-fail-role", guests));
        click(cx, "conversation-share");
        let lines = |cx: &mut VisualTestContext| cx.read(|cx| host.read(cx).view.read(cx).share_row_lines());
        let row = cx.debug_bounds("conversation-share-row-1").unwrap();
        let view = view_of(&host, cx);
        let shown = view.update(cx, |view, cx| view.role_failed("local/sh-fail-role", 1, "share sh-fail-role has ended", cx));
        draw(cx);
        assert!(shown, "the popover is open, so the row says it");
        assert_eq!(lines(cx)[0].1, "Couldn't change the role: share sh-fail-role has ended");
        assert_eq!(cx.debug_bounds("conversation-share-row-1"), Some(row), "the reason takes the detail line's place, nothing moves");

        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("up enter");
        assert_eq!(lines(cx)[0].1, "", "the next pick clears it");

        view.update(cx, |view, cx| view.set_share_open(false, cx));
        draw(cx);
        let shown = view.update(cx, |view, cx| view.role_failed("local/sh-fail-role", 1, "gone", cx));
        assert!(!shown, "with the popover closed the window says it in a toast");
    }

    #[gpui::test]
    fn the_guests_command_shows_the_popover_opens_a_role_list_and_hiding_closes_both(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Sam", "state": "allowed", "words": ["c", "d"] }]);
        let (host, cx) = open_shared(cx, "guests-cmd-s", share_of("guests-cmd-s", "sh-guests-cmd", guests));
        let view = view_of(&host, cx);
        let act = |cx: &mut VisualTestContext, shown: Option<bool>, role_list: Option<u8>| {
            let answer = view.update_in(cx, |view, window, cx| view.guests_act(shown, role_list, window, cx));
            draw(cx);
            answer
        };
        let answer = act(cx, None, Some(2));
        assert!(answer.unwrap_err().contains("show the popover first"), "a role list exists only once the popover drew its guest");
        assert_eq!(act(cx, None, None).unwrap(), json!({ "shown": true, "share": "local/sh-guests-cmd" }), "no shown toggles it open");
        assert!(cx.debug_bounds("conversation-share-menu").is_some());
        act(cx, None, Some(2)).unwrap();
        assert!(cx.debug_bounds("conversation-share-role-2-popover").is_some(), "role_list opens that guest's list");
        assert!(cx.debug_bounds("conversation-share-role-1-popover").is_none(), "and no other");
        assert_eq!(act(cx, Some(false), None).unwrap()["shown"], json!(false));
        assert!(cx.debug_bounds("conversation-share-menu").is_none());
        assert!(cx.debug_bounds("conversation-share-role-2-popover").is_none(), "hiding the popover closes its open role list too");
    }

    #[gpui::test]
    fn picking_editor_asks_the_window_to_set_it(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }]);
        let (host, cx) = open_shared(cx, "pick-editor-s", share_of("pick-editor-s", "sh-pick-editor", guests));
        click(cx, "conversation-share");
        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("down enter");
        assert_eq!(asked(&host, cx), ["role local/sh-pick-editor 1 editor"], "the conversation only reports the pick: the window asks the person");
    }

    #[gpui::test]
    fn a_role_pick_stays_while_its_call_runs_and_a_failed_call_puts_the_daemons_role_back(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Alex", "state": "allowed", "words": ["a", "b"] }]);
        let (host, cx) = open_shared(cx, "pick-s", share_of("pick-s", "sh-pick", guests.clone()));
        click(cx, "conversation-share");
        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("up enter");
        let view = view_of(&host, cx);
        let shown = |cx: &mut VisualTestContext| {
            cx.read(|cx| view.read(cx).role_selects.get(&("local/sh-pick".to_owned(), 1)).and_then(|(select, _)| select.read(cx).selected().map(|item| item.label.to_string())))
        };
        let redraw = |cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| view.tick_share(std::time::Instant::now() + std::time::Duration::from_secs(60), cx));
            draw(cx);
        };
        redraw(cx);
        assert_eq!(shown(cx).as_deref(), Some("Viewer"), "the clock's redraw keeps the pick while the daemon still says participant");

        view.update(cx, |view, cx| view.forget_role_pick("local/sh-pick", 1, cx));
        redraw(cx);
        assert_eq!(shown(cx).as_deref(), Some("Participant"), "a failed call puts the daemon's role back");

        click(cx, "conversation-share-role-1");
        cx.simulate_keystrokes("up enter");
        let mut confirmed = share_of("pick-s", "sh-pick", guests);
        confirmed["guests"][0]["role"] = json!("viewer");
        news(&host, cx, confirmed);
        assert!(cx.read(|cx| view.read(cx).role_picks.is_empty()), "the daemon's news settles the pick");
        assert_eq!(shown(cx).as_deref(), Some("Viewer"));
    }

    #[gpui::test]
    fn a_row_that_asks_names_the_role_the_guest_joins_with_and_keeps_the_height_of_the_others(cx: &mut TestAppContext) {
        let guests = json!([
            { "id": 1, "name": "Alex", "state": "requesting", "words": ["amber", "tiger"], "role": "viewer" },
            { "id": 2, "name": "Sam", "state": "requesting", "words": ["amber", "tiger"] },
            { "id": 3, "name": "Jo", "state": "allowed", "words": ["c", "d"] },
        ]);
        let (_host, cx) = open_shared(cx, "join-s", share_of("join-s", "sh-join", guests));
        click(cx, "conversation-share");
        let heights: Vec<_> = (1..=3).map(|id| cx.debug_bounds(Box::leak(format!("conversation-share-row-{id}").into_boxed_str())).unwrap().size.height).collect();
        assert!(heights.windows(2).all(|pair| pair[0] == pair[1]), "a row that asks and one that is in are as tall as each other: {heights:?}");
        let words = crate::sharing::state::Guest { role: crate::sharing::state::Role::Viewer, ..serde_json::from_value(json!({ "id": 1, "name": "Alex", "words": ["amber", "tiger"] })).unwrap() };
        assert_eq!(words.request_line(), "Joins as Viewer. Words: amber-tiger");
    }

    #[test]
    fn only_a_lost_guest_row_fades_and_to_the_inactive_level() {
        assert_eq!(guest_fade(GuestState::Lost), Some(crate::ui::tokens::fade::INACTIVE));
        assert_eq!(guest_fade(GuestState::Allowed), None);
        assert_eq!(guest_fade(GuestState::Requesting), None);
    }

    #[gpui::test]
    fn invite_another_fades_with_a_code_out_and_at_four_guests_and_otherwise_opens_the_dialog(cx: &mut TestAppContext) {
        let guest = |id: u8, state: &str| json!({ "id": id, "name": format!("Guest {id}"), "state": state, "words": ["a", "b"] });
        let mut out = share_of("inv-s", "sh-inv", json!([guest(1, "allowed")]));
        out["code"] = json!("4821-7730");
        let (host, cx) = open_shared(cx, "inv-s", out);
        click(cx, "conversation-share");
        click(cx, "conversation-share-invite");
        assert!(asked(&host, cx).is_empty(), "a code is out: a second would replace it, so the button waits");

        news(&host, cx, share_of("inv-s", "sh-inv", json!([guest(1, "allowed"), guest(2, "allowed"), guest(3, "lost"), guest(4, "requesting")])));
        click(cx, "conversation-share-invite");
        assert!(asked(&host, cx).is_empty(), "four guests hold the four places, a lost one included");

        news(&host, cx, share_of("inv-s", "sh-inv", json!([guest(1, "allowed"), guest(2, "allowed"), guest(3, "lost"), guest(4, "left")])));
        assert!(cx.debug_bounds("conversation-share-invite").is_some(), "the button never goes away, it only fades");
        click(cx, "conversation-share-invite");
        assert_eq!(asked(&host, cx), ["invite inv-s claude"], "a guest who left frees a place: the window opens the Share dialog for the conversation");
        assert!(cx.debug_bounds("conversation-share-menu").is_none(), "and the popover makes room for it");
    }

    #[gpui::test]
    fn invite_another_on_a_link_share_fades_while_the_link_is_on_and_opens_the_dialog_once_it_is_off(cx: &mut TestAppContext) {
        let link = |extra: serde_json::Value| {
            let mut link = json!({ "role": "participant", "uses": 3, "used": 1, "expires_in_ms": 21 * 60 * 1000u64, "denials": 0 });
            link.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            invited("invl-s", "sh-invl", link)
        };
        let (host, cx) = open_shared(cx, "invl-s", link(json!({})));
        click(cx, "conversation-share");
        let button = cx.debug_bounds("conversation-share-invite").expect("the button");
        click(cx, "conversation-share-invite");
        assert!(asked(&host, cx).is_empty(), "the link is still on: a new one would replace it, so the button waits");

        news(&host, cx, link(json!({ "off": "off" })));
        assert_eq!(cx.debug_bounds("conversation-share-invite"), Some(button), "the button keeps its place and size");
        click(cx, "conversation-share-invite");
        assert_eq!(asked(&host, cx), ["invite invl-s claude"], "a link that is off makes nothing by itself: the dialog asks for the guests and the role");
    }

    fn center_y(bounds: gpui::Bounds<gpui::Pixels>) -> f32 {
        f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0
    }

    fn center_x(bounds: gpui::Bounds<gpui::Pixels>) -> f32 {
        f32::from(bounds.origin.x) + f32::from(bounds.size.width) / 2.0
    }

    fn left(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
        f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).origin.x)
    }

    #[gpui::test]
    fn initials_sit_centred_inside_their_disc_in_the_chip_and_the_rows(cx: &mut TestAppContext) {
        let guests = json!([{ "id": 1, "name": "Hayden Work", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Wu Wu", "state": "allowed", "words": ["c", "d"] }]);
        let (_host, cx) = open_shared(cx, "disc-s", share_of("disc-s", "sh-disc", guests));
        click(cx, "conversation-share");
        for disc in ["conversation-share-tile-1", "conversation-share-tile-2", "conversation-share-guest-1", "conversation-share-guest-2"] {
            let outer = cx.debug_bounds(disc).unwrap_or_else(|| panic!("{disc} is not drawn"));
            let text: &'static str = Box::leak(format!("{disc}-initials").into_boxed_str());
            let inner = cx.debug_bounds(text).unwrap_or_else(|| panic!("{text} is not drawn"));
            assert!(
                inner.left() >= outer.left() && inner.right() <= outer.right() && inner.top() >= outer.top() && inner.bottom() <= outer.bottom(),
                "{disc}: the initials fit in the disc: {outer:?} {inner:?}"
            );
            assert!((center_x(outer) - center_x(inner)).abs() <= 1.0 && (center_y(outer) - center_y(inner)).abs() <= 1.0, "{disc}: the initials are centred: {outer:?} {inner:?}");
        }
    }

    #[gpui::test]
    fn the_popover_lines_up_its_head_its_rows_and_its_footer(cx: &mut TestAppContext) {
        let mut raw = share_of("align-s", "sh-align", json!([{ "id": 1, "name": "Hayden Work", "state": "allowed", "words": ["a", "b"], "path": { "direct": false, "rtt_ms": 105 } }]));
        raw["ends_in_ms"] = json!(3 * 3_600_000 + 59 * 60_000);
        let (_host, cx) = open_shared(cx, "align-s", raw);
        click(cx, "conversation-share");

        let ends = cx.debug_bounds("conversation-share-ends").unwrap();
        let extend = cx.debug_bounds("conversation-share-extend").unwrap();
        assert!((center_y(ends) - center_y(extend)).abs() <= 1.0, "the end time and +1 hour share a centre line: {ends:?} {extend:?}");

        let avatar = cx.debug_bounds("conversation-share-guest-1").unwrap();
        let name_and_detail = cx.debug_bounds("conversation-share-line-1").unwrap();
        let row = cx.debug_bounds("conversation-share-row-1").unwrap();
        assert!((center_y(avatar) - center_y(row)).abs() <= 1.0, "the avatar is centred on the row: {avatar:?} {row:?}");
        assert!(center_y(avatar) > f32::from(row.origin.y) && f32::from(name_and_detail.origin.y) < center_y(row) + f32::from(name_and_detail.size.height), "the avatar sits beside its two lines");

        let inset = left(cx, "conversation-share-guest-1");
        assert!((left(cx, "conversation-share-invite") - inset).abs() <= 1.0, "the footer starts where the rows do");
        let remove_right = f32::from(cx.debug_bounds("conversation-share-remove-1").unwrap().bottom_right().x);
        let stop_right = f32::from(cx.debug_bounds("conversation-share-stop").unwrap().bottom_right().x);
        assert!((remove_right - stop_right).abs() <= 1.0, "Remove and Stop sharing end on one edge: {remove_right} {stop_right}");
        let extend_right = f32::from(extend.bottom_right().x);
        assert!((extend_right - stop_right).abs() <= 1.0, "and so does +1 hour: {extend_right} {stop_right}");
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
    fn the_row_the_chip_and_their_words_follow_who_types_and_nothing_moves(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "tw-s", share_of("tw-s", "sh-tw", typing_guests(&[])));
        click(cx, "conversation-share");
        let rest: Vec<_> = ["conversation-share", "conversation-share-menu", "conversation-share-guest-1", "conversation-share-line-1", "conversation-share-line-2"]
            .iter()
            .map(|s| (*s, cx.debug_bounds(s)))
            .collect();
        assert!(rest.iter().all(|(_, b)| b.is_some()), "the chip, the popover and the rows are drawn");
        assert!(cx.debug_bounds("conversation-share-typing").is_none());
        let lines = |host: &Entity<Host>, cx: &mut VisualTestContext| view_of(host, cx).read_with(cx, |view, _| view.share_row_lines());
        assert_eq!(lines(&host, cx)[0].1, "", "a guest with no path and nothing waiting has an empty line");

        for (who, row, chip) in [
            (&[1u8][..], "typing a suggestion", "Alex is typing"),
            (&[1, 2][..], "typing a suggestion", "Alex and Sam are typing"),
            (&[1, 2, 3][..], "typing a suggestion", "Alex, Sam and Jo are typing"),
        ] {
            news(&host, cx, share_of("tw-s", "sh-tw", typing_guests(who)));
            let share = view_of(&host, cx).read_with(cx, |view, _| view.live_share().expect("the share"));
            assert_eq!(super::typing_line(&share).as_deref(), Some(chip));
            let shown = lines(&host, cx);
            assert_eq!(shown.iter().filter(|(_, line)| line == row).map(|(id, _)| *id).collect::<Vec<_>>(), who, "only a typing guest's row reads {row:?}");
            assert!(cx.debug_bounds("conversation-share-typing").is_some(), "the chip's text slot shows the words");
            for (selector, before) in &rest {
                assert_eq!(cx.debug_bounds(selector), *before, "{selector} keeps its bounds while {chip}");
            }
        }
        news(&host, cx, share_of("tw-s", "sh-tw", typing_guests(&[])));
        assert!(cx.debug_bounds("conversation-share-typing").is_none(), "when the typing stops the chip is as it was");
        for (selector, before) in &rest {
            assert_eq!(cx.debug_bounds(selector), *before, "{selector}");
        }
    }

    #[gpui::test]
    fn a_long_name_typing_shows_the_short_word_in_the_chip_and_the_whole_name_in_its_tooltip_and_label(cx: &mut TestAppContext) {
        let long = "Maximiliana Featherstonehaugh-Smythe";
        let guests = |typing: bool| json!([{ "id": 1, "name": long, "state": "allowed", "words": ["a", "b"], "typing": typing }, { "id": 2, "name": "Sam", "state": "allowed", "words": ["c", "d"], "typing": typing }]);
        let (host, cx) = open_shared(cx, "tl-s", share_of("tl-s", "sh-tl", guests(false)));
        draw(cx);
        let chip = cx.debug_bounds("conversation-share").expect("the chip");

        news(&host, cx, share_of("tl-s", "sh-tl", guests(true)));
        let word = cx.debug_bounds("conversation-share-typing").expect("the short word");
        assert_eq!(cx.debug_bounds("conversation-share"), Some(chip), "the chip keeps its bounds");
        assert!(word.left() >= chip.left() && word.right() <= chip.right(), "the word fits inside the chip: {word:?} in {chip:?}");
        let share = view_of(&host, cx).read_with(cx, |view, _| view.live_share().expect("the share"));
        assert_eq!(super::typing_line(&share).as_deref(), Some(format!("{long} and Sam are typing").as_str()), "the tooltip and label name everyone, whole");
        assert_eq!(super::CHIP_TYPING, "typing");
    }

    fn invited(session: &str, id: &str, invite: serde_json::Value) -> serde_json::Value {
        let mut share = share_of(session, id, json!([{ "id": 1, "name": "Mina Park", "state": "allowed", "words": ["a", "b"] }]));
        share["invite"] = invite;
        share
    }

    fn live(used: u8) -> serde_json::Value {
        json!({ "role": "viewer", "uses": 4, "used": used, "expires_in_ms": 21 * 60 * 1000u64, "denials": 0 })
    }

    #[test]
    fn the_invite_row_says_the_role_the_uses_and_the_time_left_or_why_it_is_off() {
        let now = std::time::Instant::now();
        let invite = |extra: serde_json::Value| {
            let mut raw = live(3);
            raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<crate::sharing::state::Invite>(raw)
                .map(|mut invite| {
                    invite.deadline = invite.expires_in_ms.map(|ms| now + Duration::from_millis(ms));
                    invite
                })
                .unwrap()
        };
        assert_eq!(invite_words(&invite(json!({})), now), "Viewer link, 3 of 4 used, expires in 21:00");
        assert_eq!(invite_words(&invite(json!({ "expires_in_ms": null })), now), "Viewer link, 3 of 4 used, lasts with the share");
        for (off, words) in
            [("expired", "Viewer link, expired"), ("used_up", "Viewer link, all 4 used"), ("off", "Viewer link, turned off"), ("denials", "Viewer link, off after 5 denied or failed joins")]
        {
            assert_eq!(invite_words(&invite(json!({ "off": off, "denials": 5 })), now), words);
        }
        assert_eq!(invite_words(&invite(json!({ "off": "used_up", "uses": 1, "used": 1 })), now), "Viewer link, used");
    }

    #[test]
    fn an_invite_whose_room_someone_else_holds_says_so_until_the_host_turns_it_off() {
        let now = std::time::Instant::now();
        let taken = serde_json::from_value::<Invite>(json!({ "role": "viewer", "uses": 4, "used": 1, "taken": true, "unconnected": 2 })).unwrap();
        assert_eq!(invite_words(&taken, now), "Viewer link, someone else holds its room; make a new one");
        let off = serde_json::from_value::<Invite>(json!({ "role": "viewer", "uses": 4, "taken": true, "off": "off" })).unwrap();
        assert_eq!(invite_words(&off, now), "Viewer link, turned off");
    }

    #[gpui::test]
    fn the_invite_is_a_row_in_the_guest_list_with_copy_and_turn_off_that_fade_in_place_once_it_is_off(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "invrow-s", invited("invrow-s", "sh-invrow", live(2)));
        click(cx, "conversation-share");
        assert!(cx.debug_bounds("conversation-share-invite-row").is_some() && cx.debug_bounds("conversation-share-row-1").is_some(), "the link is a row beside the guest");
        let row = cx.debug_bounds("conversation-share-invite-row").unwrap();

        click(cx, "conversation-share-invite-copy");
        assert_eq!(asked(&host, cx), ["copy-link local/sh-invrow"], "Copy asks the window for share.link; the view never holds the link");
        assert!(host.read_with(cx, |host, cx| host.view.read(cx).invite_link_copies.is_none()), "Copied waits until the link reached the clipboard");
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.invite_link_copied(cx)));
        assert!(host.read_with(cx, |host, cx| host.view.read(cx).invite_link_copies.is_some()), "the window's word that the link is on the clipboard says Copied");

        click(cx, "conversation-share-invite-off");
        click(cx, "conversation-share-invite-off");
        assert_eq!(asked(&host, cx), ["copy-link local/sh-invrow", "uninvite local/sh-invrow"], "Turn off is share.uninvite by the share's machine-qualified id, once while its answer is on its way");

        let mut off = live(2);
        off["off"] = json!("expired");
        news(&host, cx, invited("invrow-s", "sh-invrow", off));
        cx.executor().advance_clock(super::ANSWER_WAIT);
        cx.run_until_parked();
        draw(cx);
        assert_eq!(cx.debug_bounds("conversation-share-invite-row"), Some(row), "the row keeps its bounds when the link turns off");
        click(cx, "conversation-share-invite-off");
        assert_eq!(asked(&host, cx), ["copy-link local/sh-invrow", "uninvite local/sh-invrow"], "a link that is off has nothing to turn off");
    }

    #[gpui::test]
    fn copy_fades_while_its_click_waits_for_the_answer_and_a_retry_waits_with_it(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "copyhold-s", invited("copyhold-s", "sh-copyhold", live(2)));
        click(cx, "conversation-share");
        let invite = host.read_with(cx, |host, cx| host.view.read(cx).live_share().and_then(|share| share.invite)).expect("the share has a link");
        assert!(!host.read_with(cx, |host, cx| host.view.read(cx).copy_is_faded(&invite)), "a working link can be copied");
        click(cx, "conversation-share-invite-copy");
        assert!(host.read_with(cx, |host, cx| host.view.read(cx).copy_is_faded(&invite)), "Copy fades while its call is held, as Turn off does");
        click(cx, "conversation-share-invite-copy");
        assert_eq!(asked(&host, cx), ["copy-link local/sh-copyhold"], "a click on the faded button asks nothing");
        cx.executor().advance_clock(super::ANSWER_WAIT);
        cx.run_until_parked();
        draw(cx);
        assert!(!host.read_with(cx, |host, cx| host.view.read(cx).copy_is_faded(&invite)), "after the wait Copy takes a retry");
    }

    #[gpui::test]
    fn a_link_whose_room_someone_else_holds_offers_a_new_invite_in_the_copy_slot_and_keeps_the_row_still(cx: &mut TestAppContext) {
        let (host, cx) = open_shared(cx, "taken-s", invited("taken-s", "sh-taken", live(3)));
        click(cx, "conversation-share");
        let row = cx.debug_bounds("conversation-share-invite-row").unwrap();
        assert!(cx.debug_bounds("conversation-share-invite-copy").is_some() && cx.debug_bounds("conversation-share-invite-new").is_none());

        let mut taken = live(3);
        taken["taken"] = json!(true);
        news(&host, cx, invited("taken-s", "sh-taken", taken));
        assert!(cx.debug_bounds("conversation-share-invite-copy").is_none(), "a link nobody can reach has nothing to copy");
        assert_eq!(cx.debug_bounds("conversation-share-invite-row").map(|b| b.size.height), Some(row.size.height), "the row keeps its height");
        click(cx, "conversation-share-invite-new");
        assert_eq!(asked(&host, cx), ["invite taken-s claude"], "New invite opens the same dialog as Invite another");
    }

    #[gpui::test]
    fn a_share_with_no_invite_has_no_invite_row(cx: &mut TestAppContext) {
        let (_host, cx) = open_shared(cx, "noinv-s", share_of("noinv-s", "sh-noinv", json!([{ "id": 1, "name": "Mina", "state": "allowed", "words": ["a", "b"] }])));
        click(cx, "conversation-share");
        assert!(cx.debug_bounds("conversation-share-invite-row").is_none());
    }
}
