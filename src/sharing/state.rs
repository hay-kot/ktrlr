//! The shares of every machine, as the daemon lists them and `share.changed` keeps them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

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

impl Guest {
    /// The one or two letters of the guest's tile.
    pub fn initials(&self) -> String {
        let letters: String = self.name.split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric())).take(2).collect();
        if letters.is_empty() { "?".to_owned() } else { letters.to_uppercase() }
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
            self.items.insert(share.qualified_id(), share);
        }
        self.announced.retain(|(id, _)| self.items.contains_key(id));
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
    fn initials_come_from_the_first_two_words() {
        let guest = |name: &str| Guest { id: 1, name: name.into(), state: GuestState::Allowed, words: Vec::new() };
        assert_eq!(guest("Alex Kim").initials(), "AK");
        assert_eq!(guest("sam").initials(), "S");
        assert_eq!(guest("   ").initials(), "?");
        assert_eq!(guest("Ann Marie Jones").initials(), "AM");
    }
}
