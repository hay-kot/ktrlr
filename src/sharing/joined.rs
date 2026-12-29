//! The shared conversations this computer joined as a guest, as the daemon lists them and `share.joined.changed` keeps them. The rows of
//! a joined conversation are held as a conversation in `daemon.rs` (under `conversation_session`), so the conversation view draws them
//! with its own rows. The app holds no sharing logic of its own: every change goes through the `share.*` ops.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::state::{Role, clean_text, qualify};

/// How long the line that says the host changed the guest's role stays in the bar.
pub const ROLE_NOTE_SHOWN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinedState {
    Pairing,
    Waiting,
    Live,
    Offline,
    Ended,
    Failed,
    #[serde(other)]
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Stopped,
    Expired,
    ConversationClosed,
    SharingOff,
    HostShutdown,
    Removed,
    Denied,
    Left,
    HostUnreachable,
    #[serde(other)]
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Path {
    pub direct: bool,
    #[serde(default)]
    pub rtt_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Ended {
    #[serde(default)]
    pub reason: EndReason,
    /// Milliseconds since the Unix epoch, on this computer's clock.
    #[serde(default)]
    pub at: u64,
}

/// Someone who types in a joined share (`JoinedView::typists`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JoinedTypist {
    pub id: u8,
    pub name: String,
}

/// One joined share, as `JoinedView` has it on the wire, without its rows.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct JoinedView {
    pub id: String,
    #[serde(default)]
    pub machine: String,
    #[serde(default)]
    pub state: JoinedState,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub words: Option<Vec<String>>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub ends_at: Option<u64>,
    #[serde(default)]
    pub working: bool,
    #[serde(default)]
    pub path: Option<Path>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub ended: Option<Ended>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub proposals: Vec<super::proposals::Proposal>,
    /// What the host lets this guest do. Absent before the welcome, and from a host that has no roles.
    #[serde(default)]
    pub role: Option<Role>,
    /// What the guest may send, as words (`propose`). The composer draws from this, never from the role's name.
    #[serde(default)]
    pub can: Vec<String>,
    /// The names of the others typing now: never this guest's own.
    #[serde(default)]
    pub typing: Vec<String>,
    /// The same people with their places: 0 the host, a guest from 1. Empty from a daemon older than the field.
    #[serde(default)]
    pub typists: Vec<JoinedTypist>,
    /// What the session is called on the host. Absent from an older host.
    #[serde(default)]
    pub session_name: Option<String>,
    /// What the share holds, as the words of `tree::Part`. Empty from an older host, whose shares hold all this app shows.
    #[serde(default)]
    pub parts: Vec<String>,
    /// Counts the changes of the list of documents.
    #[serde(default)]
    pub documents_revision: u64,
    /// Counts the changes of the tasks: the list, a text or a comment.
    #[serde(default)]
    pub tasks_revision: u64,
    /// Counts the changes of the diff's list and of the files the guest's daemon holds.
    #[serde(default)]
    pub diff_revision: u64,
    /// The chat lines this guest may read, oldest first.
    #[serde(default)]
    pub chat: Vec<super::chat::ChatLine>,
    /// This guest's place in the share, from the welcome: the chat line it sent has this `from`.
    #[serde(default)]
    pub you: Option<u8>,
    #[serde(default)]
    pub role_note: Option<String>,
    /// When the guest's daemon made the note, on its clock. The app times the note from when it saw it (`role_note_seen`), since that
    /// daemon may be on another machine.
    #[serde(default)]
    pub role_note_at: Option<u64>,
    /// When this app first saw this note.
    #[serde(skip)]
    pub role_note_seen: Option<Instant>,
    /// Who answers the host's agent. Absent from an older host, and for an agent that never asks.
    #[serde(default)]
    pub level: Option<super::commands::Level>,
    /// Why the host did not take this guest's last answer, in the host's words.
    #[serde(default)]
    pub answer_note: Option<String>,
}

impl JoinedView {
    /// Whether the guest may suggest messages. A host that sent no role and no list is an older one: its guests always could.
    pub fn can_propose(&self) -> bool {
        self.can.iter().any(|can| can == "propose") || (self.role.is_none() && self.can.is_empty())
    }

