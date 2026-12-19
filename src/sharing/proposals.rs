//! Messages guests propose, as the host's card and the guest's row show them. The daemons hold the proposals and decide who may send
//! what: this file only turns what they report into rows, so the screens never hold a rule of their own.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use super::state::{Share, shown_name};

/// The most proposals one guest may have waiting at once; the daemon refuses a fourth.
pub const MAX_WAITING: usize = 3;

/// The longest proposed message, in bytes of UTF-8; the daemon refuses more.
pub const MAX_BYTES: usize = 8 * 1024;

/// What the composer says about a message over `MAX_BYTES`.
pub const TOO_LONG: &str = "That message is too long to suggest. The limit is 8 KiB.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Waiting,
    Approved,
    Rejected,
    Withdrawn,
    Dropped,
    #[serde(other)]
    #[default]
    Unknown,
}

/// Who answered a proposal.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Decider {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
}

/// One proposal, in the host's shape (`ShareView.proposals`: `guest`) or the guest's (`JoinedView.proposals`: `author`, `mine`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Proposal {
    pub id: String,
    #[serde(default, alias = "author")]
    pub guest: u8,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub state: ProposalState,
    #[serde(default)]
    pub mine: bool,
    #[serde(default)]
    pub decided_by: Option<Decider>,
    #[serde(default)]
    pub decided_at: Option<u64>,
}

impl Proposal {
    /// A guest's own name for a proposal is unique only among that guest's, so the screens key it with the guest.
    pub fn key(&self) -> String {
        format!("{}:{}", self.guest, self.id)
    }

    pub fn author(&self) -> String {
        shown_name(&self.author_name)
    }
}

/// How many of the guest's own proposals wait.
pub fn own_waiting(proposals: &[Proposal]) -> usize {
    proposals.iter().filter(|p| p.mine && p.state == ProposalState::Waiting).count()
}

/// The words on the send button while the guest has `MAX_WAITING` waiting.
pub fn waiting_limit_tip(host: &str) -> String {
    format!("Three messages are waiting for {host}")
}

/// A text as the host must read it: exactly what the agent will get. A control or invisible character (a zero-width space, a bidi
/// override) would hide or reorder words, so each one shows as its code point.
pub fn revealed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' || c == '\t' || !(c.is_control() || super::state::is_invisible(c)) {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:04X}}}", c as u32));
        }
    }
    out
}

/// A transcript row's text and a proposal's, compared the way an approved message comes back: the daemon puts a zero-width space in
/// front of a leading `/` or `!`, and a row is trimmed.
fn same_words(row: &str, proposed: &str) -> bool {
    let plain = |text: &str| text.trim_start_matches('\u{200B}').trim().to_owned();
    plain(row) == plain(proposed)
}

/// How many of the person's own rows in a conversation say `text`.
pub fn user_rows_with(items: &[Value], text: &str) -> usize {
    items.iter().filter(|item| item["kind"] == "user" && item["text"].as_str().is_some_and(|row| same_words(row, text))).count()
}

/// Which approved proposals have their real row yet. A message that waited turns into an ordinary row of the transcript once its
/// approval sends it; until the row arrives the proposal stays where it was, drawn as that row, so nothing flashes or jumps. The
/// count of rows with the same words when the proposal was first seen waiting is the mark: one more means the row came.
#[derive(Debug, Default)]
pub struct Handoffs {
    seen_waiting: HashMap<String, usize>,
}

impl Handoffs {
    /// Notes each proposal that waits and was not seen before, and forgets those the daemon no longer lists.
    pub fn observe(&mut self, proposals: &[Proposal], rows_with: impl Fn(&str) -> usize) {
        for proposal in proposals.iter().filter(|p| p.state == ProposalState::Waiting) {
            self.seen_waiting.entry(proposal.key()).or_insert_with(|| rows_with(&proposal.text));
        }
        self.seen_waiting.retain(|key, _| proposals.iter().any(|p| p.key() == *key));
    }

