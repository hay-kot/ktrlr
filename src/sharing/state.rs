//! The shares of every machine, as the daemon lists them and `share.changed` keeps them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::proposals::{Proposal, ProposalState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareState {
    Pending,
    Live,
    Ended,
    #[serde(other)]
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestState {
    Requesting,
    Allowed,
    Lost,
    Left,
    Denied,
    Removed,
    #[serde(other)]
    #[default]
    Unknown,
}

impl GuestState {
    /// A guest who left, was removed or was turned away: nothing they proposed can be sent any more.
    pub fn is_gone(self) -> bool {
        matches!(self, GuestState::Left | GuestState::Removed | GuestState::Denied)
    }

    /// The words a guest row shows next to the name.
    pub fn words(self) -> &'static str {
        match self {
            GuestState::Requesting => "waiting for you",
            GuestState::Allowed => "in",
            GuestState::Lost => "connection lost",
            GuestState::Left => "left",
            GuestState::Denied => "turned away",
            GuestState::Removed => "removed",
            GuestState::Unknown => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Guest {
    pub id: u8,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: GuestState,
    #[serde(default)]
    pub words: Vec<String>,
}

/// The most characters of a guest's name or word that any screen shows. The daemon already cleans names; a long one still must not fill a card.
pub const NAME_LIMIT: usize = 40;

/// Characters that draw nothing or turn the text around them (Unicode category Cf and the line and paragraph separators): a bidi
/// override or a zero-width space would let a guest's name pass for another's wherever the host decides whether to let them in.
pub fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// Text a guest chose, as every screen draws it: no control or invisible characters, at most `NAME_LIMIT` characters, trimmed.
pub fn clean_text(raw: &str) -> String {
    cleaned(raw, NAME_LIMIT)
}

/// The most characters of an error's words that a screen shows.
pub const MESSAGE_LIMIT: usize = 300;

/// `clean_text` for an error's words, which are longer than a name: the host and the transport write them.
pub fn clean_message(raw: &str) -> String {
    cleaned(raw, MESSAGE_LIMIT)
}

fn cleaned(raw: &str, limit: usize) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control() && !is_invisible(*c)).take(limit).collect();
    clean.trim().to_owned()
}

/// The one or two letters of a name's tile.
pub fn initials_of(name: &str) -> String {
    let letters: String = clean_text(name).split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric())).take(2).collect();
    if letters.is_empty() { "?".to_owned() } else { letters.to_uppercase() }
}

/// `clean_text` of a name, or "A guest" when nothing is left.
pub fn shown_name(raw: &str) -> String {
    let clean = clean_text(raw);
    if clean.is_empty() { "A guest".to_owned() } else { clean }
}

impl Guest {
    /// The name every screen shows for this guest.
    pub fn shown_name(&self) -> String {
        shown_name(&self.name)
    }

    /// The check words as the toast says them: "amber-tiger". Empty when the guest has none.
    pub fn shown_words(&self) -> String {
        self.words.iter().map(|w| clean_text(w)).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
    }

    /// The line under a guest who asks: the words they read out, as the toast gives them.
    pub fn words_line(&self) -> String {
        format!("Words: {}", self.shown_words())
    }

    /// The one or two letters of the guest's tile.
    pub fn initials(&self) -> String {
        initials_of(&self.name)
    }
}

/// One hosted share, as `ShareView` has it on the wire.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Share {
    /// The app's id for it: bare on this computer, `box/sh-1a2b3c4d` on another.
    pub id: String,
    #[serde(default)]
    pub machine: String,
    pub session: String,
    pub agent: String,
    #[serde(default)]
    pub state: ShareState,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
    /// Milliseconds the code had left on the host's clock when the daemon sent this view. `anchored` turns it into `code_deadline`.
    #[serde(default)]
    pub code_expires_in_ms: Option<u64>,
    /// When the code runs out on this app's monotonic clock: the host's wall clock may differ from this computer's, so the countdown
    /// never compares the two.
    #[serde(skip)]
    pub code_deadline: Option<Instant>,
    #[serde(default)]
    pub ends_at: Option<u64>,
    #[serde(default)]
    pub history: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub guests: Vec<Guest>,
    #[serde(default)]
    pub proposals: Vec<super::proposals::Proposal>,
}