    /// Whether the guest's messages go straight to the host's agent, with no approval. Only the list says so.
    pub fn can_send(&self) -> bool {
        self.can.iter().any(|can| can == "send")
    }

    /// Whether the guest may ask the host's agent to stop. Only the list says so.
    pub fn can_stop(&self) -> bool {
        self.can.iter().any(|can| can == "stop")
    }

    /// Whether the guest may answer the host's agent. Only the list says so.
    pub fn can_answer(&self) -> bool {
        self.can.iter().any(|can| can == "answer")
    }

    /// Whether the guest's typing reaches the host. Only the list says so: no older host is assumed to take it.
    pub fn can_type(&self) -> bool {
        self.can.iter().any(|can| can == "typing")
    }

    /// Whether the guest may write chat. Only the list says so: an older host's guest cannot.
    pub fn can_chat(&self) -> bool {
        self.can.iter().any(|can| can == super::chat::CAN)
    }

    /// Whether the host has comment threads that this guest reads. Only the list says so.
    pub fn can_read_threads(&self) -> bool {
        self.can.iter().any(|can| can == "read_threads")
    }

    /// Whether the guest may comment on documents. Only the list says so: an older host takes none.
    pub fn can_comment(&self) -> bool {
        self.can.iter().any(|can| can == "comment")
    }

    /// Whether the guest may give the threads to the host's agent. Only the list says so.
    pub fn can_send_threads(&self) -> bool {
        self.can.iter().any(|can| can == "send_threads")
    }

    /// The words of the host's change of this guest's role, until `ROLE_NOTE_SHOWN` has passed at `now`.
    pub fn shown_role_note(&self, now: Instant) -> Option<String> {
        let (note, seen) = (self.role_note.as_deref()?, self.role_note_seen?);
        let note = clean_text(note);
        (now.saturating_duration_since(seen) < ROLE_NOTE_SHOWN && !note.is_empty()).then_some(note)
    }

    /// How long the note has left at `now`, for the timer that takes it off the bar.
    pub fn role_note_left(&self, now: Instant) -> Option<Duration> {
        let seen = self.role_note_seen.filter(|_| self.role_note.is_some())?;
        ROLE_NOTE_SHOWN.checked_sub(now.saturating_duration_since(seen)).filter(|left| !left.is_zero())
    }

    /// The view with its note timed from `now` when it carries a note the view before it did not.
    fn with_note_timed(mut self, before: Option<&JoinedView>, now: Instant) -> JoinedView {
        let new_note = self.role_note_at.is_some() && before.is_none_or(|before| before.role_note_at != self.role_note_at);
        self.role_note_seen = if new_note { Some(now) } else { before.and_then(|before| before.role_note_seen) };
        self
    }

    /// The id the `share.*` ops take: always with its machine.
    pub fn qualified_id(&self) -> String {
        qualify(&self.machine, &self.id)
    }

    pub fn is_over(&self) -> bool {
        matches!(self.state, JoinedState::Ended | JoinedState::Failed)
    }

