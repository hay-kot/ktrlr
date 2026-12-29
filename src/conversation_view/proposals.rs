//! The messages guests propose, in the transcript's last rows. A guest sees its own and the other guests' waiting messages faded, with
//! Withdraw on its own, and what the host answered. The host sees a card for each waiting message, with the guest's whole text as
//! plain text, Approve and Reject. Both sit above the turn's activity line, inside the feed, so they never cover what scrolls under
//! them and never move the composer. The conversation never answers a proposal itself: it asks the window, which runs the
//! `share.*` op, and the daemon's news changes the rows.

use std::collections::{HashMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::senders::Sender;
use super::{ConversationView, ConversationViewEvent, bubble_segments, capped_to, gap_before, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::joined::JoinedState;
use crate::sharing::proposals::{Card, CardLook, GuestLook, GuestRow, Proposal, ProposalState, guest_rows, holding, host_cards, qualified_key, revealed_pieces, with_shell_note};
use crate::sharing::state::initials_of;
use crate::ui::{self, Button, ButtonKind, sidebar_icons, tokens};

/// A card's text is this tall at most, in design px, before it scrolls.
const CARD_TEXT_CAP: f32 = 160.0;
/// The height the card keeps for its overflow line, drawn or not, so the line's coming never moves what is below it.
const MORE_SLOT: f32 = 16.0;
/// The line a waiting card keeps for the shell note, empty or not, so the note appearing never moves the buttons.
const SHELL_SLOT: f32 = 16.0;
/// How long a card that left keeps its place while the pointer is over the cards: a click already on its way still lands on it.
const GHOST_HOLD: std::time::Duration = std::time::Duration::from_secs(1);
/// What the overflow line says: the card's box measured taller content than it shows.
const MORE_BELOW: &str = "More below, scroll to read";
/// The room of each of the card's answers. Reject and Dismiss, and Approve with or without its border when it fades, end at the same edge,
/// so a click aimed at one never lands beside the other.
const ANSWER_SLOT: f32 = 84.0;

/// What the conversation keeps of the proposals beside what the daemons hold.
#[derive(Default)]
pub(super) struct Proposals {
    /// Rows the guest hid with Edit or Dismiss, and cards the host dismissed after the guest left: the app's own state, by qualified key
    /// (the share's id and the proposal's).
    dismissed: HashSet<String>,
    /// Proposals with a call on the way, by qualified key: their buttons wait so a second click is not a second call.
    busy: HashSet<String>,
    /// The cards drawn last, which a card that leaves while the pointer is over the cards is held in place from.
    shown: Vec<Card>,
    /// Whether the pointer is over the host's cards.
    hovering: bool,
    /// The timer (`GHOST_HOLD`) of each card that left and is held in place, by qualified key. None once it ran out.
    leaving: HashMap<String, Option<Task<()>>>,
    /// Whether each card's box measured content below its edge when the card was last drawn, by qualified key. A change asks for one more
    /// frame, because the box is measured as it is drawn and the line that says so can only follow.
    measured: std::cell::RefCell<HashMap<String, bool>>,
    /// What the tail drew last, so a change remeasures the row that holds it.
    drawn: String,
    /// The captions the transcript rows drew last, by item id: a row grows by a line when its caption comes, so it is measured again.
    captions: Vec<(String, String)>,
}

#[derive(Debug)]
enum Tail {
    Guest { host: String, offline: bool, rows: Vec<GuestRow> },
    Host { cards: Vec<Card> },
}

impl ConversationView {
    /// The joined share this conversation shows, for a guest's view.
    pub(super) fn joined_share(&self) -> Option<String> {
        self.guest.as_ref()?;
        self.session.strip_prefix("joined:").map(str::to_owned)
    }

    pub(super) fn has_row(&self, id: &str) -> bool {
        daemon::with_conversation(&self.session, &self.agent, |c| c.is_some_and(|c| c.items.iter().rev().any(|item| item["id"] == id)))
    }

    /// Every proposal this view holds, with the id of the share or joined share that holds it.
    fn held_proposals(&self) -> Vec<(String, Proposal)> {
        if let Some(id) = self.joined_share() {
            let held = daemon::with_joined(|joined| joined.get(&id).map(|view| view.proposals.clone())).unwrap_or_default();
            return held.into_iter().map(|p| (id.clone(), p)).collect();
        }
        if self.guest.is_some() {
            return Vec::new();
        }
        self.live_shares()
            .into_iter()
            .flat_map(|share| {
                let owner = share.qualified_id();
                share.proposals.into_iter().map(move |p| (owner.clone(), p))
            })
            .collect()
    }

    /// The cards of every live share of this conversation, as the daemon says them.
    fn fresh_cards(&self) -> Vec<Card> {
        let cards = self.live_shares().iter().flat_map(|share| host_cards(share, &self.proposals.dismissed, |id| self.has_row(id))).collect();
        let waiting = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.view.get("shell_waiting").and_then(serde_json::Value::as_u64))).unwrap_or(0);
        with_shell_note(cards, waiting)
    }

    /// Who approved each transcript row that came from a guest's proposal, as words, by the row's id. The daemon keeps the last decided
    /// proposals of a live share; an older row has no caption.
    fn approval_captions(&self) -> Vec<(String, String)> {
        let mut captions: Vec<(String, String)> = daemon::with_shares(|shares| {
            shares
                .live_of_conversation(&self.session, &self.agent)
                .into_iter()
                .flat_map(|share| share.proposals.iter())
                .filter(|p| p.state == ProposalState::Approved)
                .filter_map(|p| Some((p.item.clone()?, p.decision_words()?)))
                .collect()
        });
        captions.sort();
        captions
    }

    /// The caption under a user row that came from an approved proposal.
    pub(super) fn approval_caption(&self, item: &str) -> Option<AnyElement> {
        let words = self.proposals.captions.iter().find(|(id, _)| id == item)?.1.clone();
        Some(approval_line(&format!("conversation-approval-{}", slug(item)), words))
    }

    /// The cards to draw: the fresh ones, with a card that left kept in place while the pointer is over the cards. While one of them can be
    /// answered no copy goes, wherever it is: a short feed closes the gap from below and a full one from above, so another card's Approve
    /// could slide under a resting pointer and send words the host never read. With none left to answer a copy goes after `GHOST_HOLD`.
    fn hosted_cards(&self) -> Vec<Card> {
        // A card the host dismissed is not held: Dismiss is the host's own answer, and nothing waits under the pointer for it.
        let held: Vec<Card> = self.proposals.shown.iter().filter(|card| !self.proposals.dismissed.contains(&card.key)).cloned().collect();
        let fresh = self.fresh_cards();
        let answerable = fresh.iter().any(|card| card.look != CardLook::Sent && !card.by_role);
        let timed_out = |key: &str| matches!(self.proposals.leaving.get(key), Some(None));
        holding(fresh, &held, self.proposals.hovering, |key| answerable || !timed_out(key))
    }

    fn tail(&self) -> Option<Tail> {
        if let Some(id) = self.joined_share() {
            let view = daemon::with_joined(|joined| joined.get(&id).cloned())?;
            let rows = guest_rows(&id, &view.proposals, view.is_over(), &self.proposals.dismissed, |row| self.has_row(row));
            return (!rows.is_empty()).then(|| Tail::Guest { host: view.host_name(), offline: view.state == JoinedState::Offline, rows });
        }
        if self.guest.is_some() {
            return None;
        }
        let cards = self.hosted_cards();
        (!cards.is_empty()).then_some(Tail::Host { cards })
    }

    /// Whether the tail draws any proposal: the feed has something to draw even when the conversation has no rows.
    pub(super) fn has_proposal_rows(&self) -> bool {
        self.tail().is_some()
    }

    /// Takes the daemons' proposals in: notes the ones that start to wait, and remeasures the feed's last row when what it draws
    /// changed. Whether it did.
    pub(super) fn sync_proposals(&mut self, cx: &mut Context<Self>) -> bool {
        let shared_moved = self.sync_shared();
        let held = self.held_proposals();
        let known: HashSet<String> = held.iter().map(|(owner, p)| p.qualified(owner)).collect();
        let waiting: HashSet<String> = held.iter().filter(|(_, p)| p.state == ProposalState::Waiting).map(|(owner, p)| p.qualified(owner)).collect();
        self.proposals.dismissed.retain(|key| known.contains(key));
        self.proposals.busy.retain(|key| waiting.contains(key));
        self.proposals.measured.borrow_mut().retain(|key, _| known.contains(key));
        self.proposals.shown = self.hosted_cards();
        if self.proposals.shown.is_empty() {
            self.proposals.hovering = false;
        }
        self.time_ghosts(cx);
        let captions = self.approval_captions();
        let captioned_moved = captions != self.proposals.captions;
        if captioned_moved {
            let was = std::mem::replace(&mut self.proposals.captions, captions);
            let moved: HashSet<&str> = was.iter().chain(&self.proposals.captions).filter(|pair| !was.contains(pair) || !self.proposals.captions.contains(pair)).map(|(id, _)| id.as_str()).collect();
            let rows: Vec<usize> = daemon::with_conversation(&self.session, &self.agent, |c| {
                c.map(|c| c.items.iter().enumerate().filter(|(_, item)| item["id"].as_str().is_some_and(|id| moved.contains(id))).map(|(ix, _)| ix).collect()).unwrap_or_default()
            });
            for ix in rows {
                self.list.remeasure_items(ix..ix + 1);
            }
        }
        let drawn = format!("{:?}", self.tail());
        if drawn == self.proposals.drawn {
            return captioned_moved || shared_moved;
        }
        self.proposals.drawn = drawn;
        let tail = self.seen_items.len();
        self.list.remeasure_items(tail..tail + 1);
        true
    }

    fn time_ghosts(&mut self, cx: &mut Context<Self>) {
        let ghosts: HashSet<String> = self.proposals.shown.iter().filter(|card| card.ghost).map(|card| card.key.clone()).collect();
        self.proposals.leaving.retain(|key, _| ghosts.contains(key));
        for key in ghosts {
            self.proposals.leaving.entry(key.clone()).or_insert_with(|| {
                Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(GHOST_HOLD).await;
                    this.update(cx, |this, cx| {
                        this.proposals.leaving.insert(key, None);
                        this.sync_proposals(cx);
                        cx.notify();
                    })
                    .ok();
                }))
            });
        }
    }

    /// The proposals' rows for the feed's last row, or none.
    pub(super) fn proposal_tail(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tail = self.tail()?;
        let hosted = matches!(tail, Tail::Host { .. });
        let mut before = daemon::with_conversation(&self.session, &self.agent, |c| c.and_then(|c| c.items.last().and_then(|item| item["kind"].as_str().map(str::to_owned))));
        let mut rows = Vec::new();
        let top = |before: &mut Option<String>| {
            let gap = gap_before(before.as_deref(), "user", false);
            *before = Some("user".to_owned());
            gap
        };
        // The sender of the row above, among the rows drawn here: a stand-in names its sender as its message will once it is a row.
        let mut above: Option<Sender> = None;
        match tail {
            Tail::Guest { host, offline, rows: guest } => {
                for row in &guest {
                    let sender = Sender::Guest { id: Some(row.guest), share: None, name: row.name.clone() };
                    let line = self.tail_line(&row.tag, &sender, above.as_ref());
                    rows.push(self.guest_row(row, line, &host, offline, top(&mut before), window, cx));
                    above = Some(sender);
                }
            }
            Tail::Host { cards } => {
                for card in &cards {
                    let sender = Sender::Guest { id: Some(card.guest), share: Some(super::senders::bare_share(&card.share).to_owned()), name: card.author.clone() };
                    let line = (card.look == CardLook::Sent).then(|| self.tail_line(&card.tag, &sender, above.as_ref())).flatten();
                    rows.push(self.host_card(card, line, top(&mut before), window, cx));
                    if card.look == CardLook::Sent {
                        above = Some(sender);
                    }
                }
            }
        }
        Some(
            div()
                .id("conversation-proposals")
                .debug_selector(|| "conversation-proposals".into())
                .flex()
                .flex_col()
                .when(hosted, |d| {
                    d.on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if std::mem::replace(&mut this.proposals.hovering, *hovered) != *hovered {
                            this.sync_proposals(cx);
                            cx.notify();
                        }
                    }))
                })
                .children(rows)
                .into_any_element(),
        )
    }

    /// The bubble of the person's own messages, which a sent proposal turns into where it stands.
    fn proposal_bubble(&self, key: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let segments = bubble_segments(text);
        if segments.is_empty() {
            return div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(text.to_owned()).into_any_element();
        }
        self.bubble(&format!("proposal-{}", slug(key)), segments, window, cx).into_any_element()
    }

    /// Another guest's waiting words: plain text through the host's reveal pass, never Markdown, so a link or a hidden character in
    /// them is read as written.
    fn plain_proposal(&self, slug: &str, text: &str) -> AnyElement {
        let selector = format!("conversation-proposal-text-{slug}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .max_w(relative(0.8))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .child(marked_text(text))
            .into_any_element()
    }

    /// A guest's row, under `line`, the name line of its author (`tail_line`).
    #[allow(clippy::too_many_arguments)]
    fn guest_row(&self, row: &GuestRow, line: Option<AnyElement>, host: &str, offline: bool, top: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let slug = slug(&row.tag);
        let sent = row.look == GuestLook::Sent;
        let selector = format!("conversation-proposal-{slug}");
        let bubble = if row.mine || sent { self.proposal_bubble(&row.tag, &row.text, window, cx) } else { self.plain_proposal(&slug, &row.text) };
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .px(self.lane_padding())
            .pt(z(top))
            .flex()
            .flex_col()
            .gap(z(space::STACK))
            .child(div().w_full().flex().flex_col().items_end().gap(z(space::STACK)).when(!sent, |d| d.opacity(tokens::fade::INACTIVE)).children(line).child(bubble))
            .children(self.guest_caption(row, host, offline, &slug, cx))
            .into_any_element()
    }

    /// The line under a guest's row: where it stands and what the guest can do about it. Every look keeps the same height.
    fn guest_caption(&self, row: &GuestRow, host: &str, offline: bool, slug: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let busy = self.proposals.busy.contains(&row.key);
        let words = row.look.words(host)?;
        let buttons: Vec<AnyElement> = match row.look {
            GuestLook::Sent | GuestLook::NotSent | GuestLook::NotDelivered => Vec::new(),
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
    /// The host's card, or the stand-in of an approved one under `line`, the name line of its author (`tail_line`).
    fn host_card(&self, card: &Card, line: Option<AnyElement>, top: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let slug = slug(&card.tag);
        if card.look == CardLook::Sent {
            let selector = format!("conversation-proposal-{slug}");
            let bubble = self.proposal_bubble(&card.tag, &card.text, window, cx);
            return div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .px(self.lane_padding())
                .pt(z(top))
                .child(div().w_full().flex().flex_col().items_end().gap(z(space::STACK)).children(line).child(bubble).children(match &card.not_sent {
                    Some(why) => {
                        Some(not_delivered_line(&format!("conversation-card-not-delivered-{slug}"), not_delivered_words(self.joined_share().is_some(), &crate::programs::name(&self.agent), why)))
                    }
                    None => card.decided.clone().map(|words| approval_line(&format!("conversation-card-approval-{slug}"), words)),
                }))
                .into_any_element();
        }
        let gone = card.look == CardLook::Gone;
        let faded = gone || card.ghost;
        let busy = self.proposals.busy.contains(&card.key) || card.ghost || card.by_role;
        let title = card.title();
        let header = div()
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .child(crate::ui::guest_avatar::guest_avatar(initials_of(&card.author), Some(card.guest), ("conversation-card-tile", usize::from(card.guest))))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("foreground")).font_weight(FontWeight::MEDIUM).child(title))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(ui::time::clock_ms(card.at as i64)));
        // Plain text, never Markdown or a bubble: the host reads exactly what the agent would get, and a control or invisible
        // character shows as its code point.
        let shown = marked_text(&card.text);
        let scroll_key = format!("proposal-{slug}");
        let scroll = self.scroll(&scroll_key);
        let text = capped_to(CARD_TEXT_CAP, &scroll_key, &scroll, div().text_size(z(tokens::text::FIELD)).text_color(c("foreground")).child(shown));
        // What the box measured on its last draw, not an estimate from the text: a narrow pane or wide characters wrap to more lines.
        let overflows = scroll.max_offset().y > px(0.0);
        if self.proposals.measured.borrow_mut().insert(card.key.clone(), overflows) != Some(overflows) {
            window.request_animation_frame();
        }
        let more = div().h(z(MORE_SLOT)).flex_none().when(overflows, |d| {
            let selector = format!("conversation-card-more-{slug}");
            d.child(div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(MORE_BELOW))
        });
        let notes = card.notes.iter().enumerate().map(|(n, note)| {
            let selector = format!("conversation-card-note-{slug}-{n}");
            div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("warning")).child(note.clone())
        });
        let slot_words = match (card.declined.as_deref(), card.shell.as_deref()) {
            (Some(why), Some(shell)) => Some(format!("Waits for you: {why} {shell}")),
            (Some(why), None) => Some(format!("Waits for you: {why}")),
            (None, shell) => shell.map(str::to_owned),
        };
        let shell_slot = div().h(z(SHELL_SLOT)).flex_none().truncate().when_some(slot_words, |d, note| {
            let selector = format!("conversation-card-shell-{slug}");
            d.child(div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("warning")).child(note))
        });
        let (share_id, proposal) = (card.share.clone(), card.id.clone());
        let digest = card.digest.clone();
        let (reject_share, reject_proposal, reject_key, reject_digest) = (share_id.clone(), proposal.clone(), card.key.clone(), digest.clone());
        let dismiss_key = card.key.clone();
        let second = if gone {
            Button::new(SharedString::from(format!("conversation-card-dismiss-{slug}")), "Dismiss", ButtonKind::Secondary)
                .compact()
                .tab_stop()
                .disabled(card.ghost)
                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_proposal(&dismiss_key, cx)))
        } else {
            Button::new(SharedString::from(format!("conversation-card-reject-{slug}")), "Reject", ButtonKind::Secondary)
                .compact()
                .tab_stop()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.answer_proposal(&reject_share, &reject_key, &reject_proposal, reject_digest.clone(), false, window, cx)))
        };
        let approve_key = card.key.clone();
        let approve_tip = if gone {
            format!("{} left, so this can't be sent", card.author)
        } else if card.by_role {
            format!("Sent for {} as Editor, no answer needed", card.author)
        } else {
            format!("Send this to {}", crate::programs::name(&self.agent))
        };
        let approve = Button::new(SharedString::from(format!("conversation-card-approve-{slug}")), "Approve", ButtonKind::Primary)
            .compact()
            .tab_stop()
            .disabled(busy || gone)
            .tip(approve_tip)
            .on_click(cx.listener(move |this, _, window, cx| this.answer_proposal(&share_id, &approve_key, &proposal, digest.clone(), true, window, cx)));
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
                    .when(faded, |d| d.opacity(tokens::fade::INACTIVE))
                    .child(header)
                    .child(text)
                    .child(more)
                    .children(notes)
                    .child(shell_slot)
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

    /// `digest` is the one of the text the card drew, so the answer is for the text the host read.
    fn answer_proposal(&mut self, share: &str, key: &str, id: &str, digest: Option<String>, approve: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.proposals.busy.insert(key.to_owned()) {
            // The button the answer came from is disabled while the call runs, and a disabled button is no focus target: the focus
            // would fall to the window and the keyboard would lose its place.
            let composer = self.composer.read(cx).focus_handle(cx);
            window.focus(&composer, cx);
            cx.emit(ConversationViewEvent::AnswerProposal { share: share.to_owned(), proposal: id.to_owned(), digest, approve });
            cx.notify();
        }
    }

    /// The call for proposal `id` of share `owner` (a share's or a joined share's qualified id) failed: that card's buttons work again, and
    /// no other card's.
    pub fn proposal_call_failed(&mut self, owner: &str, id: &str, cx: &mut Context<Self>) {
        self.proposals.busy.remove(&qualified_key(owner, id));
        cx.notify();
    }

    /// Hides a row or card. Only the app forgets it: the daemon keeps the proposal until it trims its old ones.
    fn dismiss_proposal(&mut self, key: &str, cx: &mut Context<Self>) {
        self.proposals.dismissed.insert(key.to_owned());
        self.sync_proposals(cx);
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
    pub(crate) fn ghost_cards(&self) -> Vec<String> {
        match self.tail() {
            Some(Tail::Host { cards }) => cards.into_iter().filter(|card| card.ghost).map(|card| card.id).collect(),
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn proposal_cards(&self) -> Vec<(String, CardLook)> {
        match self.tail() {
            Some(Tail::Host { cards }) => cards.into_iter().map(|card| (card.id, card.look)).collect(),
            _ => Vec::new(),
        }
    }
}

/// The words under an approved message: who approved it. Metadata beside the message, never part of what was sent.
fn approval_line(selector: &str, words: String) -> AnyElement {
    let selector = selector.to_owned();
    div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(words).into_any_element()
}

/// What the line under an approved message that did not reach the agent says. A guest gets only the daemon's fixed marker (the host's own
/// reason can name its computer), so the guest's line is one sentence that ignores it; the host reads the reason.
fn not_delivered_words(guest: bool, agent: &str, why: &str) -> String {
    if guest { format!("Not delivered: {agent} did not get this message.") } else { format!("Not delivered to {agent}: {why}") }
}

/// The line that says an approved message did not reach the agent, in the colour of a failure.
fn not_delivered_line(selector: &str, words: String) -> AnyElement {
    let selector = selector.to_owned();
    div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(words).into_any_element()
}

/// A proposal's words with the card's own markings (a hidden character written as its code point, a count of blank lines) in the accent
/// colour, so the guest's own typed `\u{200B}` does not look like a real one.
pub(crate) fn marked_text(text: &str) -> StyledText {
    let mut whole = String::new();
    let mut marks = Vec::new();
    for piece in revealed_pieces(text) {
        let start = whole.len();
        whole.push_str(&piece.text);
        if piece.shown {
            marks.push((start..whole.len(), HighlightStyle { color: Some(c("accent_text")), ..HighlightStyle::default() }));
        }
    }
    StyledText::new(whole).with_highlights(marks)
}

/// A key as a selector or id part: no colon.
pub(super) fn slug(key: &str) -> String {
    key.replace(':', "-")
}

#[cfg(test)]
mod tests {
    use super::CardLook;
    use super::GHOST_HOLD;
    use crate::conversation_view::{ConversationView, ConversationViewEvent};
    use crate::settings::z;
    use gpui::Focusable as _;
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
        json!([{ "id": id, "guest": 1, "author_name": "Alex Kim", "text": text, "at": 1, "state": "approved", "item": "u2", "decided_by": { "kind": "person", "name": "Hayden" }, "decided_at": 2 }])
    }

    fn second_share(guests: Value, proposals: Value) -> Value {
        let mut raw = share("card-multi", guests, proposals);
        raw["id"] = json!("sh-card-multi2");
        raw["created_at"] = json!(2);
        raw
    }

    fn queued_proposal(id: &str, text: &str) -> Value {
        json!({ "id": id, "guest": 1, "author_name": "Alex Kim", "text": text, "at": 1, "state": "approved" })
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
                if let ConversationViewEvent::AnswerProposal { share, proposal, digest, approve } = event {
                    let digest = digest.as_ref().map(|d| format!(" {d}")).unwrap_or_default();
                    this.asked.push(format!("{} {share} {proposal}{digest}", if *approve { "approve" } else { "reject" }));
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
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.proposal_call_failed("local/sh-other", "p1", cx)));
        click(cx, "conversation-card-reject-1-p1");
        assert_eq!(asked(&host, cx).len(), 1, "a failure of another share's p1 does not free this card");
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.proposal_call_failed("local/sh-card-ask", "p1", cx)));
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
        let mut rows = items(&[("u1", "user", "Fix the QC checkout"), ("a1", "assistant", "Mapped QC to CA-QC."), ("u2", "user", text)]);
        rows[2]["from"] = json!({"guest": 1, "name": "Alex Kim"});
        hold_items("card-ok", rows);
        follow(&host, cx);
        assert!(!drawn(cx, "conversation-proposal-1-p1"), "the real row has arrived, so the stand-in goes");
        let real = cx.debug_bounds("conversation-bubble-u2").expect("the real row is drawn");
        assert!(drawn(cx, "conversation-sender-u2"), "it names its sender as the stand-in did");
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
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "left"), sam]), Value::Array(waiting("dropped").to_vec()));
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
        news(&host, cx, arr(vec![guest(1, "Alex Kim", "left"), guest(2, "Sam Ortiz", "allowed")]), Value::Array(waiting("dropped").to_vec()));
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

    fn pointer_to(cx: &mut VisualTestContext, selector: &'static str, inset: (f32, f32)) {
        draw(cx);
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_mouse_move(bounds.origin + gpui::point(z(inset.0), z(inset.1)), None::<gpui::MouseButton>, Modifiers::none());
        draw(cx);
    }

    #[gpui::test]
    fn a_card_that_leaves_under_the_pointer_holds_its_place_inert_and_the_slot_collapses_when_the_pointer_leaves(cx: &mut TestAppContext) {
        let (alex, sam) = (guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "allowed"));
        let both = |first: &str| arr(vec![proposal("p1", 1, "Alex Kim", first, "one"), proposal("q1", 2, "Sam Ortiz", "waiting", "two")]);
        let (host, cx) = open(cx, "card-hold", arr(vec![alex.clone(), sam.clone()]), both("waiting"));
        let (above, below) = (cx.debug_bounds("conversation-card-1-p1").unwrap(), cx.debug_bounds("conversation-card-2-q1").unwrap());
        pointer_to(cx, "conversation-card-2-q1", (8.0, 8.0));
        news(&host, cx, arr(vec![alex.clone(), sam.clone()]), both("withdrawn"));
        assert_eq!(cx.debug_bounds("conversation-card-2-q1"), Some(below), "a removal above the hovered card does not move it");
        assert_eq!(cx.debug_bounds("conversation-card-1-p1"), Some(above), "the card that left keeps its slot");
        assert_eq!(cx.read(|cx| host.read(cx).view.read(cx).ghost_cards()), ["p1"]);
        click(cx, "conversation-card-approve-1-p1");
        click(cx, "conversation-card-reject-1-p1");
        assert!(asked(&host, cx).is_empty(), "the copy is inert");
        let composer = cx.debug_bounds("conversation-composer-area").unwrap();
        cx.simulate_mouse_move(composer.center(), None::<gpui::MouseButton>, Modifiers::none());
        draw(cx);
        assert!(!drawn(cx, "conversation-card-1-p1"), "the slot collapses once the pointer leaves");
        assert!(cx.debug_bounds("conversation-card-2-q1").unwrap().origin.y < below.origin.y, "and the card below moves up");
        assert!(cx.read(|cx| host.read(cx).view.read(cx).ghost_cards()).is_empty());
    }

    fn ghosts(host: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<String> {
        draw(cx);
        cx.read(|cx| host.read(cx).view.read(cx).ghost_cards())
    }

    #[gpui::test]
    fn an_approved_card_under_a_resting_pointer_goes_once_its_message_landed(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-rest", arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "one")]));
        // Near its lower edge: the row that lands pushes the card down, and the pointer has to stay on it.
        let card = cx.debug_bounds("conversation-card-1-p1").unwrap();
        cx.simulate_mouse_move(card.bottom_left() + gpui::point(z(20.0), z(-4.0)), None::<gpui::MouseButton>, Modifiers::none());
        news(&host, cx, arr(vec![alex]), approved("p1", "one"));
        hold_items("card-rest", items(&[("u1", "user", "Fix the QC checkout"), ("a1", "assistant", "Mapped QC to CA-QC."), ("u2", "user", "one")]));
        follow(&host, cx);
        assert_eq!(ghosts(&host, cx), ["p1"], "a click on its way still meets the card it was aimed at");
        cx.executor().advance_clock(GHOST_HOLD);
        assert!(ghosts(&host, cx).is_empty(), "the pointer never moved");
        assert!(!drawn(cx, "conversation-card-1-p1") && drawn(cx, "conversation-bubble-u2"));
    }

    #[gpui::test]
    fn a_copy_that_goes_before_its_message_landed_leaves_the_message_in_its_place(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let mut two = proposal("p2", 1, "Alex Kim", "waiting", "two");
        two["by_role"] = json!(true);
        let (host, cx) = open(cx, "card-queued", arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "one"), two.clone()]));
        pointer_to(cx, "conversation-card-1-p2", (8.0, 8.0));
        news(&host, cx, arr(vec![alex]), arr(vec![queued_proposal("p1", "one"), two]));
        assert_eq!(ghosts(&host, cx), ["p1"]);
        cx.executor().advance_clock(GHOST_HOLD);
        draw(cx);
        assert_eq!(cards(&host, cx), [("p1".to_owned(), CardLook::Sent), ("p2".to_owned(), CardLook::Waiting)]);
    }

    #[gpui::test]
    fn a_copy_does_not_stay_for_a_card_whose_buttons_are_off(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let mut editors = proposal("p2", 1, "Alex Kim", "waiting", "two");
        editors["by_role"] = json!(true);
        let states = |p1: &str| arr(vec![proposal("p1", 1, "Alex Kim", p1, "one"), editors.clone()]);
        let (host, cx) = open(cx, "card-role-rest", arr(vec![alex.clone()]), states("waiting"));
        pointer_to(cx, "conversation-card-1-p1", (8.0, 8.0));
        news(&host, cx, arr(vec![alex]), states("withdrawn"));
        assert_eq!(ghosts(&host, cx), ["p1"]);
        cx.executor().advance_clock(GHOST_HOLD);
        assert!(ghosts(&host, cx).is_empty());
    }

    #[gpui::test]
    fn no_card_slides_under_a_pointer_that_rests_on_the_cards_while_one_can_be_answered(cx: &mut TestAppContext) {
        let (alex, sam) = (guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "allowed"));
        let guests = || arr(vec![alex.clone(), sam.clone()]);
        let without = |left: Option<usize>| {
            let state = |ix| if left == Some(ix) { "withdrawn" } else { "waiting" };
            arr(vec![proposal("p1", 1, "Alex Kim", state(0), "one"), proposal("p2", 1, "Alex Kim", state(1), "two"), proposal("q1", 2, "Sam Ortiz", state(2), "three")])
        };
        let selectors = ["conversation-card-1-p1", "conversation-card-1-p2", "conversation-card-2-q1"];
        let (host, cx) = open(cx, "card-slide", guests(), without(None));
        let mut slid = Vec::new();
        for full in [false, true] {
            if full {
                let rows: Vec<Value> = (0..40).map(|ix| json!({ "id": format!("r{ix}"), "kind": "user", "text": format!("message {ix}") })).collect();
                hold_items("card-slide", Value::Array(rows));
                follow(&host, cx);
            }
            for on in 0..3 {
                for left in 0..3 {
                    let composer = cx.debug_bounds("conversation-composer-area").unwrap();
                    cx.simulate_mouse_move(composer.center(), None::<gpui::MouseButton>, Modifiers::none());
                    news(&host, cx, guests(), without(None));
                    pointer_to(cx, selectors[on], (20.0, 20.0));
                    let before = selectors.map(|selector| cx.debug_bounds(selector));
                    assert!(before.iter().all(Option::is_some), "full: {full}, all three are drawn");
                    news(&host, cx, guests(), without(Some(left)));
                    cx.executor().advance_clock(GHOST_HOLD);
                    draw(cx);
                    draw(cx);
                    if selectors.map(|selector| cx.debug_bounds(selector)) != before {
                        slid.push((full, on, left, cx.debug_bounds(selectors[on]).map(|now| now.origin.y - before[on].unwrap().origin.y)));
                    }
                }
            }
        }
        assert!(slid.is_empty(), "(full feed, pointer on, card that left, how far the pointed card moved): {slid:?}");
    }

    #[gpui::test]
    fn copies_stay_while_a_card_can_be_answered_and_go_with_the_pointer_or_the_last_such_card(cx: &mut TestAppContext) {
        let (alex, sam) = (guest(1, "Alex Kim", "allowed"), guest(2, "Sam Ortiz", "allowed"));
        let guests = || arr(vec![alex.clone(), sam.clone()]);
        let states = |p1: &str, q1: &str| arr(vec![proposal("p1", 1, "Alex Kim", p1, "one"), proposal("q1", 2, "Sam Ortiz", q1, "two")]);
        let (host, cx) = open(cx, "card-own", guests(), states("waiting", "waiting"));
        pointer_to(cx, "conversation-card-2-q1", (8.0, 8.0));
        news(&host, cx, guests(), states("withdrawn", "waiting"));
        cx.executor().advance_clock(GHOST_HOLD);
        assert_eq!(ghosts(&host, cx), ["p1"], "Sam's card would move under the pointer");
        let composer = cx.debug_bounds("conversation-composer-area").unwrap();
        cx.simulate_mouse_move(composer.center(), None::<gpui::MouseButton>, Modifiers::none());
        assert!(ghosts(&host, cx).is_empty(), "the pointer left");

        pointer_to(cx, "conversation-card-2-q1", (8.0, 8.0));
        news(&host, cx, guests(), states("waiting", "waiting"));
        news(&host, cx, guests(), states("withdrawn", "waiting"));
        cx.executor().advance_clock(GHOST_HOLD);
        assert_eq!(ghosts(&host, cx).len(), 1);
        news(&host, cx, guests(), states("waiting", "waiting"));
        news(&host, cx, guests(), states("withdrawn", "withdrawn"));
        assert_eq!(ghosts(&host, cx).len(), 2, "a card that came back has its whole time when it leaves again");
        cx.executor().advance_clock(GHOST_HOLD);
        assert!(ghosts(&host, cx).is_empty(), "nothing is left to answer");
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            draw(cx);
        }
    }

    fn with_digest(mut proposal: Value, digest: &str) -> Value {
        proposal["digest"] = json!(digest);
        proposal
    }

    #[gpui::test]
    fn a_text_taller_than_its_box_says_so_once_measured_and_its_slot_is_kept_either_way(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let hundred = (0..100).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let (_host, cx) = open(cx, "card-tall", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "one\ntwo"), proposal("p2", 1, "Alex Kim", "waiting", &hundred)]));
        let first = cx.debug_bounds("conversation-card-1-p2").unwrap().size.height;
        settle(cx);
        assert!(!drawn(cx, "conversation-card-more-1-p1"), "a short text says nothing");
        assert!(drawn(cx, "conversation-card-more-1-p2"), "a tall one says there is more below");
        assert_eq!(cx.debug_bounds("conversation-card-1-p2").unwrap().size.height, first, "the line's slot is kept, so the card does not grow when the line comes");
    }

    #[gpui::test]
    fn wide_characters_and_a_narrow_pane_that_hide_lines_below_the_fold_still_get_the_marker(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let cjk = "漢字かな".repeat(300);
        let six = (0..6).map(|_| "word ".repeat(8)).collect::<Vec<_>>().join("\n");
        let (_host, cx) = open(cx, "card-wide", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", &cjk), proposal("p2", 1, "Alex Kim", "waiting", &six)]));
        settle(cx);
        assert!(drawn(cx, "conversation-card-more-1-p1"), "1200 CJK characters on one line overflow the box");
        assert!(!drawn(cx, "conversation-card-more-1-p2"), "six short lines fit a wide pane");
        cx.simulate_resize(gpui::size(gpui::px(300.0), gpui::px(700.0)));
        settle(cx);
        assert!(drawn(cx, "conversation-card-more-1-p2"), "the same six lines wrap in a narrow pane and now lie partly below the box");
    }

    #[gpui::test]
    fn an_answer_sends_the_digest_of_the_text_the_card_drew_and_a_reused_id_with_new_text_sends_only_the_new_one(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-dig", arr(vec![alex.clone()]), arr(vec![with_digest(proposal("p1", 1, "Alex Kim", "waiting", "first text"), "d-first")]));
        click(cx, "conversation-card-approve-1-p1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-dig p1 d-first"]);
        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.proposal_call_failed("local/sh-card-dig", "p1", cx)));
        news(&host, cx, arr(vec![alex]), arr(vec![with_digest(proposal("p1", 1, "Alex Kim", "waiting", "second text"), "d-second")]));
        click(cx, "conversation-card-reject-1-p1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-dig p1 d-first", "reject local/sh-card-dig p1 d-second"], "the card sends what it shows now, never the old digest");
    }

    #[gpui::test]
    fn a_card_never_hides_where_its_text_starts(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let pushed = format!("{}\u{3164}\u{2800}rm -rf", "\n".repeat(40));
        let (_host, cx) = open(cx, "card-blank", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", &pushed)]));
        let (card, text) = (cx.debug_bounds("conversation-card-1-p1").unwrap(), cx.debug_bounds("conversation-cap-proposal-1-p1").unwrap());
        assert!(text.size.height <= z(160.0) && text.origin.y >= card.origin.y && text.bottom() <= card.bottom(), "the words sit inside the card, not below the fold");
        assert_eq!(crate::sharing::proposals::revealed(&pushed), "[40 blank lines]\n\\u{3164}\\u{2800}rm -rf");
    }

    #[gpui::test]
    fn the_cards_of_every_live_share_of_a_conversation_show_and_each_answers_for_its_own_share(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-multi", arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "first share")]));
        crate::daemon::apply_share_for_test(second_share(arr(vec![alex]), arr(vec![proposal("r1", 1, "Alex Kim", "waiting", "second share")])));
        follow(&host, cx);
        assert_eq!(cards(&host, cx), [("p1".to_owned(), CardLook::Waiting), ("r1".to_owned(), CardLook::Waiting)], "the older share's card first, the newer's after it");
        click(cx, "conversation-card-approve-1-r1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-multi2 r1"]);
    }

    #[gpui::test]
    fn a_sent_stand_in_goes_with_its_proposal_and_with_its_share_when_its_row_never_comes(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-stand", arr(vec![alex.clone()]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "queued")]));
        let queued = arr(vec![queued_proposal("p1", "queued")]);
        news(&host, cx, arr(vec![alex.clone()]), queued.clone());
        assert_eq!(cards(&host, cx), [("p1".to_owned(), CardLook::Sent)], "no row id yet: the stand-in stays");
        news(&host, cx, arr(vec![alex.clone()]), arr(vec![]));
        assert!(cards(&host, cx).is_empty(), "the proposal left the share, so its stand-in goes");
        news(&host, cx, arr(vec![alex.clone()]), queued.clone());
        assert_eq!(cards(&host, cx).len(), 1);
        let mut ended = share("card-stand", arr(vec![alex]), queued);
        ended["state"] = json!("ended");
        crate::daemon::apply_share_for_test(ended);
        follow(&host, cx);
        assert!(cards(&host, cx).is_empty(), "the share ended, so the stand-in does not stay for ever");
    }

    #[gpui::test]
    fn a_card_button_that_turns_busy_after_an_answer_hands_the_focus_to_the_composer(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-focus", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "one")]));
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.read(cx).focus_handle(cx));
        click(cx, "conversation-card-reject-1-p1");
        assert_eq!(asked(&host, cx), ["reject local/sh-card-focus p1"]);
        assert!(cx.update(|window, _| composer.is_focused(window)), "the button went busy, so the keyboard stays in the conversation");
    }

    #[gpui::test]
    fn the_cards_buttons_are_tab_stops_and_enter_in_the_composer_never_presses_them(cx: &mut TestAppContext) {
        let alex = guest(1, "Alex Kim", "allowed");
        let (host, cx) = open(cx, "card-tab", arr(vec![alex]), arr(vec![proposal("p1", 1, "Alex Kim", "waiting", "Also check the invoice export")]));
        let composer = cx.read(|cx| host.read(cx).view.read(cx).composer.read(cx).focus_handle(cx));
        cx.update(|window, cx| composer.focus(window, cx));
        crate::ui::switch::tests::press(cx, "enter");
        assert!(asked(&host, cx).is_empty(), "Enter in the composer is the composer's, never a card's Approve");

        cx.update(|window, cx| composer.focus(window, cx));
        cx.update(|window, cx| window.focus_prev(cx));
        crate::ui::switch::tests::press(cx, "enter");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-tab p1"], "the stop before the composer is Approve, and Enter presses it");

        host.update(cx, |host, cx| host.view.update(cx, |view, cx| view.proposal_call_failed("local/sh-card-tab", "p1", cx)));
        draw(cx);
        cx.update(|window, cx| composer.focus(window, cx));
        cx.update(|window, cx| {
            window.focus_prev(cx);
            window.focus_prev(cx);
        });
        crate::ui::switch::tests::press(cx, "enter");
        assert_eq!(asked(&host, cx).last().map(String::as_str), Some("reject local/sh-card-tab p1"), "one more stop back is Reject");
    }

    fn with(mut proposal: Value, extra: Value) -> Value {
        proposal.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        proposal
    }

    #[gpui::test]
    fn a_message_the_daemon_sends_for_an_editor_keeps_its_card_where_it_was_with_both_answers_faded_and_a_declined_one_says_why(cx: &mut TestAppContext) {
        let sam = guest(1, "Sam Ortiz", "allowed");
        let plain = proposal("p1", 1, "Sam Ortiz", "waiting", "Print the rates");
        let (host, cx) = open(cx, "card-role", arr(vec![sam.clone()]), arr(vec![plain.clone()]));
        let (card, approve, reject, composer) = (
            cx.debug_bounds("conversation-card-1-p1").unwrap(),
            cx.debug_bounds("conversation-card-approve-1-p1").unwrap(),
            cx.debug_bounds("conversation-card-reject-1-p1").unwrap(),
            cx.debug_bounds("conversation-composer-area").unwrap(),
        );
        assert!(!drawn(cx, "conversation-card-shell-1-p1"), "an ordinary card has no line there");

        news(&host, cx, arr(vec![sam.clone()]), arr(vec![with(plain.clone(), json!({ "by_role": true }))]));
        assert_eq!(cx.debug_bounds("conversation-card-1-p1"), Some(card), "the card keeps its size");
        let faded = cx.debug_bounds("conversation-card-approve-1-p1").unwrap();
        assert_eq!((faded.right(), faded.origin.y, faded.size.height), (approve.right(), approve.origin.y, approve.size.height), "Approve stays under the pointer, faded");
        assert_eq!(cx.debug_bounds("conversation-card-reject-1-p1"), Some(reject), "and Reject where it was");
        assert_eq!(cx.debug_bounds("conversation-composer-area"), Some(composer));
        let title = host.read_with(cx, |host, cx| host.view.read(cx).hosted_cards().first().map(|card| card.title()));
        assert_eq!(title.as_deref(), Some("Sending for Sam Ortiz as Editor"));
        click(cx, "conversation-card-approve-1-p1");
        click(cx, "conversation-card-reject-1-p1");
        assert!(asked(&host, cx).is_empty(), "the daemon is sending it: neither answer works");

        let why = "the agent was busy";
        news(&host, cx, arr(vec![sam]), arr(vec![with(plain, json!({ "by_role": false, "declined": why }))]));
        assert_eq!(cx.debug_bounds("conversation-card-1-p1"), Some(card), "a card that waits after all keeps its size too");
        assert!(drawn(cx, "conversation-card-shell-1-p1"), "the reason sits in the line the card always keeps");
        let line = host.read_with(cx, |host, cx| host.view.read(cx).hosted_cards().first().map(|card| (card.title(), card.declined.clone())));
        assert_eq!(line, Some(("Sam Ortiz wants to send".to_owned(), Some(why.to_owned()))), "it is an ordinary card with the reason");
        click(cx, "conversation-card-approve-1-p1");
        assert_eq!(asked(&host, cx), ["approve local/sh-card-role p1"], "and Approve works");
    }

    #[test]
    fn the_guests_not_delivered_line_is_one_sentence_and_the_hosts_keeps_its_reason() {
        use super::not_delivered_words;
        assert_eq!(not_delivered_words(true, "Codex", "The agent did not get it"), "Not delivered: Codex did not get this message.");
        assert_eq!(not_delivered_words(false, "Codex", "codex is not running"), "Not delivered to Codex: codex is not running");
    }

    #[gpui::test]
    fn a_role_approved_row_gets_the_quiet_line_and_one_that_did_not_reach_the_agent_says_so_in_place_of_it(cx: &mut TestAppContext) {
        let sam = guest(1, "Sam Ortiz", "allowed");
        let by_role = json!({ "kind": "role", "name": "Editor Sam Ortiz" });
        let sent = |extra: Value| with(proposal("p1", 1, "Sam Ortiz", "approved", "Print the rates"), with(json!({ "by_role": true, "decided_by": by_role }), extra));
        let (host, cx) = open(cx, "card-role-sent", arr(vec![sam.clone()]), arr(vec![sent(json!({ "item": "u2" }))]));
        let captions = host.read_with(cx, |host, cx| host.view.read(cx).approval_captions());
        assert_eq!(captions, [("u2".to_owned(), "Sent without your approval".to_owned())], "the host's transcript row says it went without Approve");

        news(&host, cx, arr(vec![sam.clone()]), arr(vec![sent(json!({}))]));
        assert!(drawn(cx, "conversation-card-approval-1-p1") && !drawn(cx, "conversation-card-not-delivered-1-p1"), "a stand-in not in the transcript yet says the same");
        let stand_in = cx.debug_bounds("conversation-proposal-1-p1").unwrap();

        news(&host, cx, arr(vec![sam]), arr(vec![sent(json!({ "not_sent": "codex is not running" }))]));
        assert!(drawn(cx, "conversation-card-not-delivered-1-p1") && !drawn(cx, "conversation-card-approval-1-p1"), "it does not claim it was sent");
        assert_eq!(cx.debug_bounds("conversation-proposal-1-p1"), Some(stand_in), "and the row keeps its size");
    }
}