impl Share {
    /// The share with its code's deadline counted from `arrived`, the moment its view reached this app.
    pub fn anchored(mut self, arrived: Instant) -> Self {
        self.code_deadline = self.code_expires_in_ms.map(|ms| arrived + Duration::from_millis(ms));
        self
    }

    /// The time the code has left at `now`: none when it has no expiry, zero once it ran out.
    pub fn code_left(&self, now: Instant) -> Option<Duration> {
        self.code_deadline.map(|deadline| deadline.saturating_duration_since(now))
    }

    /// The id the `share.*` ops take: always with its machine, so a call never depends on which machine is the default.
    pub fn qualified_id(&self) -> String {
        qualify(&self.machine, &self.id)
    }

    pub fn is_over(&self) -> bool {
        self.state == ShareState::Ended
    }

    pub fn allowed(&self) -> impl Iterator<Item = &Guest> {
        self.guests.iter().filter(|g| g.state == GuestState::Allowed)
    }

    pub fn guest(&self, id: u8) -> Option<&Guest> {
        self.guests.iter().find(|g| g.id == id)
    }
}

/// `local/sh-1`, `box/sh-1`: an id that already names a machine stays as it is.
pub fn qualify(machine: &str, id: &str) -> String {
    if id.contains('/') { id.to_owned() } else { format!("{}/{id}", if machine.is_empty() { "local" } else { machine }) }
}

/// A guest who asks to get in: what the host's toast says.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinRequest {
    pub share: String,
    pub guest: u8,
    pub name: String,
    pub words: Vec<String>,
    pub agent: String,
}

/// Every machine's shares, by qualified id.
#[derive(Debug, Default)]
pub struct Shares {
    items: BTreeMap<String, Share>,
    /// The guests who are asking and already raised a toast, so a repeat of the same request is not a second toast. A guest who
    /// stopped asking leaves it, and so does every guest of a share that ended or left the list: it never outgrows the open requests.
    announced: BTreeSet<(String, u8)>,
    /// The proposals that were waiting when their guest left or was removed, as (share, proposal key): the host's card for one stays,
    /// faded. The daemon marks such a proposal withdrawn, the same word as a guest taking its own back, so only the change from
    /// waiting in the same view that shows the guest gone tells them apart.
    left_waiting: BTreeSet<(String, String)>,
    requests: Vec<JoinRequest>,
    /// False until `share.list` answers once.
    pub loaded: bool,
    /// How many times the shares changed.
    pub changes: u64,
}

impl Shares {
    /// Takes one machine's share as `share.changed` or `share.show` has it.
    pub fn apply(&mut self, view: &Value) {
        let Ok(share) = serde_json::from_value::<Share>(view.clone()) else { return };
        let share = share.anchored(Instant::now());
        self.note_requests(&share);
        self.note_proposals(&share);
        self.items.insert(share.qualified_id(), share);
        self.changes += 1;
    }