    /// The host's name as every screen shows it: cleaned, or "the host" while the welcome has not come.
    pub fn session_title(&self) -> String {
        self.session_name.as_deref().map(super::state::clean_message).filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "Shared conversation".to_owned())
    }

    /// An older host names no parts and has the three that came first. Documents and tasks came later, so a host that has them says so.
    pub fn has_part(&self, word: &str) -> bool {
        (self.parts.is_empty() && !matches!(word, "documents" | "diff" | "tasks")) || self.parts.iter().any(|part| part == word)
    }

    pub fn host_name(&self) -> String {
        self.host.as_deref().map(clean_text).filter(|name| !name.is_empty()).unwrap_or_else(|| "the host".to_owned())
    }

    pub fn agent_name(&self) -> String {
        self.agent.as_deref().map(clean_text).filter(|name| !name.is_empty()).unwrap_or_else(|| "agent".to_owned())
    }

    /// The first letter of the host's name, for the header's avatar.
    pub fn host_initial(&self) -> String {
        self.host.as_deref().map(clean_text).and_then(|name| name.chars().find(|c| c.is_alphanumeric())).map_or_else(|| "?".to_owned(), |c| c.to_uppercase().to_string())
    }

    /// "direct, 12 ms" or "relayed", once a path is chosen.
    pub fn path_words(&self) -> Option<String> {
        self.path.map(|path| if path.direct { format!("direct, {} ms", path.rtt_ms) } else { "relayed".to_owned() })
    }

    /// "10:41"-style words for why the share ended, or none while it has not.
    pub fn ended_words(&self, clock: impl Fn(u64) -> String) -> Option<String> {
        let ended = self.ended?;
        let host = self.host_name();
        let at = clock(ended.at);
        Some(match ended.reason {
            EndReason::Stopped => format!("{host} stopped sharing at {at}"),
            EndReason::Denied => format!("{host} didn't let you in"),
            EndReason::HostUnreachable => format!("Lost the connection to {host} at {at}"),
            EndReason::Left => format!("You left at {at}"),
            EndReason::Expired => format!("The share ran out of time at {at}"),
            EndReason::ConversationClosed => format!("{host} closed the conversation at {at}"),
            EndReason::SharingOff => format!("{host} turned sharing off at {at}"),
            EndReason::HostShutdown => format!("{host} stopped ktrlr at {at}"),
            EndReason::Removed => format!("{host} removed you at {at}"),
            EndReason::Other => format!("The share ended at {at}"),
        })
    }

    /// "ends in 58 min" while the share has a time limit that has not run out. The host's clock may differ from this computer's by a
    /// few minutes: the line is a guide, not a countdown.
    pub fn ends_in_words(&self, now_ms: u64) -> Option<String> {
        let left = self.ends_at?.saturating_sub(now_ms) / 60_000;
        Some(match left {
            0 => "ends in under a minute".to_owned(),
            1..=119 => format!("ends in {left} min"),
            _ => format!("ends in {} h", left / 60),
        })
    }
}

#[derive(Debug)]
struct Entry {
    view: JoinedView,
    /// The revision of the rows the conversation holds. None until the first read of `share.joined` answered.
    rows_revision: Option<u64>,
    /// Rows that came while the read was on its way: they apply on top of its answer.
    pending: Vec<Value>,
    /// `Joined::moves` when this came. A list only removes entries that came before it was asked for.
    born: u64,
    /// `Joined::moves` when an event or a list last moved this. A list only changes entries that did not move since it was asked for.
    moved: u64,
    /// The stamp of the last gap in the machine's events: rows may be missing until a read that started after it.
    missed: Option<u64>,
    /// Counts the events and lists that moved the view. A read that started before the latest one is stale.
    stamp: u64,
    /// Counts the documents that came or changed, and the gaps that may have lost such news.
    document_news: u64,
    /// Counts the changes of its threads, and the same gaps.
    thread_news: u64,
    /// Counts the changes of the diff's list and of its files the host sent, and the same gaps.
    diff_news: u64,
}

impl Entry {
    /// Ended and failed are final: a view that says the share is live again came late and is dropped.
    fn take(&mut self, view: JoinedView) {
        if self.view.is_over() && !view.is_over() {
            return;
        }
        self.view = view.with_note_timed(Some(&self.view), Instant::now());
    }
}

/// The most rows kept while a read is on its way.
const PENDING_LIMIT: usize = 2000;

/// What a `share.row` event does to the held conversation.
#[derive(Debug, PartialEq)]
pub enum RowAction {
    Apply,
    Held,
    Unknown,
}

#[derive(Debug, Default)]
pub struct Joined {
    items: BTreeMap<String, Entry>,
    /// How many times a joined share changed.
    pub changes: u64,
    /// `share.list` answered at least once. Until then a missing share may only not have been listed yet.
    pub listed: bool,
    /// How many views came, from events and lists.
    moves: u64,
}

