//! The messages guests propose, in the transcript's last rows. A guest sees its own and the other guests' waiting messages faded, with
//! Withdraw on its own, and what the host answered. The host sees a card for each waiting message, with the guest's whole text as
//! plain text, Approve and Reject. Both sit above the turn's activity line, inside the feed, so they never cover what scrolls under
//! them and never move the composer. The conversation never answers a proposal itself: it asks the window, which runs the
//! `share.*` op, and the daemon's news changes the rows.

use std::collections::{HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{ConversationView, ConversationViewEvent, bubble_segments, capped_to, gap_before, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::joined::JoinedState;
use crate::sharing::proposals::{Card, CardLook, GuestLook, GuestRow, Handoffs, Proposal, ProposalState, guest_rows, host_cards, revealed, user_rows_with};
use crate::sharing::state::initials_of;
use crate::ui::{self, Button, ButtonKind, sidebar_icons, tokens};

/// A card's text is this tall at most, in design px, before it scrolls.
const CARD_TEXT_CAP: f32 = 160.0;
/// The room of each of the card's answers. Reject and Dismiss, and Approve with or without its border when it fades, end at the same edge,
/// so a click aimed at one never lands beside the other.
const ANSWER_SLOT: f32 = 84.0;

/// What the conversation keeps of the proposals beside what the daemons hold.
#[derive(Default)]
pub(super) struct Proposals {
    /// Rows the guest hid with Edit or Dismiss, and cards the host dismissed after the guest left: the app's own state.
    dismissed: HashSet<String>,
    /// Proposals with a call on the way: their buttons wait so a second click is not a second call.
    busy: HashSet<String>,
    handoffs: Handoffs,
    /// What the tail drew last, so a change remeasures the row that holds it.
    drawn: String,
}

#[derive(Debug)]
enum Tail {
    Guest { host: String, offline: bool, rows: Vec<GuestRow> },
    Host { share: String, cards: Vec<Card> },
}

impl ConversationView {
    /// The joined share this conversation shows, for a guest's view.
    fn joined_share(&self) -> Option<String> {
        self.guest.as_ref()?;
        self.session.strip_prefix("joined:").map(str::to_owned)
    }

    fn rows_saying(&self, text: &str) -> usize {
        daemon::with_conversation(&self.session, &self.agent, |c| c.map_or(0, |c| user_rows_with(&c.items, text)))
    }

    fn held_proposals(&self) -> Vec<Proposal> {
        if let Some(id) = self.joined_share() {
            return daemon::with_joined(|joined| joined.get(&id).map(|view| view.proposals.clone())).unwrap_or_default();
        }
        if self.guest.is_some() {
            return Vec::new();
        }
        self.live_share().map(|share| share.proposals).unwrap_or_default()
    }

    fn tail(&self) -> Option<Tail> {
        if let Some(id) = self.joined_share() {
            let view = daemon::with_joined(|joined| joined.get(&id).cloned())?;
            let rows = guest_rows(&view.proposals, view.is_over(), &self.proposals.dismissed, &self.proposals.handoffs, |text| self.rows_saying(text));
            return (!rows.is_empty()).then(|| Tail::Guest { host: view.host_name(), offline: view.state == JoinedState::Offline, rows });
        }
        if self.guest.is_some() {
            return None;
        }
        let share = self.live_share()?;
        let id = share.qualified_id();
        let left = |key: &str| daemon::with_shares(|shares| shares.left_with_waiting(&id, key));
        let cards = host_cards(&share, left, &self.proposals.dismissed, &self.proposals.handoffs, |text| self.rows_saying(text));
        (!cards.is_empty()).then_some(Tail::Host { share: id, cards })
    }

    /// Whether the tail draws any proposal: the feed has something to draw even when the conversation has no rows.
    pub(super) fn has_proposal_rows(&self) -> bool {
        self.tail().is_some()
    }

    /// Takes the daemons' proposals in: notes the ones that start to wait, and remeasures the feed's last row when what it draws
    /// changed. Whether it did.
    pub(super) fn sync_proposals(&mut self) -> bool {
        let held = self.held_proposals();
        let counts: HashMap<String, usize> = held.iter().filter(|p| p.state == ProposalState::Waiting).map(|p| (p.text.clone(), self.rows_saying(&p.text))).collect();
        self.proposals.handoffs.observe(&held, |text| counts.get(text).copied().unwrap_or(0));
        let live = |key: &String| held.iter().any(|p| p.key() == *key);
        self.proposals.dismissed.retain(live);
        self.proposals.busy.retain(|key| held.iter().any(|p| p.key() == *key && p.state == ProposalState::Waiting));
        let drawn = format!("{:?}", self.tail());
        if drawn == self.proposals.drawn {
            return false;
        }
        self.proposals.drawn = drawn;
        let tail = self.seen_items.len();
        self.list.remeasure_items(tail..tail + 1);
        true
    }

    /// The proposals' rows for the feed's last row, or none.
    pub(super) fn proposal_tail(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tail = self.tail()?;
        let mut before = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.last().and_then(|item| item["kind"].as_str().map(str::to_owned))));
        let mut rows = Vec::new();
        let top = |before: &mut Option<String>| {
            let gap = gap_before(before.as_deref(), "user", false);
            *before = Some("user".to_owned());
            gap
        };
        match tail {
            Tail::Guest { host, offline, rows: guest } => {
                for row in &guest {
                    rows.push(self.guest_row(row, &host, offline, top(&mut before), window, cx));
                }
            }
            Tail::Host { share, cards } => {
                for card in &cards {
                    rows.push(self.host_card(card, &share, top(&mut before), window, cx));
                }
            }
        }
        Some(div().id("conversation-proposals").debug_selector(|| "conversation-proposals".into()).flex().flex_col().children(rows).into_any_element())
    }

    /// The bubble of the person's own messages, which a sent proposal turns into where it stands.
    fn proposal_bubble(&self, key: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let segments = bubble_segments(text);
        if segments.is_empty() {
            return div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text.to_owned()).into_any_element();
        }
        self.bubble(&format!("proposal-{}", slug(key)), segments, window, cx).into_any_element()
    }

    fn guest_row(&self, row: &GuestRow, host: &str, offline: bool, top: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let slug = slug(&row.key);
        let sent = row.look == GuestLook::Sent;
        let selector = format!("conversation-proposal-{slug}");
        let author = row.author.clone().filter(|_| !sent).map(|name| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(name));
        let bubble = self.proposal_bubble(&row.key, &row.text, window, cx);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .px(self.lane_padding())
            .pt(z(top))
            .flex()
            .flex_col()
            .gap(z(space::STACK))
            .child(div().w_full().flex().flex_col().items_end().gap(z(space::TIGHT)).when(!sent, |d| d.opacity(tokens::fade::INACTIVE)).children(author).child(bubble))
            .children(self.guest_caption(row, host, offline, &slug, cx))
            .into_any_element()
    }

    /// The line under a guest's row: where it stands and what the guest can do about it. Every look keeps the same height.
    fn guest_caption(&self, row: &GuestRow, host: &str, offline: bool, slug: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let busy = self.proposals.busy.contains(&row.key);
        let words = row.look.words(host)?;
        let buttons: Vec<AnyElement> = match row.look {
            GuestLook::Sent | GuestLook::NotSent => Vec::new(),
            GuestLook::Waiting => {
                let withdraw = row.mine.then(|| {
                    let (key, id) = (row.key.clone(), row.id.clone());
                    let button = Button::new(SharedString::from(format!("conversation-withdraw-{slug}")), "Withdraw", ButtonKind::Secondary)
                        .in_row()
                        .disabled(busy || offline)
                        .on_click(cx.listener(move |this, _, _, cx| this.withdraw_proposal(&key, &id, cx)));
                    if offline { button.tip(format!("Not connected to {host}")) } else { button }.into_any_element()
                });
                withdraw.into_iter().collect()
            }
            GuestLook::Rejected => {
                let (key, text) = (row.key.clone(), row.text.clone());
                let dismiss_key = row.key.clone();
                let edit = Button::new(SharedString::from(format!("conversation-edit-{slug}")), "Edit", ButtonKind::Secondary)
                    .in_row()
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_proposal(&key, &text, cx)));
                let dismiss = Button::new(SharedString::from(format!("conversation-dismiss-{slug}")), "Dismiss", ButtonKind::Secondary)
                    .in_row()
                    .on_click(cx.listener(move |this, _, _, cx| this.dismiss_proposal(&dismiss_key, cx)));
                vec![edit.into_any_element(), dismiss.into_any_element()]
            }
        };
        let selector = format!("conversation-proposal-caption-{slug}");
        Some(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .gap(z(space::ROW))
                .h(z(sidebar_icons::ROW_BUTTON))
                .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words))
                .children(buttons)
                .into_any_element(),
        )
    }

    /// The host's card for one proposal, drawn like a tool's permission card: who wrote it, the whole text, Reject and Approve.
    fn host_card(&self, card: &Card, share: &str, top: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let slug = slug(&card.key);
        if card.look == CardLook::Sent {
            let selector = format!("conversation-proposal-{slug}");
            let bubble = self.proposal_bubble(&card.key, &card.text, window, cx);
            return div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .px(self.lane_padding())
                .pt(z(top))
                .child(div().w_full().flex().flex_col().items_end().child(bubble))
                .into_any_element();
        }
        let gone = card.look == CardLook::Gone;
        let busy = self.proposals.busy.contains(&card.key);
        let title = card.title();
        let header = div()
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .child(super::share::tile(initials_of(&card.author), ("conversation-card-tile", usize::from(card.guest))))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("foreground")).font_weight(FontWeight::MEDIUM).child(title))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(ui::time::clock_ms(card.at as i64)));
        // Plain text, never Markdown or a bubble: the host reads exactly what the agent would get, and a control or invisible
        // character shows as its code point.
        let text = capped_to(
            CARD_TEXT_CAP,
            &format!("proposal-{slug}"),
            &self.scroll(&format!("proposal-{slug}")),
            div().text_size(z(tokens::text::FIELD)).text_color(c("foreground")).child(revealed(&card.text)),
        );
        let (share_id, proposal) = (share.to_owned(), card.id.clone());
        let (reject_share, reject_proposal, reject_key) = (share_id.clone(), proposal.clone(), card.key.clone());
        let dismiss_key = card.key.clone();
        let second = if gone {
            Button::new(SharedString::from(format!("conversation-card-dismiss-{slug}")), "Dismiss", ButtonKind::Secondary)
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_proposal(&dismiss_key, cx)))
        } else {
            Button::new(SharedString::from(format!("conversation-card-reject-{slug}")), "Reject", ButtonKind::Secondary)
                .compact()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_proposal(&reject_share, &reject_key, &reject_proposal, false, cx)))
        };
        let approve_key = card.key.clone();
        let approve_tip = if gone { format!("{} left, so this can't be sent", card.author) } else { format!("Send this to {}", crate::programs::name(&self.agent)) };
        let approve = Button::new(SharedString::from(format!("conversation-card-approve-{slug}")), "Approve", ButtonKind::Primary)
            .compact()
            .disabled(busy || gone)
            .tip(approve_tip)
            .on_click(cx.listener(move |this, _, _, cx| this.answer_proposal(&share_id, &approve_key, &proposal, true, cx)));
        let selector = format!("conversation-card-{slug}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .px(self.lane_padding())
            .pt(z(top))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(space::ROW))
                    .p(z(space::ROW + space::STACK))
                    .rounded(z(tokens::radius::XL))
                    .border_1()
                    .border_color(c("panel_border"))
                    .bg(c("raised"))
                    .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(2.0)), blur_radius: px(8.0), spread_radius: px(0.0), inset: false }])
                    .when(gone, |d| d.opacity(tokens::fade::INACTIVE))
                    .child(header)
                    .child(text)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(z(space::ROW))
                            .child(div().w(z(ANSWER_SLOT)).flex().justify_end().child(second))
                            .child(div().w(z(ANSWER_SLOT)).flex().justify_end().child(approve)),
                    ),
            )
            .into_any_element()
    }

    fn withdraw_proposal(&mut self, key: &str, id: &str, cx: &mut Context<Self>) {
        if self.joined_share().is_some() && self.proposals.busy.insert(key.to_owned()) {
            cx.emit(ConversationViewEvent::WithdrawProposal { proposal: id.to_owned() });
            cx.notify();
        }
    }

    fn answer_proposal(&mut self, share: &str, key: &str, id: &str, approve: bool, cx: &mut Context<Self>) {
        if self.proposals.busy.insert(key.to_owned()) {
            cx.emit(ConversationViewEvent::AnswerProposal { share: share.to_owned(), proposal: id.to_owned(), approve });
            cx.notify();
        }
    }

    /// The call for proposal `id` failed: its buttons work again.
    pub fn proposal_call_failed(&mut self, id: &str, cx: &mut Context<Self>) {
        let ends = format!(":{id}");
        self.proposals.busy.retain(|key| !key.ends_with(&ends));
        cx.notify();
    }

    /// Hides a row or card. Only the app forgets it: the daemon keeps the proposal until it trims its old ones.
    fn dismiss_proposal(&mut self, key: &str, cx: &mut Context<Self>) {
        self.proposals.dismissed.insert(key.to_owned());
        self.sync_proposals();
        cx.notify();
    }

    /// Edit on a rejected row: its words go back to the guest's composer and the row goes.
    fn edit_proposal(&mut self, key: &str, text: &str, cx: &mut Context<Self>) {
        self.dismiss_proposal(key, cx);
        cx.emit(ConversationViewEvent::EditProposal { text: text.to_owned() });
    }

    #[cfg(test)]
    pub(crate) fn proposal_rows(&self) -> Vec<(String, GuestLook)> {
        match self.tail() {
            Some(Tail::Guest { rows, .. }) => rows.into_iter().map(|row| (row.id, row.look)).collect(),
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn proposal_cards(&self) -> Vec<(String, CardLook)> {
        match self.tail() {
            Some(Tail::Host { cards, .. }) => cards.into_iter().map(|card| (card.id, card.look)).collect(),
            _ => Vec::new(),
        }
    }
}

/// A key as a selector or id part: no colon.
fn slug(key: &str) -> String {
    key.replace(':', "-")
}

#[cfg(test)]
mod tests {
    use super::CardLook;
    use crate::conversation_view::{ConversationView, ConversationViewEvent};
    use crate::settings::z;
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div};
    use serde_json::{Value, json};

    struct Host {
        tag: &'static str,
        view: Entity<ConversationView>,
        asked: Vec<String>,
        _events: Subscription,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    fn items(rows: &[(&str, &str, &str)]) -> Value {
        Value::Array(rows.iter().map(|(id, kind, text)| json!({ "id": id, "kind": kind, "text": text })).collect())
    }

    fn hold_items(tag: &str, rows: Value) {
        let session = format!("cards-{tag}");
        crate::daemon::set_conversation(&session, "claude", json!({ "session": session, "view": "conversation", "agent": "claude", "status": "idle", "items": rows }));
    }

    fn share(tag: &str, guests: Value, proposals: Value) -> Value {
        json!({ "id": format!("sh-{tag}"), "machine": "local", "session": format!("cards-{tag}"), "agent": "claude", "state": "live", "history": true, "created_at": 1, "guests": guests, "proposals": proposals })
    }

    fn guest(id: u8, name: &str, state: &str) -> Value {
        json!({ "id": id, "name": name, "state": state, "words": ["amber", "tiger"] })
    }

    fn proposal(id: &str, guest: u8, name: &str, state: &str, text: &str) -> Value {
        json!({ "id": id, "guest": guest, "author_name": name, "text": text, "at": 1_800_000_000_000u64, "state": state })
    }

    fn approved(id: &str, text: &str) -> Value {
        json!([{ "id": id, "guest": 1, "author_name": "Alex Kim", "text": text, "at": 1, "state": "approved", "decided_by": { "kind": "person", "name": "Hayden" }, "decided_at": 2 }])
    }

    fn arr(items: Vec<Value>) -> Value {
        Value::Array(items)
    }

    fn open<'a>(cx: &'a mut TestAppContext, tag: &'static str, guests: Value, proposals: Value) -> (Entity<Host>, &'a mut VisualTestContext) {
        cx.update(gpui_base::init);
        cx.update(ktrlr_shell::init);
        hold_items(tag, items(&[("u1", "user", "Fix the QC checkout"), ("a1", "assistant", "Mapped QC to CA-QC.")]));
        let props = json!({ "session": format!("cards-{tag}"), "agent": "claude" });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConversationView::from_props(&props, window, cx));
            let events = cx.subscribe(&view, |this: &mut Host, _, event: &ConversationViewEvent, _| {
                if let ConversationViewEvent::AnswerProposal { share, proposal, approve } = event {
                    this.asked.push(format!("{} {share} {proposal}", if *approve { "approve" } else { "reject" }));
                }
            });
            Host { tag, view, asked: Vec::new(), _events: events }
        });
        cx.run_until_parked();
        news(&host, cx, guests, proposals);
        (host, cx)
    }

    fn news(host: &Entity<Host>, cx: &mut VisualTestContext, guests: Value, proposals: Value) {
        let tag = host.read_with(cx, |host, _| host.tag);
        crate::daemon::apply_share_for_test(share(tag, guests, proposals));
        follow(host, cx);
    }

    fn follow(host: &Entity<Host>, cx: &mut VisualTestContext) {
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.follow_daemon(cx)));
        draw(cx);
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        draw(cx);
    }

    fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    fn cards(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<(String, CardLook)> {
        cx.read(|cx| host.read(cx).view.read(cx).proposal_cards())
    }

    fn asked(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read(|cx| host.read(cx).asked.clone())
    }

    #[gpui::test]
    fn a_waiting_message_is_a_card_with_its_whole_text_as_plain_text_and_it_arrives_without_moving_anything(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-wait", arr(vec![alex.clone()]), arr(vec![]));
        let (composer, feed) = (cx.debug_bounds("conversation-composer-area").expect("the composer is drawn"), cx.debug_bounds("conversation-items").expect("the feed is drawn"));
        let tricky = "**not bold** [not a link](http://example.com) \u{200B}/clear\nsecond line";
        news(&host, cx, arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", tricky)]));
        assert_eq!(cards(&host, cx), [("p1".to_owned(), CardLook::Waiting)]);
        for selector in ["conversation-card-1-p1", "conversation-card-approve-1-p1", "conversation-card-reject-1-p1", "conversation-cap-proposal-1-p1", "conversation-card-tile-1"] {
            assert!(drawn(cx, selector), "{selector}");
        }
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer), "a card arriving does not move the composer");
        assert_eq!(cx.debug_bounds("conversation-items"), Some(feed), "or the feed that holds it");

        let long = "x".repeat(8 * 1024);
        news(&host, cx, arr(vec![alex, guest(2, "Sam Ortiz", "allowed")]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", tricky), proposal("q1", 2, "Sam Ortiz", "waiting", &long)]));
        assert_eq!(cards(&host, cx).len(), 2, "cards stack in the order they came");
        assert!(cx.debug_bounds("conversation-card-1-p1").unwrap().origin.y < cx.debug_bounds("conversation-card-2-q1").unwrap().origin.y);
        let cap = cx.debug_bounds("conversation-cap-proposal-2-q1").expect("a long text sits in a scrolling box");
        assert!(cap.size.height <= z(160.0), "8 KiB scrolls inside its card instead of filling the pane");
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer));
        assert_eq!(cx.debug_bounds("conversation-items"), Some(feed));

        news(&host, cx, arr(vec![guest(1, "Alex Kim", "allowed")]), arr(vec![proposal("p1", 1, "Alex Kim", "rejected", tricky)]));
        assert!(cards(&host, cx).is_empty() && !drawn(cx, "conversation-card-1-p1"), "a rejected message's card goes");
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer), "and nothing moves when it goes");
    }

    #[gpui::test]
    fn approve_and_reject_ask_the_window_once_each_by_the_shares_machine_qualified_id_and_work_again_after_a_failure(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-ask", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "Also check the invoice export")]));
        click(cx, "conversation-card-approve-1-p1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-ask p1"]);
        click(cx, "conversation-card-approve-1-p1");
        click(cx, "conversation-card-reject-1-p1");
        assert_eq!(asked(&host, cx).len(), 1, "a second click while the call is on its way does nothing");
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.proposal_call_failed("p1", cx)));
        click(cx, "conversation-card-reject-1-p1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-ask p1", "reject local/sh-card-ask p1"], "the buttons work again once the window says the call failed");
    }

    #[gpui::test]
    fn an_approved_card_shows_what_was_sent_in_the_place_of_the_row_that_replaces_it(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let text = "Also check the invoice export";
        let (host, cx) = open(cx, "card-ok", arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", text)]));
        let composer = cx.debug_bounds("conversation-composer-area").unwrap();
        news(&host, cx, arr(vec![alex.clone()]), approved("p1", text));
        assert!(!drawn(cx, "conversation-card-1-p1") && !drawn(cx, "conversation-card-approve-1-p1"), "the card's buttons are gone");
        let sent = cx.debug_bounds("conversation-bubble-proposal-1-p1").expect("the text that went out is drawn as the message it becomes");
        hold_items("card-ok", items(&[("u1", "user", "Fix the QC checkout"), ("a1", "assistant", "Mapped QC to CA-QC."), ("u2", "user", text)]));
        follow(&host, cx);
        assert!(!drawn(cx, "conversation-proposal-1-p1"), "the real row has arrived, so the stand-in goes");
        let real = cx.debug_bounds("conversation-bubble-u2").expect("the real row is drawn");
        assert_eq!((real.origin, real.size), (sent.origin, sent.size), "the real row stands where the sent text stood");
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer));
    }

    #[gpui::test]
    fn a_guest_who_left_leaves_the_card_where_it_was_faded_with_approve_off_and_dismiss_in_place_of_reject(cx: &mut TestAppContext) {
        let (alex, sam) = (guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "allowed"));
        let waiting = |state: &str| [proposal("p1", 1, "Alex Kim", state, "Also check the invoice export"), proposal("q1", 2, "Sam Ortiz", "waiting", "Print the rates")];
        let (host, cx) = open(cx, "card-left", arr(vec![alex, sam.clone()]), Value::Array(waiting("waiting").to_vec()));
        let (card, approve, reject) =
            (cx.debug_bounds("conversation-card-1-p1").unwrap(), cx.debug_bounds("conversation-card-approve-1-p1").unwrap(), cx.debug_bounds("conversation-card-reject-1-p1").unwrap());
        let composer = cx.debug_bounds("conversation-composer-area").unwrap();
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "left"), sam]), Value::Array(waiting("withdrawn").to_vec()));
        assert_eq!(cards(&host, cx), [("p1".to_owned(), CardLook::Gone), ("q1".to_owned(), CardLook::Waiting)], "the card stays where it was");
        assert_eq!(cx.debug_bounds("conversation-card-1-p1"), Some(card), "at the same place and size");
        let faded = cx.debug_bounds("conversation-card-approve-1-p1").unwrap();
        assert_eq!((faded.right(), faded.origin.y, faded.size.height), (approve.right(), approve.origin.y, approve.size.height), "Approve stays under the pointer, faded");
        assert!(!drawn(cx, "conversation-card-reject-1-p1") && drawn(cx, "conversation-card-dismiss-1-p1"), "Reject becomes Dismiss");
        let dismiss = cx.debug_bounds("conversation-card-dismiss-1-p1").unwrap();
        assert_eq!(dismiss.right(), reject.right(), "Dismiss ends where Reject ended");
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer));
        click(cx, "conversation-card-approve-1-p1");
        assert!(asked(&host, cx).is_empty(), "nothing from a guest who is gone reaches the agent");
        click(cx, "conversation-card-dismiss-1-p1");
        assert_eq!(cards(&host, cx), [("q1".to_owned(), CardLook::Waiting)], "Dismiss hides the card and asks the daemon for nothing");
        assert!(asked(&host, cx).is_empty());
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "left"), guest(2, "Sam Ortiz", "allowed")]), Value::Array(waiting("withdrawn").to_vec()));
        assert_eq!(cards(&host, cx).len(), 1, "a dismissed card stays hidden when the daemon repeats it");
    }

    #[gpui::test]
    fn a_guest_who_takes_a_message_back_removes_its_card_and_a_lost_link_keeps_it_live(cx: &mut TestAppContext) {
        let (alex, sam) = (guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "allowed"));
        let (host, cx) = open(cx, "card-back", arr(vec![alex, sam.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "one"), proposal("q1", 2, "Sam Ortiz", "waiting", "two")]));
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "allowed"), sam]), arr(vec![proposal("p1", 1, "Alex Kim", "withdrawn", "one"), proposal("q1", 2, "Sam Ortiz", "waiting", "two")]));
        assert_eq!(cards(&host, cx), [("q1".to_owned(), CardLook::Waiting)], "a guest's own Withdraw is not a guest who left");
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "lost")]), arr(vec![proposal("q1", 2, "Sam Ortiz", "waiting", "two")]));
        assert_eq!(cards(&host, cx), [("q1".to_owned(), CardLook::Waiting)], "a lost link keeps the card live for the grace");
        click(cx, "conversation-card-approve-2-q1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-back q1"]);
    }
}
