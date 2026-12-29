//! Messages guests propose, as the host's card and the guest's row show them. The daemons hold the proposals and decide who may send
//! what: this file only turns what they report into rows, so the screens never hold a rule of their own.

use std::collections::HashSet;

use serde::Deserialize;

use super::state::{Share, shown_name};

/// The most proposals one guest may have waiting at once; the daemon refuses a fourth.
pub const MAX_WAITING: usize = 3;

/// The longest proposed message, in bytes of UTF-8; the daemon refuses more.
pub const MAX_BYTES: usize = 8 * 1024;

/// What the host reads when the text changed after it was drawn and the daemon refused the digest of the old one.
pub const STALE: &str = "This message changed. Read it again.";

/// The title of the toast for an Approve that failed.
pub const NOT_SENT: &str = "Couldn't send the message to the agent";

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
    /// What the agent gets if the host approves: the guest's words in a block that names the author. Empty from an older daemon.
    #[serde(default)]
    pub sent: String,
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
    /// SHA-256 of the text the host approves (`sent`, or `text` from an older daemon), as the daemon computed it. A decision sends it back so it is for the text the host read.
    #[serde(default)]
    pub digest: Option<String>,
    /// The id of the conversation row an approved proposal became. Absent while the message waits behind a running turn.
    #[serde(default)]
    pub item: Option<String>,
    /// The daemon sends this message for an Editor without the host's Approve.
    #[serde(default)]
    pub by_role: bool,
    /// Why an Editor's message waits for the host after all.
    #[serde(default)]
    pub declined: Option<String>,
    /// Why an approved message did not reach the agent.
    #[serde(default)]
    pub not_sent: Option<String>,
    /// An Editor's send of comment threads: the daemon wrote `text` from them.
    #[serde(default)]
    pub threads: Option<SentThreads>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SentThreads {
    pub path: String,
    pub count: usize,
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

    /// The text the host decides on: the guest's words as typed. The daemon makes what the agent gets from them alone, the words in a
    /// block that names the author the card shows (`sent`), and an approval carries the digest of that text, so the card need not show
    /// the block.
    pub fn approved_text(&self) -> &str {
        &self.text
    }

    /// Who answered it, in words; none while it waits.
    pub fn decision_words(&self) -> Option<String> {
        decision_words(self.state, self.decided_by.as_ref()?)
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
            '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{2065}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A stretch of the card's text and how the card draws it. `shown` pieces are the card's own words about the text (a hidden character as its
/// code point, a count of blank lines), not the guest's: they get their own style, so a guest who typed `\u{200B}` or `[40 blank lines]` itself
/// does not look like a real one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub shown: bool,
}

fn typed(text: impl Into<String>) -> Piece {
    Piece { text: text.into(), shown: false }
}

fn shown(text: impl Into<String>) -> Piece {
    Piece { text: text.into(), shown: true }
}

fn code_point(c: char) -> String {
    format!("\\u{{{:04X}}}", c as u32)
}

fn written_lines(text: &str) -> Vec<Vec<Piece>> {
    let mut lines: Vec<Vec<Piece>> = vec![Vec::new()];
    for c in text.chars() {
        if c == '\n' {
            lines.push(Vec::new());
            continue;
        }
        let line = lines.last_mut().expect("there is always a line");
        if hides(c) {
            line.push(shown(code_point(c)));
        } else if let Some(last) = line.last_mut()
            && !last.shown
        {
            last.text.push(c);
        } else {
            line.push(typed(c));
        }
    }
    lines
}

/// A text as the host must read it: exactly what the agent will get. Each character that draws nothing or looks like another is
/// written as its code point, and blank lines that could push the words out of the box (at the start, at the end, or more than two in
/// a row) become one visible line that counts them. The pieces say which words are the card's own.
pub fn revealed_pieces(text: &str) -> Vec<Piece> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Piece> = Vec::new();
    for (at, line) in mark_blank_lines(written_lines(text)).into_iter().enumerate() {
        if at > 0 {
            if let Some(last) = out.last_mut()
                && !last.shown
            {
                last.text.push('\n');
            } else {
                out.push(typed("\n"));
            }
        }
        for piece in line {
            if !piece.shown
                && let Some(last) = out.last_mut()
                && !last.shown
            {
                last.text.push_str(&piece.text);
            } else {
                out.push(piece);
            }
        }
    }
    out
}