/// The agent name a joined share's rows are held under. It is fixed: the host's agent name arrives later (at Welcome) and a key that
/// follows it would leave the rows of the first one behind.
pub const CONVERSATION_AGENT: &str = "joined";

/// The session id the conversation view holds a joined share's rows under. It names no real session, and its `:` keeps it from naming a machine.
pub fn conversation_session(qualified_id: &str) -> String {
    format!("{SESSION_PREFIX}{qualified_id}")
}

const SESSION_PREFIX: &str = "joined:";

/// Whether `machine`, the machine part of a conversation's session, stands for the host of a joined share: a computer this one cannot reach.
pub fn is_hosts_machine(machine: &str) -> bool {
    machine.starts_with(SESSION_PREFIX)
}

impl Joined {
    /// Takes one view as `share.joined.changed` or `share.joined` has it. Answers the id when its rows must be read: a new revision came.
    pub fn apply(&mut self, machine: &str, view: &Value) -> Option<String> {
        let mut view: JoinedView = serde_json::from_value(view.clone()).ok()?;
        if view.machine.is_empty() {
            view.machine = machine.to_owned();
        }
        let id = view.qualified_id();
        let entry = self.items.entry(id.clone()).or_insert_with(|| Entry {
            view: view.clone().with_note_timed(None, Instant::now()),
            rows_revision: None,
            pending: Vec::new(),
            born: 0,
            moved: 0,
            missed: None,
            stamp: 0,
            document_news: 0,
            thread_news: 0,
            diff_news: 0,
        });
        self.moves += 1;
        entry.moved = self.moves;
        if entry.born == 0 {
            entry.born = self.moves;
        }
        entry.stamp += 1;
        let wanted = view.revision > 0 && (entry.rows_revision != Some(view.revision) || entry.missed.is_some()) && view.state != JoinedState::Failed;
        entry.take(view);
        self.changes += 1;
        wanted.then_some(id)
    }

    #[cfg(test)]
    fn replace_now(&mut self, listed: &Value) -> Vec<String> {
        let seen = self.mark();
        self.replace(listed, seen)
    }

    /// What to pass `replace` for a list asked for now: what came later is newer than the list.
    pub fn mark(&self) -> u64 {
        self.moves
    }

    /// Events of `machine` were lost. A lost row does not move the revision, so the next view of each share reads its rows again.
    pub fn missed(&mut self, machine: &str) {
        for entry in self.items.values_mut().filter(|entry| entry.view.machine == machine) {
            entry.stamp += 1;
            entry.missed = Some(entry.stamp);
            entry.document_news += 1;
            entry.thread_news += 1;
            entry.diff_news += 1;
            // The gap can have lost a newer version of these, which they would cover on top of the next read.
            entry.pending.clear();
        }
    }

    /// A read of `id` starts: its answer has the rows that came so far. Answers the stamp for `apply_read`.
    pub fn start_read(&mut self, id: &str) -> Option<u64> {
        let entry = self.items.get_mut(id)?;
        entry.pending.clear();
        Some(entry.stamp)
    }

    #[cfg(test)]
    pub fn stamp(&self, id: &str) -> Option<u64> {
        self.items.get(id).map(|entry| entry.stamp)
    }

    /// The view of a `share.joined` answer, for a read that started at `stamp`. An event or a list that came since is newer than the
    /// answer, so the answer's view is dropped.
    pub fn apply_read(&mut self, id: &str, stamp: Option<u64>, view: &Value) {
        let Some(entry) = self.items.get_mut(id) else { return };
        if entry.missed.is_some_and(|gap| stamp.is_none_or(|stamp| stamp >= gap)) {
            entry.missed = None;
        }
        if stamp.is_some_and(|stamp| stamp != entry.stamp) {
            return;
        }
        let Ok(mut view) = serde_json::from_value::<JoinedView>(view.clone()) else { return };
        if view.machine.is_empty() {
            view.machine = entry.view.machine.clone();
        }
        entry.take(view);
        self.changes += 1;
    }