    /// Takes the answer of `share.list`: the shares of every machine that answered replace what the app held of it, and the
    /// shares of a machine that did not answer stay.
    pub fn replace(&mut self, listed: &Value) {
        let shares: Vec<Share> = listed["shares"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
        let mut answered: BTreeSet<String> = listed["machines"].as_array().into_iter().flatten().filter(|m| m["state"] == "connected").filter_map(|m| m["name"].as_str().map(str::to_owned)).collect();
        answered.insert("local".to_owned());
        answered.extend(shares.iter().map(|s| machine_of(s).to_owned()));
        self.items.retain(|_, share| !answered.contains(machine_of(share)));
        let arrived = Instant::now();
        for share in shares {
            let share = share.anchored(arrived);
            self.note_requests(&share);
            self.note_proposals(&share);
            self.items.insert(share.qualified_id(), share);
        }
        self.announced.retain(|(id, _)| self.items.contains_key(id));
        self.left_waiting.retain(|(id, _)| self.items.contains_key(id));
        self.loaded = true;
        self.changes += 1;
    }

    fn note_requests(&mut self, share: &Share) {
        let id = share.qualified_id();
        let asking: Vec<&Guest> = if share.is_over() { Vec::new() } else { share.guests.iter().filter(|g| g.state == GuestState::Requesting).collect() };
        self.announced.retain(|(announced, guest)| *announced != id || asking.iter().any(|g| g.id == *guest));
        for guest in asking {
            if self.announced.insert((id.clone(), guest.id)) {
                self.requests.push(JoinRequest { share: id.clone(), guest: guest.id, name: guest.name.clone(), words: guest.words.clone(), agent: share.agent.clone() });
            }
        }
    }

    fn note_proposals(&mut self, share: &Share) {
        let id = share.qualified_id();
        let was_waiting = |key: &str| self.items.get(&id).is_some_and(|old| old.proposals.iter().any(|p| p.key() == key && p.state == ProposalState::Waiting));
        let left: Vec<String> =
            share.proposals.iter().filter(|p| p.state == ProposalState::Withdrawn && share.guest(p.guest).is_some_and(|g| g.state.is_gone()) && was_waiting(&p.key())).map(Proposal::key).collect();
        self.left_waiting.retain(|(owner, key)| *owner != id || share.proposals.iter().any(|p| p.key() == *key));
        self.left_waiting.extend(left.into_iter().map(|key| (id.clone(), key)));
    }

    /// Whether a proposal was withdrawn because its guest left, so the host's card for it stays.
    pub fn left_with_waiting(&self, share: &str, proposal_key: &str) -> bool {
        self.left_waiting.contains(&(share.to_owned(), proposal_key.to_owned()))
    }

    /// The requests that came since the last call, oldest first.
    pub fn take_requests(&mut self) -> Vec<JoinRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn get(&self, qualified_id: &str) -> Option<&Share> {
        self.items.get(qualified_id)
    }

    /// The share of one conversation that has not ended, the newest if there are several.
    pub fn of_conversation(&self, session: &str, agent: &str) -> Option<&Share> {
        self.items.values().filter(|s| !s.is_over() && s.session == session && s.agent == agent).max_by_key(|s| s.created_at)
    }

    /// Whether a guest of a share still waits for an answer.
    pub fn is_requesting(&self, share: &str, guest: u8) -> bool {
        self.get(share).and_then(|s| s.guest(guest)).is_some_and(|g| g.state == GuestState::Requesting)
    }
}

fn machine_of(share: &Share) -> &str {
    if share.machine.is_empty() { "local" } else { &share.machine }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn view(id: &str, machine: &str, session: &str, guests: Value) -> Value {
        json!({ "id": id, "machine": machine, "session": session, "agent": "claude", "state": "pending", "history": true, "created_at": 10, "guests": guests })
    }

    fn requesting(id: u8, name: &str) -> Value {
        json!({ "id": id, "name": name, "state": "requesting", "words": ["lemon", "orbit"] })
    }

    #[test]
    fn a_share_is_known_by_its_machine_and_its_id() {
        let mut shares = Shares::default();
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        shares.apply(&view("box/sh-1", "box", "box/s-9", json!([])));
        assert_eq!(shares.get("local/sh-1").map(Share::qualified_id).as_deref(), Some("local/sh-1"));
        assert_eq!(shares.get("box/sh-1").map(Share::qualified_id).as_deref(), Some("box/sh-1"));
        assert_eq!(shares.of_conversation("box/s-9", "claude").map(|s| s.machine.as_str()), Some("box"));
        assert!(shares.of_conversation("s-9", "claude").is_none(), "a conversation on box is not this computer's");
    }

    #[test]
    fn a_guest_who_asks_is_news_once_even_when_the_daemon_repeats_it() {
        let mut shares = Shares::default();
        shares.apply(&view("sh-1", "local", "s-1", json!([requesting(1, "Alex")])));
        shares.apply(&view("sh-1", "local", "s-1", json!([requesting(1, "Alex")])));
        let news = shares.take_requests();
        assert_eq!(news, [JoinRequest { share: "local/sh-1".into(), guest: 1, name: "Alex".into(), words: vec!["lemon".into(), "orbit".into()], agent: "claude".into() }]);
        assert!(shares.take_requests().is_empty());
        shares.replace(&json!({ "shares": [view("sh-1", "local", "s-1", json!([requesting(1, "Alex")]))], "machines": [] }));
        assert!(shares.take_requests().is_empty(), "a reconnect does not ask again");
    }

    #[test]
    fn a_guest_who_lost_the_connection_and_asks_again_is_news_again() {
        let mut shares = Shares::default();
        let guest = |state: &str| json!([{ "id": 1, "name": "Alex", "state": state, "words": ["lemon", "orbit"] }]);
        shares.apply(&view("sh-1", "local", "s-1", guest("requesting")));
        assert_eq!(shares.take_requests().len(), 1);
        shares.apply(&view("sh-1", "local", "s-1", guest("lost")));
        assert!(shares.take_requests().is_empty(), "losing the connection asks nothing");
        shares.apply(&view("sh-1", "local", "s-1", guest("requesting")));
        assert_eq!(shares.take_requests().len(), 1, "asking again raises a new toast");
        shares.apply(&view("sh-1", "local", "s-1", guest("requesting")));
        assert!(shares.take_requests().is_empty(), "a repeat of the same ask does not");
    }

    #[test]
    fn the_announced_guests_never_outgrow_the_open_requests() {
        let mut shares = Shares::default();
        for n in 0..50 {
            let id = format!("sh-{n}");
            shares.apply(&view(&id, "local", "s-1", json!([requesting(1, "Alex"), requesting(2, "Sam")])));
            shares.apply(&view(&id, "local", "s-1", json!([requesting(2, "Sam")])));
            let mut ended = view(&id, "local", "s-1", json!([requesting(2, "Sam")]));
            ended["state"] = json!("ended");
            shares.apply(&ended);
        }
        assert!(shares.announced.is_empty(), "an ended share and a guest who left hold nothing: {:?}", shares.announced.len());
        shares.apply(&view("box/sh-9", "box", "box/s-1", json!([requesting(1, "Alex")])));
        assert_eq!(shares.announced.len(), 1);
        shares.replace(&json!({ "shares": [], "machines": [{ "name": "box", "state": "connected" }] }));
        assert!(shares.announced.is_empty(), "a share the list no longer has holds nothing");
    }

    #[test]
    fn the_code_runs_out_on_the_apps_clock_from_the_time_the_host_said_it_had_left() {
        let arrived = Instant::now();
        let mut raw = view("sh-1", "local", "s-1", json!([]));
        raw["code_expires_in_ms"] = json!(90_000);
        let share = serde_json::from_value::<Share>(raw).unwrap().anchored(arrived);
        assert_eq!(share.code_left(arrived), Some(Duration::from_secs(90)));
        assert_eq!(share.code_left(arrived + Duration::from_secs(30)), Some(Duration::from_secs(60)));
        assert_eq!(share.code_left(arrived + Duration::from_secs(200)), Some(Duration::ZERO), "past the deadline there is nothing left");
        let no_expiry = serde_json::from_value::<Share>(view("sh-2", "local", "s-1", json!([]))).unwrap().anchored(arrived);
        assert_eq!(no_expiry.code_left(arrived), None);
    }

    #[test]
    fn a_request_that_waits_when_the_app_starts_is_news() {
        let mut shares = Shares::default();
        shares.replace(&json!({ "shares": [view("box/sh-2", "box", "box/s-1", json!([requesting(2, "Sam")]))], "machines": [{ "name": "box", "state": "connected" }] }));
        let news = shares.take_requests();
        assert_eq!(news.len(), 1);
        assert_eq!(news[0].share, "box/sh-2");
        assert!(shares.is_requesting("box/sh-2", 2));
    }

    #[test]
    fn a_list_keeps_the_shares_of_a_machine_that_did_not_answer() {
        let mut shares = Shares::default();
        shares.apply(&view("box/sh-1", "box", "box/s-1", json!([])));
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        shares.replace(&json!({ "shares": [], "machines": [{ "name": "box", "state": "unreachable" }] }));
        assert!(shares.get("box/sh-1").is_some());
        assert!(shares.get("local/sh-1").is_none(), "this computer answered with none");
    }

    #[test]
    fn an_ended_share_is_not_the_conversations_share_and_the_newest_wins() {
        let mut shares = Shares::default();
        let mut ended = view("sh-1", "local", "s-1", json!([]));
        ended["state"] = json!("ended");
        shares.apply(&ended);
        assert!(shares.of_conversation("s-1", "claude").is_none());
        let mut newer = view("sh-2", "local", "s-1", json!([]));
        newer["created_at"] = json!(20);
        shares.apply(&view("sh-3", "local", "s-1", json!([])));
        shares.apply(&newer);
        assert_eq!(shares.of_conversation("s-1", "claude").map(|s| s.id.as_str()), Some("sh-2"));
    }

    #[test]
    fn a_proposal_withdrawn_as_its_guest_left_is_told_apart_from_one_the_guest_took_back() {
        let mut shares = Shares::default();
        let with = |first: &str, a: &str, b: &str| {
            let guests = json!([{ "id": 1, "name": "Alex", "state": first }, { "id": 2, "name": "Sam", "state": "allowed" }]);
            let mut raw = view("sh-1", "local", "s-1", guests);
            raw["proposals"] = json!([{ "id": "a", "guest": 1, "text": "x", "state": a }, { "id": "b", "guest": 2, "text": "y", "state": b }]);
            raw
        };
        shares.apply(&with("allowed", "waiting", "waiting"));
        shares.apply(&with("left", "withdrawn", "withdrawn"));
        assert!(shares.left_with_waiting("local/sh-1", "1:a"), "it waited, then its guest left: the card stays");
        assert!(!shares.left_with_waiting("local/sh-1", "2:b"), "Sam is still in: that was Sam's own Withdraw");
        shares.apply(&with("left", "withdrawn", "withdrawn"));
        assert!(shares.left_with_waiting("local/sh-1", "1:a"), "the daemon repeating the view keeps it");
        let mut fresh = Shares::default();
        fresh.apply(&with("left", "withdrawn", "withdrawn"));
        assert!(!fresh.left_with_waiting("local/sh-1", "1:a"), "an app that never saw it waiting has no card to keep");
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        assert!(!shares.left_with_waiting("local/sh-1", "1:a"), "a proposal the daemon trimmed leaves nothing behind");
    }

    #[test]
    fn initials_come_from_the_first_two_words() {
        let guest = |name: &str| Guest { id: 1, name: name.into(), state: GuestState::Allowed, words: Vec::new() };
        assert_eq!(guest("Alex Kim").initials(), "AK");
        assert_eq!(guest("sam").initials(), "S");
        assert_eq!(guest("   ").initials(), "?");
        assert_eq!(guest("Ann Marie Jones").initials(), "AM");
        assert_eq!(guest("\u{202e}\u{200b}Alex Kim").initials(), "AK", "invisible characters are not a name's first letter");
    }

    #[test]
    fn a_guests_name_and_words_are_cleaned_in_one_place() {
        let guest = Guest { id: 1, name: "Al\u{202e}ex\u{200b}".into(), state: GuestState::Requesting, words: vec!["le\u{200d}mon".into(), "\u{202e}orbit".into(), "\u{200b}".into()] };
        assert_eq!(guest.shown_name(), "Alex");
        assert_eq!(guest.shown_words(), "lemon-orbit");
        assert_eq!(Guest { name: "\u{200b}  ".into(), ..guest.clone() }.shown_name(), "A guest");
        assert_eq!(Guest { name: "x".repeat(100), ..guest }.shown_name().chars().count(), NAME_LIMIT);
    }
}