/// `revealed_pieces` as one string.
pub fn revealed(text: &str) -> String {
    revealed_pieces(text).into_iter().map(|piece| piece.text).collect()
}

/// A file's path or another name as the host must read it, on one line: what `revealed` writes out, each line break, and each space at an
/// end or after another space, so `.env.example ` does not look like `.env.example`.
pub fn revealed_name(name: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let lost_space = c == ' ' && (before == ' ' || chars.peek().is_none());
        if c == '\n' || lost_space || hides(c) {
            out.push_str(&code_point(c));
        } else {
            out.push(c);
        }
        before = c;
    }
    out
}

fn mark_blank_lines(lines: Vec<Vec<Piece>>) -> Vec<Vec<Piece>> {
    let blank = |line: &[Piece]| line.iter().all(|piece| !piece.shown && piece.text.trim_matches(' ').is_empty());
    let mut out: Vec<Vec<Piece>> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if !blank(&lines[at]) {
            out.push(lines[at].clone());
            at += 1;
            continue;
        }
        let start = at;
        while at < lines.len() && blank(&lines[at]) {
            at += 1;
        }
        let (leading, trailing) = (start == 0, at == lines.len());
        // The piece after a last line break is no line of its own.
        let run = if trailing && !leading { at - start - 1 } else { at - start };
        if run == 0 {
            continue;
        }
        if leading || trailing || run > 2 {
            out.push(vec![shown(format!("[{run} blank {}]", if run == 1 { "line" } else { "lines" }))]);
        } else {
            out.extend(lines[start..at].iter().cloned());
        }
    }
    out
}

/// How many of a kind of word a note names before it says "and more".
const NOTED_WORDS: usize = 3;
/// The longest word a note quotes, in characters.
const NOTED_WORD_LEN: usize = 32;

fn words_in_note(words: &[String]) -> String {
    let quoted: Vec<String> = words
        .iter()
        .take(NOTED_WORDS)
        .map(|word| {
            let cut: String = word.chars().take(NOTED_WORD_LEN).collect();
            revealed(&if cut.len() < word.len() { format!("{cut}...") } else { cut })
        })
        .collect();
    let more = if words.len() > NOTED_WORDS { " and more" } else { "" };
    format!("{}{more}", quoted.join(", "))
}

/// Text without spaces between its words, such as Chinese or Japanese, starts a new one after these. An agent may read an `@` there too.
fn ends_a_word(c: char) -> bool {
    c.is_whitespace() || matches!(c, '。' | '、' | '？' | '！')
}

/// The words of `text` that start with `lead` and have a character after it that `starts` accepts. A word that holds `lead` after another character
/// (an address like `a@b.c`) is not one. Quotes and brackets in front and punctuation behind are not part of the word. A word runs to the next
/// space, because a file name can hold `、` too.
fn words_led_by(text: &str, lead: char, starts: impl Fn(char) -> bool) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let starts_of = |word: &str| -> Vec<usize> { std::iter::once(0).chain(word.char_indices().filter(|(_, c)| ends_a_word(*c)).map(|(at, c)| at + c.len_utf8())).collect() };
    let candidates = text.split(char::is_whitespace).flat_map(|word| starts_of(word).into_iter().map(move |at| &word[at..]));
    for word in candidates {
        let word = word.trim_start_matches(['(', '[', '{', '"', '\'', '`', '<']);
        let Some(rest) = word.strip_prefix(lead) else { continue };
        if !rest.chars().next().is_some_and(&starts) {
            continue;
        }
        let word = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'', '`', '>', '。', '、', '？', '！']);
        if !found.iter().any(|seen| seen == word) {
            found.push(word.to_owned());
        }
    }
    found
}