    /// Takes `share.list`'s `joined`: the views replace what the app held, and the ones the daemon no longer has go. Answers the ids to read.
    pub fn replace(&mut self, listed: &Value, seen: u64) -> Vec<String> {
        let views: Vec<Value> = listed["joined"].as_array().cloned().unwrap_or_default();
        let mut answered: Vec<String> = listed["machines"].as_array().into_iter().flatten().filter(|m| m["state"] == "connected").filter_map(|m| m["name"].as_str().map(str::to_owned)).collect();
        answered.push("local".to_owned());
        answered.extend(views.iter().filter_map(|v| v["machine"].as_str().map(str::to_owned)));
        let mut kept = Vec::new();
        let mut read = Vec::new();
        for view in &views {
            let machine = view["machine"].as_str().unwrap_or("local");
            let Ok(parsed) = serde_json::from_value::<JoinedView>(view.clone()) else { continue };
            let id = qualify(if parsed.machine.is_empty() { machine } else { &parsed.machine }, &parsed.id);
            if self.items.get(&id).is_none_or(|entry| entry.moved <= seen) {
                read.extend(self.apply(machine, view));
            }
            kept.push(id);
        }
        self.items.retain(|id, entry| kept.contains(id) || entry.born > seen || !answered.contains(&entry.view.machine));
        self.listed = true;
        self.changes += 1;
        read
    }

    /// Whether the app holds this share.
    pub fn knows(&self, id: &str) -> bool {
        self.items.contains_key(id)
    }

    /// The shares that got in: live, reconnecting, or ended and not closed yet. One that never got in has nothing to show.
    pub fn shown(&self) -> impl Iterator<Item = &JoinedView> {
        self.items.values().map(|entry| &entry.view).filter(|view| matches!(view.state, JoinedState::Live | JoinedState::Offline | JoinedState::Ended))
    }

    /// The shares that are live or reconnecting, by qualified id.
    pub fn open_ids(&self) -> Vec<String> {
        self.items.iter().filter(|(_, e)| matches!(e.view.state, JoinedState::Live | JoinedState::Offline)).map(|(id, _)| id.clone()).collect()
    }

    /// A view the app has not heard of yet (the answer of `share.join`), unless an event brought a newer one first.
    pub fn note(&mut self, machine: &str, view: &Value) {
        let Ok(parsed) = serde_json::from_value::<JoinedView>(view.clone()) else { return };
        if !self.items.contains_key(&qualify(if parsed.machine.is_empty() { machine } else { &parsed.machine }, &parsed.id)) {
            self.apply(machine, view);
        }
    }

    pub fn get(&self, id: &str) -> Option<&JoinedView> {
        self.items.get(id).map(|entry| &entry.view)
    }

    pub fn forget(&mut self, id: &str) {
        if self.items.remove(id).is_some() {
            self.changes += 1;
        }
    }

    /// A document of this share came or changed (`share.joined.document`).
    pub fn document_came(&mut self, id: &str) {
        if let Some(entry) = self.items.get_mut(id) {
            entry.document_news += 1;
            self.changes += 1;
        }
    }

    pub fn document_news(&self, id: &str) -> u64 {
        self.items.get(id).map_or(0, |entry| entry.document_news)
    }

    /// The threads of a document of this share changed (`share.joined.thread`).
    pub fn threads_changed(&mut self, id: &str) {
        if let Some(entry) = self.items.get_mut(id) {
            entry.thread_news += 1;
            self.changes += 1;
        }
    }

    pub fn thread_news(&self, id: &str) -> u64 {
        self.items.get(id).map_or(0, |entry| entry.thread_news)
    }

    /// The host sent the diff's list or a file of it (`share.joined.diff`).
    pub fn diff_came(&mut self, id: &str) {
        if let Some(entry) = self.items.get_mut(id) {
            entry.diff_news += 1;
            self.changes += 1;
        }
    }

    pub fn diff_news(&self, id: &str) -> u64 {
        self.items.get(id).map_or(0, |entry| entry.diff_news)
    }