    /// Whether the transcript has the row of an approved proposal. One that was never seen waiting counts as arrived: there is nothing
    /// to hand off from.
    pub fn arrived(&self, proposal: &Proposal, rows_with: usize) -> bool {
        self.seen_waiting.get(&proposal.key()).is_none_or(|before| rows_with > *before)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestLook {
    /// Faded, with "Waiting for <host>" under it.
    Waiting,
    /// Approved and not in the transcript yet: drawn as the ordinary row it is about to become.
    Sent,
    /// The host said no: faded, with Edit and Dismiss.
    Rejected,
    /// The share ended first: "Not sent".
    NotSent,
}

impl GuestLook {
    /// The line under a guest's row.
    pub fn words(self, host: &str) -> Option<String> {
        match self {
            GuestLook::Waiting => Some(format!("Waiting for {host}")),
            GuestLook::Rejected => Some(format!("{host} didn't send this")),
            GuestLook::NotSent => Some("Not sent".to_owned()),
            GuestLook::Sent => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuestRow {
    pub key: String,
    pub id: String,
    /// The author's name, on another guest's row only.
    pub author: Option<String>,
    pub mine: bool,
    pub text: String,
    pub look: GuestLook,
}

/// The rows a guest draws at the end of the transcript, oldest first. `over` is a share that ended; `dismissed` holds the keys of
/// rejected rows the guest hid (Dismiss and Edit are the app's own state).
pub fn guest_rows(proposals: &[Proposal], over: bool, dismissed: &HashSet<String>, handoffs: &Handoffs, rows_with: impl Fn(&str) -> usize) -> Vec<GuestRow> {
    proposals
        .iter()
        .filter(|p| !dismissed.contains(&p.key()))
        .filter_map(|p| {
            let look = match p.state {
                ProposalState::Waiting if over => GuestLook::NotSent,
                ProposalState::Waiting => GuestLook::Waiting,
                ProposalState::Dropped => GuestLook::NotSent,
                ProposalState::Approved if handoffs.arrived(p, rows_with(&p.text)) => return None,
                ProposalState::Approved => GuestLook::Sent,
                ProposalState::Rejected if p.mine => GuestLook::Rejected,
                _ => return None,
            };
            Some(GuestRow { key: p.key(), id: p.id.clone(), author: (!p.mine).then(|| p.author()), mine: p.mine, text: p.text.clone(), look })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardLook {
    Waiting,
    /// Approved and not in the transcript yet: the text as it went out, drawn as the row it is about to become.
    Sent,
    /// The guest left or was removed: the card stays, faded, and can only be dismissed.
    Gone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub key: String,
    pub id: String,
    pub guest: u8,
    pub author: String,
    pub text: String,
    pub at: u64,
    pub look: CardLook,
}

impl Card {
    /// What the card's header says.
    pub fn title(&self) -> String {
        match self.look {
            CardLook::Gone => format!("{} left before this was sent", self.author),
            _ => format!("{} wants to send", self.author),
        }
    }
}

/// The host's cards for one share, in the order the proposals came. `left_waiting` says whether a withdrawn proposal was withdrawn
/// because its guest left (the daemon withdraws a leaver's proposals the way a guest withdraws its own).
pub fn host_cards(share: &Share, left_waiting: impl Fn(&str) -> bool, dismissed: &HashSet<String>, handoffs: &Handoffs, rows_with: impl Fn(&str) -> usize) -> Vec<Card> {
    share
        .proposals
        .iter()
        .filter(|p| !dismissed.contains(&p.key()))
        .filter_map(|p| {
            let gone = share.guest(p.guest).is_some_and(|g| g.state.is_gone());
            let look = match p.state {
                ProposalState::Waiting if gone => CardLook::Gone,
                ProposalState::Waiting => CardLook::Waiting,
                ProposalState::Withdrawn if left_waiting(&p.key()) => CardLook::Gone,
                ProposalState::Approved if !handoffs.arrived(p, rows_with(&p.text)) => CardLook::Sent,
                _ => return None,
            };
            Some(Card { key: p.key(), id: p.id.clone(), guest: p.guest, author: p.author(), text: p.text.clone(), at: p.at, look })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn proposal(id: &str, guest: u8, state: &str, text: &str) -> Proposal {
        serde_json::from_value(json!({ "id": id, "guest": guest, "author_name": "Alex Kim", "text": text, "at": 5, "state": state })).unwrap()
    }

    fn mine(id: &str, state: &str, text: &str) -> Proposal {
        serde_json::from_value(json!({ "id": id, "author": 2, "author_name": "Me", "text": text, "at": 5, "state": state, "mine": true })).unwrap()
    }

    fn none(_: &str) -> usize {
        0
    }

    #[test]
    fn the_words_under_a_row_and_a_card_name_the_host_and_the_guest() {
        assert_eq!(GuestLook::Waiting.words("Priya").as_deref(), Some("Waiting for Priya"));
        assert_eq!(GuestLook::Rejected.words("Priya").as_deref(), Some("Priya didn't send this"));
        assert_eq!(GuestLook::NotSent.words("Priya").as_deref(), Some("Not sent"));
        assert_eq!(GuestLook::Sent.words("Priya"), None, "a sent row is an ordinary message: nothing under it");
        let card = |look| Card { key: "1:a".into(), id: "a".into(), guest: 1, author: "Alex Kim".into(), text: String::new(), at: 0, look };
        assert_eq!(card(CardLook::Waiting).title(), "Alex Kim wants to send");
        assert_eq!(card(CardLook::Gone).title(), "Alex Kim left before this was sent");
    }

    #[test]
    fn both_shapes_parse_and_a_proposal_is_keyed_with_its_guest() {
        let host = proposal("p1", 3, "waiting", "hi");
        let guest: Proposal = serde_json::from_value(json!({ "id": "p1", "author": 3, "author_name": "Alex", "text": "hi", "at": 1, "state": "waiting", "mine": false })).unwrap();
        assert_eq!((host.guest, guest.guest), (3, 3));
        assert_eq!(host.key(), "3:p1");
        assert_ne!(proposal("p1", 4, "waiting", "hi").key(), host.key(), "two guests may both call theirs p1");
        let unknown: Proposal = serde_json::from_value(json!({ "id": "p1", "guest": 1, "state": "somethingnew" })).unwrap();
        assert_eq!(unknown.state, ProposalState::Unknown);
    }

    #[test]
    fn only_the_guests_own_waiting_proposals_count_toward_the_limit() {
        let all = [mine("a", "waiting", "x"), mine("b", "approved", "y"), proposal("c", 3, "waiting", "z"), mine("d", "waiting", "w")];
        assert_eq!(own_waiting(&all), 2);
        assert_eq!(waiting_limit_tip("Priya"), "Three messages are waiting for Priya");
    }

    #[test]
    fn the_host_sees_each_hidden_character_as_its_code_point() {
        assert_eq!(revealed("run \u{200B}/clear\nnext\tline"), "run \\u{200B}/clear\nnext\tline");
        assert_eq!(revealed("a\u{202E}b\u{7}c"), "a\\u{202E}b\\u{0007}c");
        assert_eq!(revealed("plain \u{e9} text"), "plain \u{e9} text");
    }

    #[test]
    fn an_approved_rows_words_match_with_the_daemons_zero_width_prefix() {
        let items = [json!({ "kind": "user", "text": "\u{200B}/clear" }), json!({ "kind": "assistant", "text": "/clear" }), json!({ "kind": "user", "text": " hello " })];
        assert_eq!(user_rows_with(&items, "/clear"), 1, "the prefix and only the person's rows count");
        assert_eq!(user_rows_with(&items, "hello"), 1);
    }

    #[test]
    fn an_approved_proposal_stays_until_one_more_row_with_its_words_arrives() {
        let mut handoffs = Handoffs::default();
        let waiting = [mine("a", "waiting", "same words")];
        handoffs.observe(&waiting, |_| 2);
        let approved = [mine("a", "approved", "same words")];
        assert!(!handoffs.arrived(&approved[0], 2), "the transcript's older row with the same words is not it");
        assert!(handoffs.arrived(&approved[0], 3));
        let unseen = mine("b", "approved", "x");
        assert!(handoffs.arrived(&unseen, 0), "one never seen waiting has nothing to hand off from");
        handoffs.observe(&[], |_| 0);
        assert!(handoffs.arrived(&approved[0], 0), "and a proposal the daemon dropped is forgotten");
    }

    #[test]
    fn a_guest_sees_each_state_as_its_own_row_and_the_rest_go() {
        let mut handoffs = Handoffs::default();
        let all = [
            mine("w", "waiting", "one"),
            proposal("o", 3, "waiting", "two"),
            mine("r", "rejected", "three"),
            proposal("x", 3, "rejected", "someone else's no"),
            mine("g", "withdrawn", "four"),
            mine("s", "approved", "five"),
            mine("n", "dropped", "six"),
        ];
        handoffs.observe(&[mine("s", "waiting", "five")], none);
        handoffs.seen_waiting.insert(all[5].key(), 0);
        let rows = guest_rows(&all, false, &HashSet::new(), &handoffs, none);
        let looks: Vec<(&str, GuestLook)> = rows.iter().map(|r| (r.id.as_str(), r.look)).collect();
        assert_eq!(looks, [("w", GuestLook::Waiting), ("o", GuestLook::Waiting), ("r", GuestLook::Rejected), ("s", GuestLook::Sent), ("n", GuestLook::NotSent)]);
        assert_eq!(rows[0].author, None, "a guest's own row has no name");
        assert_eq!(rows[1].author.as_deref(), Some("Alex Kim"), "another guest's row names its author");
        let over = guest_rows(&all, true, &HashSet::new(), &handoffs, none);
        assert!(over.iter().filter(|r| r.look == GuestLook::NotSent).count() == 3, "what waited when the share ended is not sent");
        let hidden: HashSet<String> = [all[2].key()].into();
        assert!(guest_rows(&all, false, &hidden, &handoffs, none).iter().all(|r| r.id != "r"), "a dismissed row stays hidden");
    }

    #[test]
    fn a_host_card_goes_gone_when_its_guest_left_and_a_guests_own_withdraw_removes_it() {
        let share: Share = serde_json::from_value(json!({
            "id": "sh-1", "machine": "local", "session": "s", "agent": "claude", "state": "live",
            "guests": [{ "id": 1, "name": "Alex", "state": "left" }, { "id": 2, "name": "Sam", "state": "allowed" }, { "id": 3, "name": "Jo", "state": "lost" }],
            "proposals": [
                { "id": "a", "guest": 1, "author_name": "Alex", "text": "left", "at": 1, "state": "withdrawn" },
                { "id": "b", "guest": 2, "author_name": "Sam", "text": "took it back", "at": 2, "state": "withdrawn" },
                { "id": "c", "guest": 3, "author_name": "Jo", "text": "lost the link", "at": 3, "state": "waiting" },
                { "id": "d", "guest": 2, "author_name": "Sam", "text": "no", "at": 4, "state": "rejected" },
            ]
        }))
        .unwrap();
        let handoffs = Handoffs::default();
        let cards = host_cards(&share, |key| key == "1:a", &HashSet::new(), &handoffs, none);
        let looks: Vec<(&str, CardLook)> = cards.iter().map(|c| (c.id.as_str(), c.look)).collect();
        assert_eq!(looks, [("a", CardLook::Gone), ("c", CardLook::Waiting)], "a lost link keeps its card live, a withdraw and a reject remove theirs");
        let dismissed: HashSet<String> = ["1:a".to_owned()].into();
        assert_eq!(host_cards(&share, |key| key == "1:a", &dismissed, &handoffs, none).len(), 1);
    }
}
