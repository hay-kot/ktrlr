//! Messages guests propose, as the host's card and the guest's row show them. The daemons hold the proposals and decide who may send
//! what: this file only turns what they report into rows, so the screens never hold a rule of their own.

use std::collections::HashSet;

use serde::Deserialize;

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
    /// SHA-256 of the exact text, as the daemon computed it. A decision sends it back so it is for the text the host read.
    #[serde(default)]
    pub digest: Option<String>,
    /// The id of the conversation row an approved proposal became. Absent while the message waits behind a running turn.
    #[serde(default)]
    pub item: Option<String>,
}

impl Proposal {
    /// The proposal's name in selectors and tests: the guest and its own id.
    pub fn key(&self) -> String {
        format!("{}:{}", self.guest, self.id)
    }

    /// The key the screens keep their own state under (busy, dismissed): the share or joined share that holds the proposal, then the
    /// proposal's id, which is unique in its share. The same id in two shares is two proposals.
    pub fn qualified(&self, owner: &str) -> String {
        qualified_key(owner, &self.id)
    }

    pub fn author(&self) -> String {
        shown_name(&self.author_name)
    }
}

/// The key of proposal `id` of share `owner`, as `Proposal::qualified` makes it.
pub fn qualified_key(owner: &str, id: &str) -> String {
    format!("{owner}#{id}")
}

/// How many of the guest's own proposals wait.
pub fn own_waiting(proposals: &[Proposal]) -> usize {
    proposals.iter().filter(|p| p.mine && p.state == ProposalState::Waiting).count()
}

/// The words on the send button while the guest has `MAX_WAITING` waiting.
pub fn waiting_limit_tip(host: &str) -> String {
    format!("Three messages are waiting for {host}")
}