    /// A row of `share.row`: it applies at once when the rows are held, else it waits for the read.
    pub fn row(&mut self, id: &str, row: &Value) -> RowAction {
        let Some(entry) = self.items.get_mut(id) else { return RowAction::Unknown };
        self.changes += 1;
        let held = entry.rows_revision.is_some();
        // After a gap a row shows at once and also goes on top of the read that follows, whose answer may be older.
        if (!held || entry.missed.is_some()) && entry.pending.len() < PENDING_LIMIT {
            entry.pending.push(row.clone());
        }
        if held { RowAction::Apply } else { RowAction::Held }
    }

    /// The read of `share.joined` answered: its rows are held for `revision`. Answers the rows that came meanwhile.
    pub fn rows_held(&mut self, id: &str, revision: u64) -> Vec<Value> {
        let Some(entry) = self.items.get_mut(id) else { return Vec::new() };
        entry.rows_revision = Some(revision);
        self.changes += 1;
        std::mem::take(&mut entry.pending)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_list_from_before_an_event_does_not_undo_it() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 1));
        joined.rows_held("local/sj-1", 1);
        let seen = joined.mark();
        // share.joined.changed, applied while share.list was on its way.
        joined.apply("local", &view("sj-1", "offline", 1));
        joined.replace(&json!({ "joined": [view("sj-1", "live", 1)], "machines": [] }), seen);
        assert_eq!(joined.get("local/sj-1").unwrap().state, JoinedState::Offline, "the older list undid the event");
    }

    #[test]
    fn a_row_from_before_a_gap_or_a_read_does_not_go_on_top_of_its_answer() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 1));
        joined.rows_held("local/sj-1", 1);
        joined.missed("local");
        joined.row("local/sj-1", &json!({ "id": "r1", "text": "old" }));
        joined.missed("local");
        assert!(joined.rows_held("local/sj-1", 1).is_empty(), "the second gap can have lost a newer r1");
        joined.row("local/sj-1", &json!({ "id": "r2" }));
        joined.start_read("local/sj-1");
        assert!(joined.rows_held("local/sj-1", 1).is_empty(), "the read that starts now has r2");
    }

    #[test]
    fn a_read_from_before_a_gap_does_not_end_the_wait_for_the_lost_rows() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 1));
        joined.rows_held("local/sj-1", 1);
        let before = joined.stamp("local/sj-1");
        joined.missed("local");
        assert_eq!(joined.row("local/sj-1", &json!({ "id": "r2" })), RowAction::Apply, "the rows stay live");
        joined.apply_read("local/sj-1", before, &view("sj-1", "live", 1));
        assert_eq!(joined.replace_now(&json!({ "joined": [view("sj-1", "live", 1)], "machines": [] })), ["local/sj-1"], "the older read may lack the lost rows");
        let after = joined.stamp("local/sj-1");
        assert_eq!(joined.rows_held("local/sj-1", 1), [json!({ "id": "r2" })], "a row that came since goes on top of the read");
        joined.apply_read("local/sj-1", after, &view("sj-1", "live", 1));
        assert!(joined.replace_now(&json!({ "joined": [view("sj-1", "live", 1)], "machines": [] })).is_empty(), "nothing is missing any more");
        joined.missed("box");
        assert!(joined.replace_now(&json!({ "joined": [view("sj-1", "live", 1)], "machines": [] })).is_empty(), "another machine's gap is not ours");
    }

    fn view(id: &str, state: &str, revision: u64) -> Value {
        json!({ "id": id, "machine": "local", "state": state, "name": "Alex", "host": "Priya", "agent": "claude", "working": false, "revision": revision, "created_at": 5 })
    }

    fn with_note(at: u64) -> Value {
        let mut raw = view("sj-1", "live", 1);
        raw["role"] = json!("viewer");
        raw["can"] = json!([]);
        raw["role_note"] = json!("Priya made you a Viewer");
        raw["role_note_at"] = json!(at);
        raw
    }

    #[test]
    fn a_viewer_cannot_propose_and_a_host_without_roles_is_a_host_whose_guests_could() {
        let mut joined = Joined::default();
        joined.apply("local", &with_note(1));
        assert!(!joined.get("local/sj-1").unwrap().can_propose());
        joined.apply("local", &json!({ "id": "sj-1", "machine": "local", "state": "live", "role": "participant", "can": ["propose", "typing"] }));
        assert!(joined.get("local/sj-1").unwrap().can_propose());
        joined.apply("local", &view("sj-2", "live", 0));
        assert!(joined.get("local/sj-2").unwrap().can_propose(), "an older host sends neither role nor can");
    }

    #[test]
    fn the_role_note_shows_for_five_seconds_from_when_the_app_saw_it_and_a_repeat_does_not_restart_it() {
        let mut joined = Joined::default();
        joined.apply("local", &with_note(7));
        let seen = joined.get("local/sj-1").unwrap().role_note_seen.expect("a note is timed when it arrives");
        let words = |joined: &Joined, after: u64| joined.get("local/sj-1").unwrap().shown_role_note(seen + Duration::from_millis(after));
        assert_eq!(words(&joined, 0).as_deref(), Some("Priya made you a Viewer"));
        assert_eq!(words(&joined, 4_999).as_deref(), Some("Priya made you a Viewer"));
        assert_eq!(words(&joined, 5_000), None, "gone after five seconds");
        joined.apply("local", &with_note(7));
        assert_eq!(joined.get("local/sj-1").unwrap().role_note_seen, Some(seen), "the same note again keeps its first time");
        joined.apply("local", &with_note(9));
        assert!(joined.get("local/sj-1").unwrap().role_note_seen > Some(seen), "a new note starts again");
        assert_eq!(joined.get("local/sj-1").unwrap().role_note_left(seen + Duration::from_secs(1)).is_some(), true);
    }

    #[test]
    fn a_new_revision_asks_for_the_rows_and_the_same_one_does_not() {
        let mut joined = Joined::default();
        assert_eq!(joined.apply("local", &view("sj-1", "pairing", 0)), None, "nothing to read before a snapshot");
        assert_eq!(joined.apply("local", &view("sj-1", "live", 1)).as_deref(), Some("local/sj-1"));
        joined.rows_held("local/sj-1", 1);
        assert_eq!(joined.apply("local", &view("sj-1", "live", 1)), None, "the same revision is read already");
        assert_eq!(joined.apply("local", &view("sj-1", "live", 2)).as_deref(), Some("local/sj-1"), "a new snapshot is read again");
    }

    #[test]
    fn a_row_waits_for_the_read_and_then_applies_on_top_of_it() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 1));
        assert_eq!(joined.row("local/sj-1", &json!({ "id": "a" })), RowAction::Held);
        assert_eq!(joined.rows_held("local/sj-1", 1), [json!({ "id": "a" })]);
        assert_eq!(joined.row("local/sj-1", &json!({ "id": "b" })), RowAction::Apply);
        assert_eq!(joined.row("local/sj-9", &json!({ "id": "b" })), RowAction::Unknown);
    }

    #[test]
    fn a_list_replaces_the_joined_shares_of_the_machines_that_answered() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 0));
        joined.apply("box", &json!({ "id": "sj-2", "machine": "box", "state": "live", "name": "A" }));
        let read = joined.replace_now(&json!({ "joined": [view("sj-3", "live", 1)] }));
        assert_eq!(read, ["local/sj-3"]);
        assert!(joined.get("local/sj-1").is_none(), "this computer answered without it");
        assert!(joined.get("box/sj-2").is_some(), "box did not answer");
    }

    #[test]
    fn a_remote_machine_that_answered_without_the_share_drops_it_and_one_that_did_not_keeps_it() {
        let mut joined = Joined::default();
        joined.apply("box", &json!({ "id": "sj-2", "machine": "box", "state": "live", "name": "A" }));
        joined.replace_now(&json!({ "joined": [], "machines": [{ "name": "box", "state": "connecting" }] }));
        assert!(joined.get("box/sj-2").is_some(), "box is not connected: its answer is missing, not empty");
        joined.replace_now(&json!({ "joined": [], "machines": [{ "name": "box", "state": "connected" }] }));
        assert!(joined.get("box/sj-2").is_none(), "box answered without it");
    }

    #[test]
    fn a_list_asked_for_before_a_share_came_does_not_remove_it() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 0));
        let seen = joined.mark();
        joined.note("local", &view("sj-2", "pairing", 0));
        joined.replace(&json!({ "joined": [view("sj-1", "live", 0)] }), seen);
        assert!(joined.get("local/sj-2").is_some(), "the list went out before share.join answered, so it could not have held the share");
        let seen = joined.mark();
        joined.replace(&json!({ "joined": [view("sj-1", "live", 0)] }), seen);
        assert!(joined.get("local/sj-2").is_none(), "a later list that lacks it removes it");
    }

    #[test]
    fn a_read_that_started_before_a_newer_event_does_not_write_its_state() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "live", 1));
        let stamp = joined.stamp("local/sj-1");
        joined.apply("local", &json!({ "id": "sj-1", "machine": "local", "state": "ended", "revision": 2, "ended": { "reason": "stopped", "at": 5 } }));
        joined.apply_read("local/sj-1", stamp, &view("sj-1", "live", 1));
        assert_eq!(joined.get("local/sj-1").unwrap().state, JoinedState::Ended, "the stale answer does not write live over ended");
        let fresh = joined.stamp("local/sj-1");
        joined.apply_read("local/sj-1", fresh, &json!({ "id": "sj-1", "machine": "local", "state": "ended", "revision": 3 }));
        assert_eq!(joined.get("local/sj-1").unwrap().revision, 3, "a read nothing overtook applies");
    }

    #[test]
    fn ended_and_failed_are_final() {
        let mut joined = Joined::default();
        joined.apply("local", &view("sj-1", "failed", 0));
        joined.apply("local", &view("sj-1", "live", 1));
        assert_eq!(joined.get("local/sj-1").unwrap().state, JoinedState::Failed);
        joined.apply("local", &view("sj-2", "ended", 1));
        joined.apply("local", &view("sj-2", "offline", 2));
        assert_eq!(joined.get("local/sj-2").unwrap().state, JoinedState::Ended);
    }

    #[test]
    fn the_header_and_the_ended_line_use_the_hosts_words() {
        let mut view: JoinedView =
            serde_json::from_value(json!({ "id": "sj-1", "machine": "local", "state": "live", "host": "Priya", "agent": "claude", "path": { "direct": true, "rtt_ms": 12 }, "ends_at": 3_600_000u64 }))
                .unwrap();
        assert_eq!((view.host_initial().as_str(), view.path_words().as_deref()), ("P", Some("direct, 12 ms")));
        assert_eq!(view.ends_in_words(60_000).as_deref(), Some("ends in 59 min"));
        view.path = Some(Path { direct: false, rtt_ms: 80 });
        assert_eq!(view.path_words().as_deref(), Some("relayed"));
        view.host = None;
        assert_eq!(view.host_name(), "the host");
    }

    #[test]
    fn every_end_reason_has_its_own_words() {
        let mut view: JoinedView = serde_json::from_value(json!({ "id": "sj-1", "machine": "local", "state": "ended", "host": "Priya", "agent": "claude" })).unwrap();
        let clock = |_: u64| "10:41".to_owned();
        let table = [
            (EndReason::Stopped, "Priya stopped sharing at 10:41"),
            (EndReason::Denied, "Priya didn't let you in"),
            (EndReason::HostUnreachable, "Lost the connection to Priya at 10:41"),
            (EndReason::Left, "You left at 10:41"),
            (EndReason::Expired, "The share ran out of time at 10:41"),
            (EndReason::ConversationClosed, "Priya closed the conversation at 10:41"),
            (EndReason::SharingOff, "Priya turned sharing off at 10:41"),
            (EndReason::HostShutdown, "Priya stopped ktrlr at 10:41"),
            (EndReason::Removed, "Priya removed you at 10:41"),
            (EndReason::Other, "The share ended at 10:41"),
        ];
        assert_eq!(table.len(), 10);
        for (reason, words) in table {
            view.ended = Some(Ended { reason, at: 1 });
            assert_eq!(view.ended_words(clock).as_deref(), Some(words));
        }
    }
}