/// Words that start with `@` and a path-like character, and `@"..."`, which takes a path with spaces: an agent may read one as a file
/// reference and put the file's content in the message.
pub fn at_references(text: &str) -> Vec<String> {
    let mut found = quoted_at_references(text);
    for word in words_led_by(text, '@', |c| c.is_alphanumeric() || matches!(c, '.' | '_' | '~' | '/' | '-')) {
        if !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

/// `@"..."` and `@'...'` where a word starts, up to the closing quote, or to the word's end when nothing closes it.
fn quoted_at_references(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (at, _) in text.match_indices('@') {
        let starts_word = text[..at].chars().next_back().is_none_or(|c| ends_a_word(c) || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`' | '<'));
        let rest = &text[at + 1..];
        let Some(quote) = rest.chars().next().filter(|c| starts_word && matches!(c, '"' | '\'')) else { continue };
        let path = &rest[1..];
        let end = path.find(quote).map_or_else(|| path.find(char::is_whitespace).unwrap_or(path.len()), |close| close + 1);
        let holds_a_path = path[..end].trim_end_matches(quote).chars().any(|c| !c.is_whitespace());
        let word = &text[at..at + 2 + end];
        if holds_a_path && !found.iter().any(|seen| seen == word) {
            found.push(word.to_owned());
        }
    }
    found
}

/// Words that start with `$` and a letter or an underscore: an agent may read one as a skill call or a variable.
pub fn dollar_words(text: &str) -> Vec<String> {
    words_led_by(text, '$', |c| c.is_alphabetic() || c == '_')
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alphabet {
    Latin,
    Cyrillic,
    Greek,
}

fn alphabet_of(c: char) -> Option<Alphabet> {
    match c {
        'a'..='z' | 'A'..='Z' | '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' => Some(Alphabet::Latin),
        '\u{0400}'..='\u{052F}' => Some(Alphabet::Cyrillic),
        '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}' => Some(Alphabet::Greek),
        _ => None,
    }
}

/// Words that mix Latin letters with Cyrillic or Greek ones: `paypal` written with a Cyrillic `a` looks like the Latin word and is another.
pub fn mixed_alphabet_words(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split(|c: char| !c.is_alphabetic()).filter(|word| !word.is_empty()) {
        let alphabets: Vec<Alphabet> = word.chars().filter_map(alphabet_of).collect();
        let mixed = alphabets.contains(&Alphabet::Latin) && alphabets.iter().any(|a| *a != Alphabet::Latin);
        if mixed && !found.iter().any(|seen| seen == word) {
            found.push(word.to_owned());
        }
    }
    found
}

/// What the host's card warns about in a text, one line each: words an agent may read as more than words, and look-alike letters.
pub fn text_notes(text: &str) -> Vec<String> {
    let mut notes = Vec::new();
    let files = at_references(text);
    if !files.is_empty() {
        notes.push(format!("The agent may read {} as a file reference.", words_in_note(&files)));
    }
    let dollars = dollar_words(text);
    if !dollars.is_empty() {
        notes.push(format!("The agent may read {} as a skill or a variable.", words_in_note(&dollars)));
    }
    let mixed = mixed_alphabet_words(text);
    if !mixed.is_empty() {
        notes.push(format!("{} mixes alphabets in one word and may look like another word.", words_in_note(&mixed)));
    }
    notes
}

/// The line for a host who has finished shell commands waiting: the daemon puts their output in front of the next plain message, and an
/// approved message is one. It is one short line because the card keeps a one-line slot for it.
pub fn shell_note(waiting: u64) -> Option<String> {
    match waiting {
        0 => None,
        1 => Some("Your last shell command's output goes to the agent first.".to_owned()),
        n => Some(format!("Your last {n} shell commands' output goes to the agent first.")),
    }
}

/// `cards` with `shell_note` as the shell line of the ones that still wait for an answer.
pub fn with_shell_note(cards: Vec<Card>, waiting: u64) -> Vec<Card> {
    let Some(note) = shell_note(waiting) else { return cards };
    cards
        .into_iter()
        .map(|mut card| {
            if card.look == CardLook::Waiting {
                card.shell = Some(note.clone());
            }
            card
        })
        .collect()
}

/// What the host's row says about a message the daemon sent for an Editor under its own rule.
pub const ROLE_SENT: &str = "Sent without your approval";

/// Who answered, in words for a card or a transcript row: the kind is said, so an agent's answer never reads as a person's.
pub fn decision_words(state: ProposalState, by: &Decider) -> Option<String> {
    let verb = match state {
        ProposalState::Approved => "Approved",
        ProposalState::Rejected => "Rejected",
        _ => return None,
    };
    let name = by.name.trim();
    Some(match (by.kind.as_str(), name.is_empty()) {
        ("role", _) if state == ProposalState::Approved => ROLE_SENT.to_owned(),
        ("role", _) => return None,
        ("agent", true) => format!("{verb} by an agent"),
        ("agent", false) => format!("{verb} by agent {name}"),
        ("unverified", true) => format!("{verb} by an unverified caller"),
        ("unverified", false) => format!("{verb} by {name} (unverified caller)"),
        (_, true) => format!("{verb} by a person"),
        (_, false) => format!("{verb} by {name}"),
    })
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
    /// The host's daemon approved it and it did not reach the agent: "Not delivered".
    NotDelivered,
}

impl GuestLook {
    /// The line under a guest's row.
    pub fn words(self, host: &str) -> Option<String> {
        match self {
            GuestLook::Waiting => Some(format!("Waiting for {host}")),
            GuestLook::Rejected => Some(format!("{host} didn't send this")),
            GuestLook::NotSent => Some("Not sent".to_owned()),
            GuestLook::NotDelivered => Some("Not delivered".to_owned()),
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
    pub mine: bool,
    /// The author, for the name line a sent row's stand-in draws as its message will.
    pub guest: u8,
    pub name: String,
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
                // The host keeps back the words of another guest's message that never went out, so there is nothing to show.
                ProposalState::Dropped if p.mine || !p.text.is_empty() => GuestLook::NotSent,
                ProposalState::Approved if over || !needs_stand_in(p, &has_row) => return None,
                ProposalState::Approved if p.not_sent.is_some() => GuestLook::NotDelivered,
                ProposalState::Approved => GuestLook::Sent,
                ProposalState::Rejected if p.mine => GuestLook::Rejected,
                _ => return None,
            };
            Some(GuestRow { key: p.qualified(owner), tag: p.key(), id: p.id.clone(), mine: p.mine, guest: p.guest, name: p.author(), text: p.text.clone(), look })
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
    /// The guest's words (`Proposal::approved_text`), which the warnings in `notes` are about too.
    pub text: String,
    /// The digest of what the agent gets for `text`: the card sends this one, the one of the text it drew, and never asks for a fresh one
    /// at click time.
    pub digest: Option<String>,
    pub at: u64,
    pub look: CardLook,
    /// The card left while the pointer was over the cards: it keeps its place for a while, faded and inert (`holding`).
    pub ghost: bool,
    /// What the card warns about in the text and in what goes along with it, one line each.
    pub notes: Vec<String>,
    /// The shell output that goes to the agent ahead of this message. Kept apart from `notes` because it comes and goes while the card
    /// waits, so the card draws it in a slot it always reserves.
    pub shell: Option<String>,
    /// Who approved it, for the card of an approved message that is not in the transcript yet.
    pub decided: Option<String>,
    /// The daemon sends this message for an Editor without Approve: the card reads "Sending for <name> as Editor" and its buttons fade.
    pub by_role: bool,
    /// Why this Editor's message waits for the host after all.
    pub declined: Option<String>,
    /// Why an approved message did not reach the agent.
    pub not_sent: Option<String>,
    /// The comment threads the message is made of, in words.
    pub threads: Option<String>,
}

impl Card {
    /// What the card's header says.
    pub fn title(&self) -> String {
        match self.look {
            CardLook::Gone => format!("{} left before this was sent", self.author),
            CardLook::Waiting if self.by_role => format!("Sending for {} as Editor", self.author),
            _ => match &self.threads {
                Some(threads) => format!("{} wants to send {threads}", self.author),
                None => format!("{} wants to send", self.author),
            },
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
                text: p.approved_text().to_owned(),
                digest: p.digest.clone(),
                at: p.at,
                look,
                ghost: false,
                notes: text_notes(&p.text),
                shell: None,
                decided: p.decision_words(),
                by_role: p.by_role && look == CardLook::Waiting,
                declined: p.declined.as_deref().map(super::state::clean_message).filter(|why| !why.is_empty()),
                not_sent: p.not_sent.as_deref().map(super::state::clean_message).filter(|why| !why.is_empty()),
                threads: p.threads.as_ref().map(|threads| {
                    let document = threads.path.rsplit('/').next().unwrap_or_default();
                    format!("{} on {}", crate::confirm::count(threads.count, "comment thread"), super::state::clean_message(document))
                }),
            })
        })
        .collect()
}

/// The cards to draw while the pointer may be over them. A card that left (answered, taken back, dropped) keeps its place as a
/// faded, inert copy of itself while `keeps` says so of its key, so a click on its way to it does not land on another card. With the
/// pointer away the cards are `fresh`. `held` is what was drawn the last time.
pub fn holding(fresh: Vec<Card>, held: &[Card], hovering: bool, keeps: impl Fn(&str) -> bool) -> Vec<Card> {
    if !hovering {
        return fresh;
    }
    let mut out = Vec::new();
    for old in held {
        match fresh.iter().find(|card| card.key == old.key) {
            Some(now) if now.look != CardLook::Sent || old.look == CardLook::Sent => out.push(now.clone()),
            _ if old.look != CardLook::Sent && keeps(&old.key) => out.push(Card { ghost: true, ..old.clone() }),
            now => out.extend(now.cloned()),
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
    fn a_decision_by_the_editor_rule_reads_as_sent_without_the_hosts_approval_and_never_as_a_person() {
        let by = |kind: &str| Decider { kind: kind.into(), name: "Editor Sam".into() };
        assert_eq!(decision_words(ProposalState::Approved, &by("role")).as_deref(), Some("Sent without your approval"));
        assert_eq!(decision_words(ProposalState::Rejected, &by("role")), None, "the rule never rejects");
        assert_eq!(decision_words(ProposalState::Approved, &by("person")).as_deref(), Some("Approved by Editor Sam"));
    }

    #[test]
    fn a_card_reads_the_daemons_role_marks() {
        let raw = |extra: serde_json::Value| {
            let mut p = json!({ "id": "a", "guest": 1, "author_name": "Sam Ortiz", "text": "hi", "at": 1, "state": "waiting" });
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            p
        };
        let cards = |p: serde_json::Value| host_cards(&share_with("allowed", "allowed", json!([p])), &HashSet::new(), no_row);
        let sending = &cards(raw(json!({ "by_role": true })))[0];
        assert_eq!((sending.title().as_str(), sending.by_role), ("Sending for Sam Ortiz as Editor", true));
        let declined = &cards(raw(json!({ "declined": "the agent was busy" })))[0];
        assert_eq!((declined.title().as_str(), declined.by_role, declined.declined.as_deref()), ("Sam Ortiz wants to send", false, Some("the agent was busy")));
        let undelivered = &cards(raw(json!({ "state": "approved", "by_role": true, "not_sent": "codex is not running", "decided_by": { "kind": "role", "name": "Editor Sam" } })))[0];
        assert_eq!((undelivered.look, undelivered.by_role, undelivered.not_sent.as_deref()), (CardLook::Sent, false, Some("codex is not running")));
    }

    #[test]
    fn a_guest_sees_an_approved_message_the_host_could_not_deliver_as_not_delivered() {
        let held = |not_sent: Option<&str>| {
            let mut raw = json!({ "id": "p", "author": 2, "author_name": "Alex", "text": "hi", "state": "approved", "mine": true });
            if let Some(why) = not_sent {
                raw["not_sent"] = json!(why);
            }
            guest_rows("sj", &[serde_json::from_value(raw).unwrap()], false, &HashSet::new(), no_row)
        };
        assert_eq!(held(Some("codex is not running"))[0].look, GuestLook::NotDelivered);
        assert_eq!(held(None)[0].look, GuestLook::Sent);
        assert_eq!(GuestLook::NotDelivered.words("Priya").as_deref(), Some("Not delivered"));
    }

    #[test]
    fn the_words_under_a_row_and_a_card_name_the_host_and_the_guest() {
        assert_eq!(GuestLook::Waiting.words("Priya").as_deref(), Some("Waiting for Priya"));
        assert_eq!(GuestLook::Rejected.words("Priya").as_deref(), Some("Priya didn't send this"));
        assert_eq!(GuestLook::NotSent.words("Priya").as_deref(), Some("Not sent"));
        assert_eq!(GuestLook::Sent.words("Priya"), None, "a sent row is an ordinary message: nothing under it");
        let card = |look| Card {
            key: "s#a".into(),
            tag: "1:a".into(),
            id: "a".into(),
            share: "s".into(),
            guest: 1,
            author: "Alex Kim".into(),
            text: String::new(),
            digest: None,
            at: 0,
            look,
            ghost: false,
            notes: Vec::new(),
            shell: None,
            decided: None,
            by_role: false,
            declined: None,
            not_sent: None,
            threads: None,
        };
        assert_eq!(card(CardLook::Waiting).title(), "Alex Kim wants to send");
        let threads = Card { threads: Some("2 comment threads on a.md".to_owned()), ..card(CardLook::Waiting) };
        assert_eq!(threads.title(), "Alex Kim wants to send 2 comment threads on a.md");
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
        assert_eq!(revealed_name("\n\na  \u{202E}b\n"), "\\u{000A}\\u{000A}a \\u{0020}\\u{202E}b\\u{000A}", "a name keeps every line break, the last one too");
        assert_eq!(revealed_name(".env.example "), ".env.example\\u{0020}", "a space at the end is not the name without it");
        assert_eq!(revealed_name("  "), "\\u{0020}\\u{0020}", "a name of spaces is not empty");
        assert_eq!(revealed_name(" a b  c"), "\\u{0020}a b \\u{0020}c", "one space between words stays");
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
            '\u{180F}',
            '\u{2065}',
            '\u{FFF0}',
            '\u{FFF8}',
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
    fn a_typed_escape_and_a_real_hidden_character_are_told_apart_by_their_piece() {
        assert_eq!(revealed_pieces("a\u{200B}b"), vec![typed("a"), shown("\\u{200B}"), typed("b")]);
        assert_eq!(revealed_pieces("a\\u{200B}b"), vec![typed("a\\u{200B}b")], "the guest typed the backslash form: it is the guest's text");
        assert_eq!(revealed("a\\u{200B}b"), "a\\u{200B}b");
        assert_eq!(revealed_pieces("[40 blank lines]\nx"), vec![typed("[40 blank lines]\nx")], "a typed count is the guest's");
        assert_eq!(revealed_pieces(&format!("{}x", "\n".repeat(40))), vec![shown("[40 blank lines]"), typed("\nx")], "a real count is the card's");
        assert_eq!(revealed_pieces(""), Vec::<Piece>::new());
        let joined: String = revealed_pieces("run \u{200B}/clear\nnext\ta").iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined, revealed("run \u{200B}/clear\nnext\ta"));
    }

    #[test]
    fn a_word_that_starts_with_at_or_dollar_is_flagged_and_an_address_is_not() {
        assert_eq!(at_references("read @src/main.rs, then (@docs/a.md) and @~/notes."), ["@src/main.rs", "@docs/a.md", "@~/notes"]);
        assert!(at_references("mail alex@example.com or an @ alone or @!").is_empty());
        assert_eq!(at_references("@a @a"), ["@a"], "once");
        assert_eq!(at_references("read @\"my notes/a.md\", (@\"/etc/hosts\") and @'b c'"), ["@\"my notes/a.md\"", "@\"/etc/hosts\"", "@'b c'"]);
        assert_eq!(at_references("看。@\"my notes/a.md\"、@src/a.rs"), ["@\"my notes/a.md\"", "@src/a.rs"]);
        assert_eq!(at_references("read @docs/甲、乙.md。"), ["@docs/甲、乙.md"], "a file name can hold these");
        assert_eq!(at_references("看。@a.md、@b.md"), ["@a.md、@b.md", "@b.md"]);
        assert_eq!(at_references("@\"no end"), ["@\"no"]);
        assert!(at_references("a@\"b\" or @\"\" or \"@\"").is_empty());
        assert_eq!(dollar_words("run $deploy now, or $HOME/x and \"$_x\""), ["$deploy", "$HOME/x", "$_x"]);
        assert!(dollar_words("it costs $5 and $ alone and ${x} and $(ls)").is_empty());
        let notes = text_notes("read @a.txt and $deploy");
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("@a.txt") && notes[0].contains("file reference"), "{notes:?}");
        assert!(notes[1].contains("$deploy"), "{notes:?}");
        assert!(text_notes("a plain message").is_empty());
        let many = text_notes("@a @b @c @d");
        assert!(many[0].contains("@a, @b, @c and more") && !many[0].contains("@d"), "{many:?}");
    }

    #[test]
    fn a_word_that_mixes_latin_with_cyrillic_or_greek_is_flagged() {
        assert_eq!(mixed_alphabet_words("log in at p\u{0430}ypal now"), ["p\u{0430}ypal"]);
        assert_eq!(mixed_alphabet_words("h\u{03B5}llo and \u{043F}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442} and caf\u{e9}"), ["h\u{03B5}llo"], "pure Cyrillic and accented Latin are fine");
        assert!(mixed_alphabet_words("plain words, \u{3b1}\u{3b2}\u{3b3} and 42").is_empty());
        let notes = text_notes("p\u{0430}ypal");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("mixes alphabets"), "{notes:?}");
    }

    #[test]
    fn the_card_says_who_answered_and_names_an_agent_as_one() {
        let by = |kind: &str, name: &str| Decider { kind: kind.into(), name: name.into() };
        assert_eq!(decision_words(ProposalState::Approved, &by("person", "hayden")).as_deref(), Some("Approved by hayden"));
        assert_eq!(decision_words(ProposalState::Approved, &by("agent", "claude in Fix login (s-1)")).as_deref(), Some("Approved by agent claude in Fix login (s-1)"));
        assert_eq!(decision_words(ProposalState::Rejected, &by("unverified", "s-9")).as_deref(), Some("Rejected by s-9 (unverified caller)"));
        assert_eq!(decision_words(ProposalState::Approved, &by("agent", " ")).as_deref(), Some("Approved by an agent"));
        assert_eq!(decision_words(ProposalState::Waiting, &by("person", "x")), None);
        let approved: Proposal = serde_json::from_value(json!({ "id": "p", "guest": 1, "state": "approved", "decided_by": { "kind": "agent", "name": "claude in X (s-1)" } })).unwrap();
        assert_eq!(approved.decision_words().as_deref(), Some("Approved by agent claude in X (s-1)"));
        assert_eq!(proposal("q", 1, "waiting", "hi").decision_words(), None);
    }

    #[test]
    fn waiting_shell_output_is_noted_on_the_cards_that_wait_only() {
        assert_eq!(shell_note(0), None);
        assert!(shell_note(1).unwrap().contains("last shell command"));
        assert!(shell_note(3).unwrap().contains("last 3 shell commands"));
        assert!(shell_note(3).unwrap().len() < 80, "the card shows it on one line");
        let card = |look| Card {
            key: "s#a".into(),
            tag: "1:a".into(),
            id: "a".into(),
            share: "s".into(),
            guest: 1,
            author: "A".into(),
            text: String::new(),
            digest: None,
            at: 0,
            look,
            ghost: false,
            notes: vec!["x".into()],
            shell: None,
            decided: None,
            by_role: false,
            declined: None,
            not_sent: None,
            threads: None,
        };
        let cards = with_shell_note(vec![card(CardLook::Waiting), card(CardLook::Sent), card(CardLook::Gone)], 2);
        assert_eq!(cards.iter().map(|c| c.shell.is_some()).collect::<Vec<_>>(), [true, false, false]);
        assert!(cards.iter().all(|c| c.notes.len() == 1), "the text's own notes stay as they were");
        assert_eq!(with_shell_note(vec![card(CardLook::Waiting)], 0)[0].shell, None);
    }

    #[test]
    fn a_host_card_carries_the_notes_for_its_text_and_who_approved_it() {
        let share = share_with(
            "allowed",
            "allowed",
            json!([
                { "id": "a", "guest": 1, "author_name": "Alex", "text": "read @a.txt", "at": 5, "state": "waiting" },
                { "id": "b", "guest": 1, "author_name": "Alex", "text": "fine", "at": 6, "state": "approved", "decided_by": { "kind": "agent", "name": "claude in X (s-1)" } },
            ]),
        );
        let cards = host_cards(&share, &HashSet::new(), no_row);
        assert_eq!(cards.len(), 2);
        assert!(cards[0].notes[0].contains("@a.txt"), "{:?}", cards[0].notes);
        assert_eq!((cards[1].look, cards[1].decided.as_deref()), (CardLook::Sent, Some("Approved by agent claude in X (s-1)")));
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
            proposal("d", 3, "dropped", ""),
        ];
        let rows = guest_rows("local/sj-1", &all, false, &HashSet::new(), no_row);
        let looks: Vec<(&str, GuestLook)> = rows.iter().map(|r| (r.id.as_str(), r.look)).collect();
        assert_eq!(looks, [("w", GuestLook::Waiting), ("o", GuestLook::Waiting), ("r", GuestLook::Rejected), ("s", GuestLook::Sent), ("n", GuestLook::NotSent)]);
        assert_eq!((rows[0].mine, rows[1].mine), (true, false));
        assert_eq!((rows[1].guest, rows[1].name.as_str()), (3, "Alex Kim"), "each row names its author, for the name line over it");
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
    fn the_card_shows_the_guests_words_with_the_digest_of_what_the_agent_gets_and_warns_about_them() {
        let share = share_with(
            "allowed",
            "allowed",
            json!([
                { "id": "a", "guest": 1, "author_name": "Alex", "text": "read @a.txt", "sent": "\u{200B}<guest name=\"Alex\">\nread @a.txt\n</guest>", "digest": "d-sent", "at": 5, "state": "waiting" },
                { "id": "b", "guest": 1, "author_name": "Alex", "text": "older daemon", "digest": "d-text", "at": 6, "state": "waiting" },
            ]),
        );
        let cards = host_cards(&share, &HashSet::new(), no_row);
        assert_eq!((cards[0].text.as_str(), cards[0].digest.as_deref()), ("read @a.txt", Some("d-sent")), "the words alone, never the block the agent gets");
        assert!(cards[0].notes.iter().any(|note| note.contains("@a.txt")), "the warnings read the guest's words: {:?}", cards[0].notes);
        assert_eq!((cards[1].text.as_str(), cards[1].digest.as_deref()), ("older daemon", Some("d-text")), "an older daemon sends no sent text: the same words");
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
            notes: Vec::new(),
            shell: None,
            decided: None,
            by_role: false,
            declined: None,
            not_sent: None,
            threads: None,
        };
        let held = vec![card("a", CardLook::Waiting), card("b", CardLook::Waiting), card("c", CardLook::Waiting)];
        let fresh = vec![card("b", CardLook::Waiting), card("c", CardLook::Waiting), card("d", CardLook::Waiting)];
        let off = holding(fresh.clone(), &held, false, |_| true);
        assert_eq!(off.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d"], "with the pointer away the slot collapses");
        let on = holding(fresh.clone(), &held, true, |_| true);
        assert_eq!(on.iter().map(|c| (c.id.as_str(), c.ghost)).collect::<Vec<_>>(), [("a", true), ("b", false), ("c", false), ("d", false)], "a stays as a copy, d comes last");
        let again = holding(fresh.clone(), &on, true, |_| true);
        assert_eq!(again, on, "holding is stable");
        assert_eq!(holding(fresh.clone(), &on, true, |_| false), fresh, "a copy goes when nothing keeps it, also under the pointer");
        let approved = vec![card("a", CardLook::Sent), card("b", CardLook::Waiting)];
        assert_eq!(holding(approved.clone(), &held[..2], true, |_| false), approved, "the message that went out takes its copy's place");
        let sent = vec![card("b", CardLook::Sent), card("c", CardLook::Waiting)];
        let answered = holding(sent, &held[1..], true, |_| true);
        assert!(answered[0].ghost && answered[0].look == CardLook::Waiting, "an approved card holds its place as the card it was, not as the smaller stand-in");
    }
}