/// Whether the host's card must write `c` out: it draws nothing, or turns or hides the words around it, or is a space that looks like
/// another. Only an ordinary space and the line break stay as they are.
fn hides(c: char) -> bool {
    c.is_control()
        || super::state::is_invisible(c)
        || (c.is_whitespace() && c != ' ' && c != '\n')
        || matches!(c,
            '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180D}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A text as the host must read it: exactly what the agent will get. Each character that draws nothing or looks like another is
/// written as its code point, and blank lines that could push the words out of the box (at the start, at the end, or more than two in
/// a row) become one visible line that counts them.
pub fn revealed(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    for c in text.chars() {
        if c != '\n' && hides(c) {
            written.push_str(&format!("\\u{{{:04X}}}", c as u32));
        } else {
            written.push(c);
        }
    }
    mark_blank_lines(&written)
}

fn mark_blank_lines(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let blank = |line: &str| line.trim_matches(' ').is_empty();
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if !blank(lines[at]) {
            out.push(lines[at].to_owned());
            at += 1;
            continue;
        }
        let start = at;
        while at < lines.len() && blank(lines[at]) {
            at += 1;
        }
        let (leading, trailing) = (start == 0, at == lines.len());
        // The piece after a last line break is no line of its own.
        let run = if trailing && !leading { at - start - 1 } else { at - start };
        if run == 0 {
            continue;
        }
        if leading || trailing || run > 2 {
            out.push(format!("[{run} blank {}]", if run == 1 { "line" } else { "lines" }));
        } else {
            out.extend(lines[start..at].iter().map(|line| (*line).to_owned()));
        }
    }
    out.join("\n")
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
    /// The qualified key: the screen's own state is kept under it.
    pub key: String,
    /// The guest and the proposal's id, for selectors.
    pub tag: String,
    pub id: String,
    /// The author's name, on another guest's row only.
    pub author: Option<String>,
    pub mine: bool,
    pub text: String,
    pub look: GuestLook,
}

/// Whether an approved proposal still needs its stand-in: its message is in the conversation once a row has the id the daemon gave
/// as `item`. Until then the stand-in stays, so nothing flashes or jumps; a message that waits behind a running turn has no id yet.
fn needs_stand_in(proposal: &Proposal, has_row: &impl Fn(&str) -> bool) -> bool {
    !proposal.item.as_deref().is_some_and(has_row)
}

/// The rows a guest draws at the end of the transcript, oldest first. `owner` is the joined share's id, `over` says the share ended
/// (what waited was never sent, and a stand-in whose row never came is not kept), `dismissed` holds the qualified keys of rejected rows the
/// guest hid, and `has_row` says whether the conversation has a row with an id.
pub fn guest_rows(owner: &str, proposals: &[Proposal], over: bool, dismissed: &HashSet<String>, has_row: impl Fn(&str) -> bool) -> Vec<GuestRow> {
    proposals
        .iter()
        .filter(|p| !dismissed.contains(&p.qualified(owner)))
        .filter_map(|p| {
            let look = match p.state {
                ProposalState::Waiting if over => GuestLook::NotSent,
                ProposalState::Waiting => GuestLook::Waiting,
                ProposalState::Dropped => GuestLook::NotSent,
                ProposalState::Approved if over || !needs_stand_in(p, &has_row) => return None,
                ProposalState::Approved => GuestLook::Sent,
                ProposalState::Rejected if p.mine => GuestLook::Rejected,
                _ => return None,
            };
            Some(GuestRow { key: p.qualified(owner), tag: p.key(), id: p.id.clone(), author: (!p.mine).then(|| p.author()), mine: p.mine, text: p.text.clone(), look })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardLook {
    Waiting,
    /// Approved and not in the transcript yet: the text as it went out, drawn as the row it is about to become.
    Sent,
    /// The guest left, was turned away or removed, or broke the protocol: the card stays, faded, and can only be dismissed.
    Gone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// The qualified key: the screen's own state is kept under it.
    pub key: String,
    /// The guest and the proposal's id, for selectors.
    pub tag: String,
    pub id: String,
    /// The qualified id of the share that holds the proposal.
    pub share: String,
    pub guest: u8,
    pub author: String,
    pub text: String,
    /// The digest of `text`: the card sends this one, the one of the text it drew, and never asks for a fresh one at click time.
    pub digest: Option<String>,
    pub at: u64,
    pub look: CardLook,
    /// The card left while the pointer was over the cards: it keeps its place, faded and inert, until the pointer leaves.
    pub ghost: bool,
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

/// The host's cards for one share, in the order the proposals came. A proposal of a guest who is gone shows as `Gone` while it waits
/// and once the daemon dropped it (the daemon drops a leaver's proposals, and withdrawn is only a guest taking its own back).
pub fn host_cards(share: &Share, dismissed: &HashSet<String>, has_row: impl Fn(&str) -> bool) -> Vec<Card> {
    if share.is_over() {
        return Vec::new();
    }
    let owner = share.qualified_id();
    share
        .proposals
        .iter()
        .filter(|p| !dismissed.contains(&p.qualified(&owner)))
        .filter_map(|p| {
            let gone = share.guest(p.guest).is_some_and(|g| g.state.is_gone());
            let look = match p.state {
                ProposalState::Waiting if gone => CardLook::Gone,
                ProposalState::Waiting => CardLook::Waiting,
                ProposalState::Dropped if gone || share.guest(p.guest).is_some_and(|g| g.state == super::state::GuestState::Lost) => CardLook::Gone,
                ProposalState::Approved if needs_stand_in(p, &has_row) => CardLook::Sent,
                _ => return None,
            };
            Some(Card {
                key: p.qualified(&owner),
                tag: p.key(),
                id: p.id.clone(),
                share: owner.clone(),
                guest: p.guest,
                author: p.author(),
                text: p.text.clone(),
                digest: p.digest.clone(),
                at: p.at,
                look,
                ghost: false,
            })
        })
        .collect()
}

/// The cards to draw while the pointer may be over them. A card that left (answered, taken back, dropped) keeps its place as a
/// faded, inert copy of itself until the pointer leaves, so the card under the pointer never moves and a click never lands on another
/// card. With the pointer away the cards are `fresh`. `held` is what was drawn the last time.
pub fn holding(fresh: Vec<Card>, held: &[Card], hovering: bool) -> Vec<Card> {
    if !hovering {
        return fresh;
    }
    let mut out = Vec::new();
    for old in held {
        match fresh.iter().find(|card| card.key == old.key) {
            Some(now) if now.look != CardLook::Sent || old.look == CardLook::Sent => out.push(now.clone()),
            _ if old.look == CardLook::Sent => {}
            _ => out.push(Card { ghost: true, ..old.clone() }),
        }
    }
    out.extend(fresh.into_iter().filter(|card| !held.iter().any(|old| old.key == card.key)));
    out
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

    fn with_item(mut proposal: Proposal, item: &str) -> Proposal {
        proposal.item = Some(item.to_owned());
        proposal
    }

    fn no_row(_: &str) -> bool {
        false
    }

    #[test]
    fn the_words_under_a_row_and_a_card_name_the_host_and_the_guest() {
        assert_eq!(GuestLook::Waiting.words("Priya").as_deref(), Some("Waiting for Priya"));
        assert_eq!(GuestLook::Rejected.words("Priya").as_deref(), Some("Priya didn't send this"));
        assert_eq!(GuestLook::NotSent.words("Priya").as_deref(), Some("Not sent"));
        assert_eq!(GuestLook::Sent.words("Priya"), None, "a sent row is an ordinary message: nothing under it");
        let card =
            |look| Card { key: "s#a".into(), tag: "1:a".into(), id: "a".into(), share: "s".into(), guest: 1, author: "Alex Kim".into(), text: String::new(), digest: None, at: 0, look, ghost: false };
        assert_eq!(card(CardLook::Waiting).title(), "Alex Kim wants to send");
        assert_eq!(card(CardLook::Gone).title(), "Alex Kim left before this was sent");
    }

    #[test]
    fn both_shapes_parse_and_a_proposal_is_keyed_with_its_share() {
        let host = proposal("p1", 3, "waiting", "hi");
        let guest: Proposal = serde_json::from_value(json!({ "id": "p1", "author": 3, "author_name": "Alex", "text": "hi", "at": 1, "state": "waiting", "mine": false, "item": "u7" })).unwrap();
        assert_eq!((host.guest, guest.guest), (3, 3));
        assert_eq!(guest.item.as_deref(), Some("u7"));
        assert_eq!(host.key(), "3:p1");
        assert_ne!(host.qualified("local/sh-1"), host.qualified("local/sh-2"), "the same id in two shares is two proposals");
        assert_eq!(host.qualified("local/sh-1"), qualified_key("local/sh-1", "p1"));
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
        assert_eq!(revealed("run \u{200B}/clear\nnext"), "run \\u{200B}/clear\nnext");
        assert_eq!(revealed("a\u{202E}b\u{7}c"), "a\\u{202E}b\\u{0007}c");
        assert_eq!(revealed("plain \u{e9} text"), "plain \u{e9} text");
        assert_eq!(revealed("a\tb"), "a\\u{0009}b", "a tab is not an ordinary space");
    }

    #[test]
    fn nothing_that_draws_nothing_or_looks_like_a_space_stays_hidden_on_the_card() {
        for c in [
            '\u{2028}',
            '\u{2029}',
            '\u{FEFF}',
            '\u{3164}',
            '\u{2800}',
            '\u{00A0}',
            '\u{034F}',
            '\u{115F}',
            '\u{1160}',
            '\u{FFA0}',
            '\u{17B4}',
            '\u{17B5}',
            '\u{FE00}',
            '\u{FE0F}',
            '\u{E0100}',
            '\u{E01EF}',
            '\u{2000}',
            '\u{200A}',
            '\u{202F}',
            '\u{205F}',
            '\u{3000}',
            '\u{1680}',
            '\u{200B}',
            '\u{202E}',
            '\u{2066}',
            '\u{00AD}',
        ] {
            let shown = revealed(&format!("a{c}b"));
            assert_eq!(shown, format!("a\\u{{{:04X}}}b", c as u32), "U+{:04X}", c as u32);
        }
        assert_eq!(revealed("a b\nc"), "a b\nc", "an ordinary space and a line break stay");
    }

    #[test]
    fn blank_lines_that_could_push_the_words_out_of_the_box_are_marked() {
        let forty = format!("{}hello", "\n".repeat(40));
        assert_eq!(revealed(&forty), "[40 blank lines]\nhello", "the words start on the second line, not below the fold");
        assert_eq!(revealed("hello\n\n\n\n"), "hello\n[3 blank lines]");
        assert_eq!(revealed("a\n\n\n\nb"), "a\n[3 blank lines]\nb", "more than two in a row");
        assert_eq!(revealed("a\n\nb"), "a\n\nb", "one or two stay as they are");
        assert_eq!(revealed("a\n\n\nb"), "a\n\n\nb");
        assert_eq!(revealed("\nhi"), "[1 blank line]\nhi");
        assert_eq!(revealed("hi\n"), "hi", "a last line break is no blank line");
        assert_eq!(revealed("   \nhi"), "[1 blank line]\nhi", "a line of spaces is blank");
    }

    #[test]
    fn an_approved_proposal_stays_until_a_row_with_the_id_it_became_exists() {
        let rows = |ids: &'static [&'static str]| move |id: &str| ids.contains(&id);
        let approved = with_item(mine("a", "approved", "same words"), "u9");
        let queued = mine("b", "approved", "waits behind a turn");
        let look = |p: &Proposal, over: bool, has: &dyn Fn(&str) -> bool| guest_rows("local/sj-1", std::slice::from_ref(p), over, &HashSet::new(), has).first().map(|r| r.look);
        assert_eq!(look(&approved, false, &rows(&["u1", "u2"])), Some(GuestLook::Sent), "an older row with the same words is not it");
        assert_eq!(look(&approved, false, &rows(&["u9"])), None, "its own row came");
        assert_eq!(look(&queued, false, &rows(&["u9"])), Some(GuestLook::Sent), "no id yet: the stand-in stays");
        assert_eq!(look(&approved, true, &no_row), None, "a stand-in whose row never came goes with the share");
        assert_eq!(look(&queued, true, &no_row), None);
    }

    #[test]
    fn a_guest_sees_each_state_as_its_own_row_and_the_rest_go() {
        let all = [
            mine("w", "waiting", "one"),
            proposal("o", 3, "waiting", "two"),
            mine("r", "rejected", "three"),
            proposal("x", 3, "rejected", "someone else's no"),
            mine("g", "withdrawn", "four"),
            with_item(mine("s", "approved", "five"), "u5"),
            mine("n", "dropped", "six"),
        ];
        let rows = guest_rows("local/sj-1", &all, false, &HashSet::new(), no_row);
        let looks: Vec<(&str, GuestLook)> = rows.iter().map(|r| (r.id.as_str(), r.look)).collect();
        assert_eq!(looks, [("w", GuestLook::Waiting), ("o", GuestLook::Waiting), ("r", GuestLook::Rejected), ("s", GuestLook::Sent), ("n", GuestLook::NotSent)]);
        assert_eq!(rows[0].author, None, "a guest's own row has no name");
        assert_eq!(rows[1].author.as_deref(), Some("Alex Kim"), "another guest's row names its author");
        let over = guest_rows("local/sj-1", &all, true, &HashSet::new(), no_row);
        assert!(over.iter().filter(|r| r.look == GuestLook::NotSent).count() == 3, "what waited when the share ended is not sent");
        let hidden: HashSet<String> = [all[2].qualified("local/sj-1")].into();
        assert!(guest_rows("local/sj-1", &all, false, &hidden, no_row).iter().all(|r| r.id != "r"), "a dismissed row stays hidden");
        assert!(guest_rows("local/sj-2", &all, false, &hidden, no_row).iter().any(|r| r.id == "r"), "another share's key does not hide it");
    }

    fn share_with(first: &str, third: &str, proposals: serde_json::Value) -> Share {
        serde_json::from_value(json!({
            "id": "sh-1", "machine": "local", "session": "s", "agent": "claude", "state": "live",
            "guests": [{ "id": 1, "name": "Alex", "state": first }, { "id": 2, "name": "Sam", "state": "allowed" }, { "id": 3, "name": "Jo", "state": third }],
            "proposals": proposals
        }))
        .unwrap()
    }

    #[test]
    fn a_host_card_goes_gone_for_a_dropped_proposal_of_a_guest_who_is_gone_and_a_guests_own_withdraw_removes_it() {
        let share = share_with(
            "left",
            "lost",
            json!([
                { "id": "a", "guest": 1, "author_name": "Alex", "text": "left", "at": 1, "state": "dropped" },
                { "id": "b", "guest": 2, "author_name": "Sam", "text": "took it back", "at": 2, "state": "withdrawn" },
                { "id": "c", "guest": 3, "author_name": "Jo", "text": "lost the link", "at": 3, "state": "waiting" },
                { "id": "d", "guest": 2, "author_name": "Sam", "text": "no", "at": 4, "state": "rejected" },
                { "id": "e", "guest": 2, "author_name": "Sam", "text": "refused on arrival", "at": 5, "state": "dropped" },
            ]),
        );
        let cards = host_cards(&share, &HashSet::new(), no_row);
        let looks: Vec<(&str, CardLook)> = cards.iter().map(|c| (c.id.as_str(), c.look)).collect();
        assert_eq!(looks, [("a", CardLook::Gone), ("c", CardLook::Waiting)], "a lost link keeps its card live; withdrawn, rejected and a refused one leave");
        assert_eq!(cards[0].share, "local/sh-1");
        let dismissed: HashSet<String> = ["local/sh-1#a".to_owned()].into();
        assert_eq!(host_cards(&share, &dismissed, no_row).len(), 1);
        let dropped_by_a_break = share_with("allowed", "lost", json!([{ "id": "z", "guest": 3, "author_name": "Jo", "text": "x", "at": 1, "state": "dropped" }]));
        assert_eq!(host_cards(&dropped_by_a_break, &HashSet::new(), no_row).first().map(|c| c.look), Some(CardLook::Gone), "a guest who broke the protocol is gone");
    }

    #[test]
    fn a_sent_card_goes_when_the_row_with_its_id_exists_and_with_the_share() {
        let share = share_with(
            "allowed",
            "allowed",
            json!([{ "id": "a", "guest": 1, "text": "x", "at": 1, "state": "approved", "item": "u9" }, { "id": "b", "guest": 1, "text": "y", "at": 2, "state": "approved" }]),
        );
        let ids = |cards: Vec<Card>| cards.into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(host_cards(&share, &HashSet::new(), no_row)), ["a", "b"]);
        assert_eq!(ids(host_cards(&share, &HashSet::new(), |id| id == "u9")), ["b"], "the row with the id of a replaces it; b has no id yet");
        let mut ended = share.clone();
        ended.state = serde_json::from_value(json!("ended")).unwrap();
        assert!(host_cards(&ended, &HashSet::new(), no_row).is_empty(), "a stand-in never outlives its share");
    }

    #[test]
    fn a_card_that_leaves_under_the_pointer_keeps_its_place_as_an_inert_copy_until_the_pointer_leaves() {
        let card = |id: &str, look| Card {
            key: format!("s#{id}"),
            tag: format!("1:{id}"),
            id: id.into(),
            share: "s".into(),
            guest: 1,
            author: "A".into(),
            text: id.into(),
            digest: None,
            at: 0,
            look,
            ghost: false,
        };
        let held = vec![card("a", CardLook::Waiting), card("b", CardLook::Waiting), card("c", CardLook::Waiting)];
        let fresh = vec![card("b", CardLook::Waiting), card("c", CardLook::Waiting), card("d", CardLook::Waiting)];
        let off = holding(fresh.clone(), &held, false);
        assert_eq!(off.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d"], "with the pointer away the slot collapses");
        let on = holding(fresh.clone(), &held, true);
        assert_eq!(on.iter().map(|c| (c.id.as_str(), c.ghost)).collect::<Vec<_>>(), [("a", true), ("b", false), ("c", false), ("d", false)], "a stays as a copy, d comes last");
        let again = holding(fresh.clone(), &on, true);
        assert_eq!(again, on, "holding is stable");
        let sent = vec![card("b", CardLook::Sent), card("c", CardLook::Waiting)];
        let answered = holding(sent, &held[1..], true);
        assert!(answered[0].ghost && answered[0].look == CardLook::Waiting, "an approved card holds its place as the card it was, not as the smaller stand-in");
    }
}
