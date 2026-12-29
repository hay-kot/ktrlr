//! The shares of every machine, as the daemon lists them and `share.changed` keeps them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::proposals::{Card, CardLook, host_cards};

/// A diff file the daemon holds back from guests until the host says yes. `version` names the content the host saw.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct HeldFile {
    pub path: String,
    pub why: String,
    pub version: String,
}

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
}

/// The path a guest's link takes, as the host's daemon read it when it made the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct GuestPath {
    pub direct: bool,
    pub rtt_ms: u64,
}

impl GuestPath {
    /// "direct, 12 ms" or "relay, 84 ms".
    pub fn words(self) -> String {
        format!("{}, {} ms", if self.direct { "direct" } else { "relay" }, self.rtt_ms)
    }
}

/// Why a share has no code although it has not ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeOff {
    /// Someone paired with the code and did not know its words: it can never work.
    WrongCode,
    /// Nobody used the code in ten minutes.
    Expired,
    /// The pairing broke off for another reason.
    Failed,
    #[serde(other)]
    Unknown,
}

/// What a guest may do in a share. A word this app does not know reads as `Other`, never as a role that can do more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    #[default]
    Participant,
    Editor,
    #[serde(other)]
    Other,
}

impl Role {
    /// The roles a code or an invite link can carry, in the order the lists show them. Never Editor: the host raises a guest by hand.
    pub const PICKABLE: [Role; 2] = [Role::Viewer, Role::Participant];

    /// The roles the host can set on a guest who is in, in the order the guest row's list shows them.
    pub const HOSTABLE: [Role; 3] = [Role::Viewer, Role::Participant, Role::Editor];

    /// The word the `share.*` ops take.
    pub fn word(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Participant | Role::Other => "participant",
            Role::Editor => "editor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Viewer => "Viewer",
            Role::Participant => "Participant",
            Role::Editor => "Editor",
            Role::Other => "Another role",
        }
    }

    /// The label with its article, for a sentence: "a Viewer", "an Editor".
    pub fn phrase(self) -> String {
        let label = self.label();
        let article = if label.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
        format!("{article} {label}")
    }

    /// What the role lets a guest do, as the pickers say it.
    pub fn detail(self) -> &'static str {
        match self {
            Role::Viewer => "Reads along. Can't write anything.",
            Role::Participant | Role::Other => "Reads along and suggests messages. You approve each one.",
            Role::Editor => "Sends without your approval while the agent asks first. Can stop the agent.",
        }
    }

    /// A role a code or an invite link can carry, by its word.
    pub fn from_word(word: &str) -> Option<Role> {
        Role::PICKABLE.into_iter().find(|role| role.word() == word)
    }

    /// A role the host can set on a guest, by its word.
    pub fn from_hosted_word(word: &str) -> Option<Role> {
        Role::HOSTABLE.into_iter().find(|role| role.word() == word)
    }
}

/// Why an invite link lets nobody in now. A reason this app does not know reads as `Unknown`, and the link still counts as off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InviteOff {
    Expired,
    UsedUp,
    /// The host turned it off.
    Off,
    /// Five guests were turned away or failed to pair on it.
    Denials,
    #[serde(other)]
    Unknown,
}

/// The invite link of a share: one link that lets in several guests. It stays in the view after it turned off, with `off` saying why.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Invite {
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub uses: u8,
    #[serde(default)]
    pub used: u8,
    /// Milliseconds the link had left on the host's clock when the daemon sent this view. `Share::anchored` turns it into `deadline`.
    #[serde(default)]
    pub expires_in_ms: Option<u64>,
    #[serde(default)]
    pub denials: u8,
    #[serde(default)]
    pub off: Option<InviteOff>,
    /// Someone else holds the link's room on the code server: nobody reaches the host by it.
    #[serde(default)]
    pub taken: bool,
    /// Guests that paired by the link and have not connected yet.
    #[serde(default)]
    pub unconnected: u8,
    /// When the link runs out on this app's monotonic clock, as for the code.
    #[serde(skip)]
    pub deadline: Option<Instant>,
}

impl Invite {
    pub fn is_live(&self) -> bool {
        self.off.is_none()
    }

    /// The time the link has left at `now`: none when it lasts as long as the share.
    pub fn left(&self, now: Instant) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_duration_since(now))
    }
}

/// What the invite's slot shows: the daemon's views carry no part of the link, and `share.link` answers it only to the two Copy buttons
/// (the dialog's and the People pane's), which put it on the clipboard and nowhere else.
pub const INVITE_SHOWN: &str = "ktrlr://join#invite-\u{2026}";

/// The link text of a `share.link` answer. None when the answer has none, so a Copy never puts an empty string on the clipboard.
pub fn link_of(reply: &Value) -> Option<String> {
    reply["link"].as_str().filter(|link| !link.is_empty()).map(str::to_owned)
}

/// The link with its secret cut off after a few characters, so a screen share or a photo of the dialog does not carry it.
pub fn masked_link(link: &str) -> String {
    const TAG: &str = "invite-";
    const SHOWN: usize = 6;
    let Some(at) = link.find(TAG).map(|at| at + TAG.len()) else { return link.to_owned() };
    let secret: String = link[at..].chars().take(SHOWN).collect();
    format!("{}{secret}\u{2026}", &link[..at])
}

/// Who set a guest's role by hand, as the daemon names the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeciderKind {
    Person,
    Agent,
    Unverified,
    /// A kind a newer daemon wrote: never read as a person.
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RoleBy {
    pub kind: DeciderKind,
    #[serde(default)]
    pub name: String,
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
    /// Absent while the guest has no link, and when the host's daemon cannot read it.
    #[serde(default)]
    pub path: Option<GuestPath>,
    /// Milliseconds the guest has left to come back when the daemon sent this view; present while the guest is lost.
    /// `Share::anchored` turns it into `lost_deadline`.
    #[serde(default)]
    pub back_within_ms: Option<u64>,
    #[serde(default)]
    pub role: Role,
    /// Absent while the role is the one the guest's code gave.
    #[serde(default)]
    pub role_by: Option<RoleBy>,
    /// The guest's last typing ping is less than five seconds old.
    #[serde(default)]
    pub typing: bool,
    /// Why this guest's messages still wait for the host, as the daemon words it ("approval on: codex is in Auto"). Only an Editor has one.
    #[serde(default)]
    pub approval_on: Option<String>,
    /// What this guest would get as an Editor, worded by the daemon with the guest's name in it (the confirm before the host makes one shows it).
    /// Empty from a daemon that does not say.
    #[serde(default)]
    pub editor_effect: String,
    /// Whether this guest answers the agent's questions and command approvals now: an Editor a person made, at a level that lets Editors answer.
    #[serde(default)]
    pub answers: bool,
    /// How the host took this guest's last answer when it did not reach the agent.
    #[serde(default)]
    pub answer_note: Option<String>,
    /// When the host's grace for this guest runs out on this app's monotonic clock.
    #[serde(skip)]
    pub lost_deadline: Option<Instant>,
}

/// How many guests a share holds at once, and so when "Invite another" stops: the daemon refuses a fifth.
pub const MAX_GUESTS: usize = 4;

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

/// The daemon's words about what an Editor gets (`Guest::editor_effect`): a warning with the guest's name in it twice, longer than an error.
pub const EFFECT_LIMIT: usize = 600;

/// `clean_text` for the daemon's words about what an Editor gets.
pub fn clean_effect(raw: &str) -> String {
    cleaned(raw, EFFECT_LIMIT)
}

/// `clean_text` for an error's words, which are longer than a name: the host and the transport write them.
pub fn clean_message(raw: &str) -> String {
    cleaned(raw, MESSAGE_LIMIT)
}

pub(super) fn cleaned(raw: &str, limit: usize) -> String {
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

    /// The line under a guest who asks: the role they join with, and the words that show the link is up. The words are no proof of who is on
    /// it: anyone with the invite gets them.
    pub fn request_line(&self) -> String {
        format!("Joins as {}. Words: {}", self.role.label(), self.shown_words())
    }

    /// The line that says why this Editor's messages still wait, cleaned for the screen.
    pub fn approval_line(&self) -> Option<String> {
        self.approval_on.as_deref().map(clean_message).filter(|line| !line.is_empty())
    }

    /// What this guest's role does now, for its row: an Editor's messages wait for approval whenever the daemon gives a reason, at Skip too,
    /// so the row never claims they go straight.
    pub fn role_now(&self) -> &'static str {
        match self.role {
            Role::Editor if self.approval_line().is_some() => "Suggests messages. You approve each one. Can stop the agent.",
            Role::Editor => "Sends straight to the agent, without your approval. Can stop the agent.",
            role => role.detail(),
        }
    }

    /// What an Editor gets, cleaned for the screen.
    pub fn editor_effect_line(&self) -> String {
        clean_effect(&self.editor_effect)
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
    /// Why there is no code, when the code was turned off and not used.
    #[serde(default)]
    pub code_off: Option<CodeOff>,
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
    /// Milliseconds until the share ends on the host's clock when the daemon sent this view. `anchored` turns it into `ends_deadline`.
    #[serde(default)]
    pub ends_in_ms: Option<u64>,
    /// When the share ends by itself on this app's monotonic clock: neither this computer's wall clock nor the host's is compared.
    #[serde(skip)]
    pub ends_deadline: Option<Instant>,
    #[serde(default)]
    pub history: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub guests: Vec<Guest>,
    #[serde(default)]
    pub proposals: Vec<super::proposals::Proposal>,
    /// The invite link for several guests, while the share has had one.
    #[serde(default)]
    pub invite: Option<Invite>,
    /// The chat of the share, oldest first, as the host keeps it.
    #[serde(default)]
    pub chat: Vec<super::chat::ChatLine>,
    /// When an Editor's messages go straight to the agent. None from an older daemon, whose own rule holds: only while the agent asks.
    #[serde(default)]
    pub editors: Option<Editors>,
    /// Whether guests see the documents of the project. None without a project, and from an older daemon.
    #[serde(default)]
    pub documents: Option<bool>,
    /// Why guests see no documents although they are on.
    #[serde(default)]
    pub documents_problem: Option<String>,
    /// The Drive project the documents are from, with its machine.
    #[serde(default)]
    pub documents_project: Option<String>,
    /// Whether guests see the tasks of the session. None from an older daemon.
    #[serde(default)]
    pub tasks: Option<bool>,
    /// Whether guests see the diff of the session's changes. None from an older daemon.
    #[serde(default)]
    pub diff: Option<bool>,
    /// The diff files held back from guests because they look like keys, until the host shows them.
    #[serde(default)]
    pub diff_held: Vec<HeldFile>,
    /// Why guests see no diff although it is on.
    #[serde(default)]
    pub diff_problem: Option<String>,
    /// Who answers the agent. None from an older daemon, and for an agent that never asks.
    #[serde(default)]
    pub level: Option<super::commands::Level>,
    /// The levels the host may pick: Skip only for an agent with a mode that never asks.
    #[serde(default)]
    pub levels: Vec<super::commands::Level>,
    /// The agent's own name for its mode that never asks (`Bypass permissions`).
    #[serde(default)]
    pub skip_mode: Option<String>,
    #[serde(default)]
    pub skip_state: Option<super::commands::SkipState>,
    /// The daemon's line about the level, in words for people.
    #[serde(default)]
    pub level_note: Option<String>,
}

/// When an Editor's messages go straight to the agent, as the host's daemon says: while the agent asks before it changes anything, and in
/// every mode once a person at the host said yes for the share.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Editors {
    /// Who said yes. The app only reads that someone did.
    #[serde(default)]
    pub yes_by: Option<Value>,
    /// Why the agent does not ask right now; none while it asks.
    #[serde(default)]
    pub unasked: Option<String>,
    /// The daemon says the reason is the agent's mode or settings, not a start or a check that passes by itself: only then does a mode
    /// switch ask the host for the yes. An older daemon never sends it, so it never asks.
    #[serde(default)]
    pub ask: bool,
}

impl Editors {
    /// Whether an Editor's messages wait for the host until a person says yes: the agent does not ask, and nobody said yes yet.
    pub fn need_yes(&self) -> bool {
        self.yes_by.is_none() && self.unasked.is_some()
    }
}

impl Share {
    /// The share with its code's deadline counted from `arrived`, the moment its view reached this app.
    pub fn anchored(mut self, arrived: Instant) -> Self {
        self.code_deadline = self.code_expires_in_ms.map(|ms| arrived + Duration::from_millis(ms));
        self.ends_deadline = self.ends_in_ms.map(|ms| arrived + Duration::from_millis(ms));
        if let Some(invite) = &mut self.invite {
            invite.deadline = invite.expires_in_ms.map(|ms| arrived + Duration::from_millis(ms));
        }
        for guest in &mut self.guests {
            guest.lost_deadline = guest.back_within_ms.filter(|_| guest.state == GuestState::Lost).map(|ms| arrived + Duration::from_millis(ms));
        }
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

    /// The guests in the share, with those who lost the connection and may still come back.
    pub fn present(&self) -> impl Iterator<Item = &Guest> {
        self.guests.iter().filter(|g| matches!(g.state, GuestState::Allowed | GuestState::Lost))
    }

    pub fn guest(&self, id: u8) -> Option<&Guest> {
        self.guests.iter().find(|g| g.id == id)
    }

    /// The guests who take one of the four places: asking, in, or lost and still coming back.
    pub fn holding_a_place(&self) -> usize {
        self.guests.iter().filter(|g| matches!(g.state, GuestState::Requesting | GuestState::Allowed | GuestState::Lost)).count()
    }

    /// How many messages of this guest wait for the host.
    pub fn waiting_of(&self, guest: u8) -> usize {
        self.proposals.iter().filter(|p| p.guest == guest && p.state == super::proposals::ProposalState::Waiting).count()
    }

    /// Guests who ask to get in plus messages that wait for an answer.
    pub fn waiting_total(&self) -> usize {
        self.asking() + self.waiting_messages()
    }

    /// What the share asks of the host: guests who ask to get in and diff files that wait for a yes.
    pub fn asking(&self) -> usize {
        let held = if self.is_over() { 0 } else { self.diff_held.len() };
        self.guests.iter().filter(|g| g.state == GuestState::Requesting).count() + held
    }

    /// Messages that wait for an answer, but not those of a guest who is gone.
    pub fn waiting_messages(&self) -> usize {
        self.proposals.iter().filter(|p| p.state == super::proposals::ProposalState::Waiting && !self.guest(p.guest).is_some_and(|g| g.state.is_gone())).count()
    }

    /// The time left before the share ends by itself at `now`, or none for a share that ends when the host stops it.
    pub fn ends_in(&self, now: Instant) -> Option<Duration> {
        self.ends_deadline.map(|deadline| deadline.saturating_duration_since(now))
    }

    /// The time a lost guest has left before the host counts them as gone, at `now`. None for a guest who is not lost.
    pub fn lost_left(&self, guest: u8, now: Instant) -> Option<Duration> {
        self.guest(guest)?.lost_deadline.map(|deadline| deadline.saturating_duration_since(now))
    }
}

/// "ends in 42 min", "ends in 1 h 5 min": whole minutes, rounded up so the share never shows "0 min" while it still runs.
pub fn ends_in_words(left: Duration) -> String {
    if left.is_zero() {
        return "ends now".to_owned();
    }
    let minutes = left.as_secs().div_ceil(60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("ends in {m} min"),
        (h, 0) => format!("ends in {h} h"),
        (h, m) => format!("ends in {h} h {m} min"),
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
    pub role: Role,
}

/// A role a caller that is not a person set: the host's "<who> made <guest> a Viewer" toast.
#[derive(Clone, Debug, PartialEq)]
pub struct RoleChange {
    pub share: String,
    pub guest: String,
    pub role: Role,
    /// The caller as the daemon names it, cleaned.
    pub by: String,
}

/// News about an Editor that the host reads in a toast: nobody at the app asked for either.
#[derive(Clone, Debug, PartialEq)]
pub enum EditorNote {
    /// The agent stopped asking before it changes things (the host switched its mode), so this Editor's messages wait for the host again.
    WaitsAgain { share: String, guest: String, id: u8 },
    /// A message the daemon sent for an Editor did not reach the agent. `reason` is the daemon's.
    NotReached { share: String, guest: String, agent: String, reason: String },
}

/// A guest who stayed away past the host's grace: the host's "<name> left" toast.
#[derive(Clone, Debug, PartialEq)]
pub struct Departure {
    pub share: String,
    pub name: String,
}

/// An invite link that turned itself off: the host's "your invite is off" toast. A link the host turned off raises none.
#[derive(Clone, Debug, PartialEq)]
pub struct InviteEnd {
    pub share: String,
    pub agent: String,
    pub why: InviteOff,
    pub uses: u8,
    pub denials: u8,
}

/// Every machine's shares, by qualified id.
#[derive(Debug, Default)]
pub struct Shares {
    items: BTreeMap<String, Share>,
    /// How many `share.changed` events came, and the count at which each share last had one: a list asked for before it is older.
    events: u64,
    changed_at: BTreeMap<String, u64>,
    /// The guests who are asking and already raised a toast, so a repeat of the same request is not a second toast. A guest who
    /// stopped asking leaves it, and so does every guest of a share that ended or left the list: it never outgrows the open requests.
    announced: BTreeSet<(String, u8)>,
    requests: Vec<JoinRequest>,
    departures: Vec<Departure>,
    role_changes: Vec<RoleChange>,
    editor_notes: Vec<EditorNote>,
    invite_ends: Vec<InviteEnd>,
    /// False until `share.list` answers once.
    pub loaded: bool,
    /// How many times the shares changed.
    pub changes: u64,
    /// The machines that did not answer the last `share.list`, with the reason each gave. Their shares stay in the list; the strip
    /// under the tree says why they may be out of date.
    unreachable: BTreeMap<String, String>,
    /// The machines whose `share.settings` said sharing is on, as the share loop last read them.
    enabled: BTreeSet<String>,
    /// The machines whose last answer said it is off. A machine that never answered is in neither set.
    disabled: BTreeSet<String>,
}

/// A machine the last `share.list` could not read.
#[derive(Clone, Debug, PartialEq)]
pub struct Unreachable {
    pub machine: String,
    pub error: String,
}

impl Shares {
    /// Takes one machine's share as `share.changed` or `share.show` has it.
    pub fn apply(&mut self, view: &Value) {
        let Ok(share) = serde_json::from_value::<Share>(view.clone()) else { return };
        let share = share.anchored(Instant::now());
        self.note_requests(&share);
        let id = share.qualified_id();
        Self::note_departures(&mut self.departures, self.items.get(&id), &share);
        Self::note_role_changes(&mut self.role_changes, self.items.get(&id), &share);
        Self::note_editor_news(&mut self.editor_notes, self.items.get(&id), &share);
        Self::note_invite_ends(&mut self.invite_ends, self.items.get(&id), &share);
        self.events += 1;
        self.changed_at.insert(id.clone(), self.events);
        self.items.insert(id, share);
        self.changes += 1;
    }

    /// What to pass `replace` for a list asked for now.
    pub fn mark(&self) -> u64 {
        self.events
    }

    #[cfg(test)]
    pub(crate) fn replace_now(&mut self, listed: &Value) {
        self.replace(listed, self.mark());
    }

    /// Takes the answer of `share.list`: the shares of every machine that answered replace what the app held of it, and the
    /// shares of a machine that did not answer stay. So does a share with an event after `seen`, which is newer than the list.
    pub fn replace(&mut self, listed: &Value, seen: u64) {
        let shares: Vec<Share> = listed["shares"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
        let mut answered: BTreeSet<String> = listed["machines"].as_array().into_iter().flatten().filter(|m| m["state"] == "connected").filter_map(|m| m["name"].as_str().map(str::to_owned)).collect();
        answered.insert("local".to_owned());
        answered.extend(shares.iter().map(|s| machine_of(s).to_owned()));
        self.unreachable = listed["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["state"] != "connected" && !answered.contains(m["name"].as_str().unwrap_or_default()))
            .filter_map(|m| {
                let name = m["name"].as_str()?.to_owned();
                let error = m["error"].as_str().map(clean_message).filter(|e| !e.is_empty()).unwrap_or_else(|| format!("the link is {}", m["state"].as_str().unwrap_or("down").replace('_', " ")));
                Some((name, error))
            })
            .collect();
        let mut before = BTreeMap::new();
        for (id, share) in std::mem::take(&mut self.items) {
            if answered.contains(machine_of(&share)) && !self.changed_after(&id, seen) {
                before.insert(id, share);
            } else {
                self.items.insert(id, share);
            }
        }
        let arrived = Instant::now();
        for share in shares {
            let share = share.anchored(arrived);
            let id = share.qualified_id();
            if self.changed_after(&id, seen) {
                continue;
            }
            self.note_requests(&share);
            Self::note_departures(&mut self.departures, before.get(&id), &share);
            Self::note_role_changes(&mut self.role_changes, before.get(&id), &share);
            Self::note_editor_news(&mut self.editor_notes, before.get(&id), &share);
            Self::note_invite_ends(&mut self.invite_ends, before.get(&id), &share);
            self.items.insert(id, share);
        }
        self.announced.retain(|(id, _)| self.items.contains_key(id));
        self.changed_at.retain(|id, _| self.items.contains_key(id));
        self.loaded = true;
        self.changes += 1;
    }

    fn changed_after(&self, id: &str, seen: u64) -> bool {
        self.changed_at.get(id).is_some_and(|at| *at > seen)
    }

    fn note_requests(&mut self, share: &Share) {
        let id = share.qualified_id();
        let asking: Vec<&Guest> = if share.is_over() { Vec::new() } else { share.guests.iter().filter(|g| g.state == GuestState::Requesting).collect() };
        self.announced.retain(|(announced, guest)| *announced != id || asking.iter().any(|g| g.id == *guest));
        for guest in asking {
            if self.announced.insert((id.clone(), guest.id)) {
                self.requests.push(JoinRequest { share: id.clone(), guest: guest.id, name: guest.name.clone(), words: guest.words.clone(), agent: share.agent.clone(), role: guest.role });
            }
        }
    }

    /// Notes a guest who went from lost to left: the grace ran out. A guest who leaves of their own accord never passes through lost, so
    /// they are not a departure; neither is anyone of a share that ended.
    fn note_departures(departures: &mut Vec<Departure>, before: Option<&Share>, share: &Share) {
        let Some(before) = before.filter(|_| !share.is_over()) else { return };
        for guest in share.guests.iter().filter(|g| g.state == GuestState::Left) {
            if before.guest(guest.id).is_some_and(|g| g.state == GuestState::Lost) {
                departures.push(Departure { share: share.qualified_id(), name: guest.shown_name() });
            }
        }
    }

    /// Notes a guest whose role changed to something other than what a person set: the host should hear of it, since nobody at the app
    /// asked for it. A share the app did not hold before has nothing to compare, so nothing is noted.
    fn note_role_changes(changes: &mut Vec<RoleChange>, before: Option<&Share>, share: &Share) {
        let Some(before) = before.filter(|_| !share.is_over()) else { return };
        for guest in &share.guests {
            let Some(by) = guest.role_by.as_ref().filter(|by| by.kind != DeciderKind::Person) else { continue };
            if before.guest(guest.id).is_some_and(|was| was.role != guest.role) {
                let who = clean_text(&by.name);
                changes.push(RoleChange { share: share.qualified_id(), guest: guest.shown_name(), role: guest.role, by: if who.is_empty() { "An agent".to_owned() } else { who } });
            }
        }
    }

    /// Notes an Editor whose messages wait again (it was an Editor with none waiting on approval, and still is, and the daemon now gives a
    /// reason) and a message that did not reach the agent. Only a role decision (the daemon's own send for an Editor) is noted: a host's own Approve that
    /// fails already shows its error where the host pressed it. A share the app did not hold before has nothing to compare. The mode switch
    /// itself is never blocked: the host only hears of what it did.
    fn note_editor_news(notes: &mut Vec<EditorNote>, before: Option<&Share>, share: &Share) {
        let Some(before) = before.filter(|_| !share.is_over()) else { return };
        for guest in share.guests.iter().filter(|g| g.role == Role::Editor && g.state == GuestState::Allowed && g.approval_line().is_some()) {
            if before.guest(guest.id).is_some_and(|was| was.role == Role::Editor && was.state == GuestState::Allowed && was.approval_line().is_none()) {
                notes.push(EditorNote::WaitsAgain { share: share.qualified_id(), guest: guest.shown_name(), id: guest.id });
            }
        }
        for proposal in &share.proposals {
            let Some(reason) = proposal.not_sent.as_deref().map(clean_message).filter(|reason| !reason.is_empty()) else { continue };
            let by_role = proposal.by_role || proposal.decided_by.as_ref().is_some_and(|by| by.kind == "role");
            let newly_failed = before.proposals.iter().find(|was| was.id == proposal.id).is_none_or(|was| was.not_sent.is_none());
            if by_role && newly_failed {
                let guest = share.guest(proposal.guest).map_or_else(|| proposal.author(), Guest::shown_name);
                notes.push(EditorNote::NotReached { share: share.qualified_id(), guest, agent: share.agent.clone(), reason });
            }
        }
    }

    /// Notes a link that went from working to off by itself (it ran out, let in all its guests or met too many denials). The host
    /// turned off a link of their own accord with Turn off, so that one is no news, and neither is a link for one guest whom the host just
    /// allowed. A share the app did not hold before has nothing to compare.
    fn note_invite_ends(ends: &mut Vec<InviteEnd>, before: Option<&Share>, share: &Share) {
        let Some(before) = before.filter(|_| !share.is_over()) else { return };
        let Some(invite) = &share.invite else { return };
        let was_working = before.invite.as_ref().is_some_and(Invite::is_live);
        if let Some(why) = invite.off.filter(|why| was_working && *why != InviteOff::Off && !(*why == InviteOff::UsedUp && invite.uses == 1)) {
            ends.push(InviteEnd { share: share.qualified_id(), agent: share.agent.clone(), why, uses: invite.uses, denials: invite.denials });
        }
    }

    /// The links that turned themselves off since the last call, oldest first.
    pub fn take_invite_ends(&mut self) -> Vec<InviteEnd> {
        std::mem::take(&mut self.invite_ends)
    }

    /// The Editor news since the last call, oldest first.
    pub fn take_editor_notes(&mut self) -> Vec<EditorNote> {
        std::mem::take(&mut self.editor_notes)
    }

    /// The role changes by callers that are not a person since the last call, oldest first.
    pub fn take_role_changes(&mut self) -> Vec<RoleChange> {
        std::mem::take(&mut self.role_changes)
    }

    /// The guests who left after being lost since the last call, oldest first.
    pub fn take_departures(&mut self) -> Vec<Departure> {
        std::mem::take(&mut self.departures)
    }

    /// The requests that came since the last call, oldest first.
    pub fn take_requests(&mut self) -> Vec<JoinRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn get(&self, qualified_id: &str) -> Option<&Share> {
        self.items.get(qualified_id)
    }

    /// What waits for the host across every machine: guests who ask to get in, messages guests proposed that no one answered, and diff
    /// files held back from guests. Mods read it as `sharing().waiting`. A message of a guest who is gone cannot be sent any more, so it does not count.
    pub fn waiting_for_host(&self) -> usize {
        self.items.values().filter(|s| !s.is_over()).map(Share::waiting_total).sum()
    }

    /// The shares that have not ended, by machine and then newest first.
    pub fn hosted(&self) -> Vec<&Share> {
        let mut live: Vec<&Share> = self.items.values().filter(|s| !s.is_over()).collect();
        live.sort_by(|a, b| machine_of(a).cmp(machine_of(b)).then(b.created_at.cmp(&a.created_at)).then_with(|| a.id.cmp(&b.id)));
        live
    }

    /// Takes what `share.settings` said of `machines`. A machine with no answer (its read failed) keeps what the app knew, so one
    /// failed read does not flip `is_announced`; only an answer of false, or the machine leaving `machines`, turns it off.
    /// Answers whether the set moved.
    pub fn set_enabled(&mut self, machines: &BTreeSet<String>, answers: &BTreeMap<String, bool>) -> bool {
        let next: BTreeSet<String> = machines.iter().filter(|m| answers.get(*m).copied().unwrap_or_else(|| self.enabled.contains(*m))).cloned().collect();
        let off: BTreeSet<String> = machines.iter().filter(|m| answers.get(*m).map_or_else(|| self.disabled.contains(*m), |on| !on)).cloned().collect();
        let moved = self.enabled != next || self.disabled != off;
        if moved {
            self.enabled = next;
            self.disabled = off;
            self.changes += 1;
        }
        moved
    }

    /// Whether `machine` said that sharing is off there.
    pub fn is_off(&self, machine: &str) -> bool {
        self.disabled.contains(machine)
    }

    /// Whether sharing is announced: it is on for a machine, or a share is hosted that has not ended, or the app has `open_joined` shares.
    pub fn is_announced(&self, open_joined: bool) -> bool {
        open_joined || !self.enabled.is_empty() || self.items.values().any(|s| !s.is_over())
    }

    /// The machines the last list could not read, in name order.
    pub fn unreachable(&self) -> Vec<Unreachable> {
        self.unreachable.iter().map(|(machine, error)| Unreachable { machine: machine.clone(), error: error.clone() }).collect()
    }

    /// The share of one conversation that has not ended, the newest if there are several.
    pub fn of_conversation(&self, session: &str, agent: &str) -> Option<&Share> {
        self.items.values().filter(|s| !s.is_over() && s.session == session && s.agent == agent).max_by_key(|s| s.created_at)
    }

    /// Every share of one conversation that has not ended, oldest first. The daemon keeps one live share per conversation
    /// (`share.create` answers the one there is), so this holds more than one only while news of an end has not arrived yet.
    pub fn live_of_conversation(&self, session: &str, agent: &str) -> Vec<&Share> {
        let mut live: Vec<&Share> = self.items.values().filter(|s| !s.is_over() && s.session == session && s.agent == agent).collect();
        live.sort_by_key(|s| s.created_at);
        live
    }

    /// The guests who wait for the host's answer, each with the share they ask to join.
    pub fn requesting(&self) -> impl Iterator<Item = (&Share, &Guest)> {
        let open = self.items.values().filter(|share| !share.is_over());
        open.flat_map(|share| share.guests.iter().filter(|g| g.state == GuestState::Requesting).map(move |g| (share, g)))
    }

    /// The messages the host has to answer, as the conversation's own cards have them. The daemon sends an Editor's by itself.
    pub fn messages_to_answer(&self) -> impl Iterator<Item = (&Share, Card)> {
        let cards = |share| host_cards(share, &HashSet::new(), |_| false).into_iter().filter(|card| card.look == CardLook::Waiting && !card.by_role);
        self.items.values().flat_map(move |share| cards(share).map(move |card| (share, card)))
    }

    /// The diff files the host can show to guests. A file with no version has no lines, so the daemon refuses a yes for it.
    pub fn files_to_show(&self) -> impl Iterator<Item = (&Share, &HeldFile)> {
        let open = self.items.values().filter(|share| !share.is_over());
        open.flat_map(|share| share.diff_held.iter().filter(|file| !file.version.is_empty()).map(move |file| (share, file)))
    }

    /// Whether a guest of a share still waits for an answer.
    pub fn is_requesting(&self, share: &str, guest: u8) -> bool {
        self.get(share).filter(|s| !s.is_over()).and_then(|s| s.guest(guest)).is_some_and(|g| g.state == GuestState::Requesting)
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
        assert_eq!(news, [JoinRequest { share: "local/sh-1".into(), guest: 1, name: "Alex".into(), words: vec!["lemon".into(), "orbit".into()], agent: "claude".into(), role: Role::Participant }]);
        assert!(shares.take_requests().is_empty());
        shares.replace_now(&json!({ "shares": [view("sh-1", "local", "s-1", json!([requesting(1, "Alex")]))], "machines": [] }));
        assert!(shares.take_requests().is_empty(), "a reconnect does not ask again");
    }

    #[test]
    fn a_list_from_before_an_event_leaves_that_share_alone_and_takes_the_others() {
        let mut shares = Shares::default();
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        shares.apply(&view("sh-gone", "local", "s-1", json!([])));
        let seen = shares.mark();
        shares.apply(&view("sh-1", "local", "s-1", json!([requesting(1, "Alex")])));
        shares.apply(&view("sh-new", "local", "s-1", json!([])));
        shares.replace(&json!({ "shares": [view("sh-1", "local", "s-1", json!([])), view("sh-2", "local", "s-1", json!([]))], "machines": [] }), seen);
        assert!(shares.is_requesting("local/sh-1", 1), "the older list took a request away");
        assert!(shares.get("local/sh-new").is_some(), "the older list took a new share away");
        assert!(shares.get("local/sh-2").is_some() && shares.get("local/sh-gone").is_none());
        shares.replace_now(&json!({ "shares": [view("sh-1", "local", "s-1", json!([]))], "machines": [] }));
        assert!(!shares.is_requesting("local/sh-1", 1) && shares.get("local/sh-new").is_none(), "a list asked for after the events counts for all");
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
        shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "connected" }] }));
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
        shares.replace_now(&json!({ "shares": [view("box/sh-2", "box", "box/s-1", json!([requesting(2, "Sam")]))], "machines": [{ "name": "box", "state": "connected" }] }));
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
        shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "unreachable" }] }));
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
    fn every_live_share_of_a_conversation_is_listed_oldest_first() {
        let mut shares = Shares::default();
        let mut newer = view("sh-2", "local", "s-1", json!([]));
        newer["created_at"] = json!(20);
        let mut ended = view("sh-3", "local", "s-1", json!([]));
        ended["state"] = json!("ended");
        shares.apply(&newer);
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        shares.apply(&ended);
        shares.apply(&view("sh-4", "local", "s-2", json!([])));
        let ids: Vec<&str> = shares.live_of_conversation("s-1", "claude").iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["sh-1", "sh-2"]);
    }

    #[test]
    fn what_waits_for_the_host_counts_asks_and_messages_across_machines_and_skips_ended_shares_and_gone_guests() {
        let mut shares = Shares::default();
        let mut here = view("sh-1", "local", "s-1", json!([requesting(1, "Alex"), { "id": 2, "name": "Sam", "state": "allowed" }, { "id": 3, "name": "Jo", "state": "left" }]));
        here["proposals"] = json!([{ "id": "p1", "guest": 2, "state": "waiting" }, { "id": "p2", "guest": 2, "state": "approved" }, { "id": "p3", "guest": 3, "state": "waiting" }]);
        shares.apply(&here);
        let mut there = view("box/sh-2", "box", "box/s-1", json!([requesting(1, "Kim")]));
        there["proposals"] = json!([{ "id": "p1", "guest": 1, "state": "waiting" }]);
        shares.apply(&there);
        let mut done = view("box/sh-3", "box", "box/s-2", json!([requesting(1, "Pat")]));
        done["state"] = json!("ended");
        shares.apply(&done);
        assert_eq!(shares.waiting_for_host(), 4, "one ask and one message here, one ask and one message on box");
        let order: Vec<String> = shares.hosted().iter().map(|s| s.qualified_id()).collect();
        assert_eq!(order, ["box/sh-2", "local/sh-1"], "ended shares are not hosted; machines in name order");
    }

    #[test]
    fn a_machine_that_did_not_answer_is_listed_with_its_reason_until_it_answers() {
        let mut shares = Shares::default();
        shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "offline", "error": "connection refused" }, { "name": "pi", "state": "connecting" }, { "name": "ok", "state": "connected" }] }));
        assert_eq!(shares.unreachable(), [Unreachable { machine: "box".into(), error: "connection refused".into() }, Unreachable { machine: "pi".into(), error: "the link is connecting".into() }]);
        shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "connected" }] }));
        assert!(shares.unreachable().is_empty());
    }

    #[test]
    fn a_machine_that_did_not_answer_keeps_its_deadlines_and_a_later_answer_starts_them_again() {
        let machine_view = || {
            let mut v = view("box/sh-1", "box", "box/s-1", json!([{ "id": 1, "name": "Sam", "state": "lost", "words": ["a", "b"], "back_within_ms": 60_000 }]));
            v["ends_in_ms"] = json!(3_600_000);
            v
        };
        let mut shares = Shares::default();
        shares.replace_now(&json!({ "shares": [machine_view()], "machines": [{ "name": "box", "state": "connected" }] }));
        let held = shares.get("box/sh-1").unwrap().clone();
        let (ends, lost) = (held.ends_deadline.unwrap(), held.guests[0].lost_deadline.unwrap());

        shares.replace_now(&json!({ "shares": [], "machines": [{ "name": "box", "state": "offline", "error": "gone" }] }));
        let kept = shares.get("box/sh-1").expect("the machine did not answer: its share stays");
        assert_eq!((kept.ends_deadline, kept.guests[0].lost_deadline), (Some(ends), Some(lost)), "nothing is anchored again without an answer");

        std::thread::sleep(Duration::from_millis(5)); // timing: the new anchor must be later than the old one
        shares.replace_now(&json!({ "shares": [machine_view()], "machines": [{ "name": "box", "state": "connected" }] }));
        let again = shares.get("box/sh-1").unwrap();
        assert!(again.ends_deadline.unwrap() > ends && again.guests[0].lost_deadline.unwrap() > lost, "the answer counts its deadlines from its arrival");
    }

    #[test]
    fn sharing_is_announced_only_when_it_is_on_somewhere_or_something_is_shared_or_joined() {
        let mut shares = Shares::default();
        assert!(!shares.is_announced(false), "never turned on: nothing shows");
        assert!(shares.is_announced(true), "a joined share shows it");
        let box_machine: BTreeSet<String> = ["box".to_owned()].into();
        let on: BTreeMap<String, bool> = [("box".to_owned(), true)].into();
        assert!(shares.set_enabled(&box_machine, &on));
        assert!(!shares.set_enabled(&box_machine, &on), "the same answer moves nothing");
        assert!(shares.is_announced(false));
        assert!(!shares.set_enabled(&box_machine, &BTreeMap::new()), "a failed read keeps the machine on");
        assert!(shares.is_announced(false));
        assert!(shares.set_enabled(&box_machine, &[("box".to_owned(), false)].into()), "an answer of false turns it off");
        assert!(shares.set_enabled(&box_machine, &on));
        assert!(shares.set_enabled(&BTreeSet::new(), &BTreeMap::new()), "a machine that left is off");
        assert!(!shares.is_announced(false));
        shares.apply(&view("sh-1", "local", "s-1", json!([])));
        assert!(shares.is_announced(false), "a hosted share that has not ended shows it");
        let mut ended = view("sh-1", "local", "s-1", json!([]));
        ended["state"] = json!("ended");
        shares.apply(&ended);
        assert!(!shares.is_announced(false), "an ended one does not");
    }

    #[test]
    fn editor_is_a_role_the_host_sets_by_hand_and_no_code_or_link_offers_it() {
        assert_eq!(Role::HOSTABLE, [Role::Viewer, Role::Participant, Role::Editor], "no Admin");
        assert!(!Role::PICKABLE.contains(&Role::Editor), "the invite and code pickers never offer it");
        assert_eq!((Role::from_word("editor"), Role::from_hosted_word("editor")), (None, Some(Role::Editor)));
        assert_eq!((Role::Editor.word(), Role::Editor.label(), Role::Editor.phrase(), Role::Viewer.phrase()), ("editor", "Editor", "an Editor".to_owned(), "a Viewer".to_owned()));
        let share: Share = serde_json::from_value(role_view("editor", None)).unwrap();
        assert_eq!(share.guests[0].role, Role::Editor);
    }

    #[test]
    fn a_share_says_when_an_editor_waits_for_the_hosts_yes_and_an_older_daemon_says_nothing() {
        let with = |editors: Value| serde_json::from_value::<Share>(json!({ "id": "sh-1", "session": "s-1", "agent": "codex", "editors": editors })).unwrap().editors;
        assert!(with(json!({ "unasked": "codex is in Auto" })).unwrap().need_yes(), "the agent does not ask and nobody said yes");
        assert!(!with(json!({ "unasked": "codex is in Auto", "yes_by": { "kind": "person", "name": "hayden" } })).unwrap().need_yes(), "one yes covers the share");
        assert!(!with(json!({})).unwrap().need_yes(), "while the agent asks there is nothing to say yes to");
        let older: Share = serde_json::from_value(json!({ "id": "sh-1", "session": "s-1", "agent": "codex" })).unwrap();
        assert_eq!(older.editors, None);
    }

    #[test]
    fn held_diff_files_count_toward_what_the_share_asks_until_it_is_over() {
        let mut share: Share =
            serde_json::from_value(json!({ "id": "sh-1", "session": "s-1", "agent": "codex", "state": "live", "diff_held": [{ "path": ".env", "why": "looks like a key", "version": "v1" }] }))
                .unwrap();
        assert_eq!(share.diff_held, [HeldFile { path: ".env".into(), why: "looks like a key".into(), version: "v1".into() }]);
        assert_eq!(share.asking(), 1);
        share.state = ShareState::Ended;
        assert_eq!(share.asking(), 0, "an ended share asks nothing");
    }

    fn editor_share(approval_on: Option<&str>, proposals: Value) -> Value {
        let mut guest = json!({ "id": 1, "name": "Sam", "state": "allowed", "role": "editor" });
        if let Some(why) = approval_on {
            guest["approval_on"] = json!(why);
        }
        let mut raw = view("sh-1", "local", "s-1", json!([guest]));
        raw["proposals"] = proposals;
        raw
    }

    #[test]
    fn an_editor_whose_messages_start_to_wait_again_is_noted_once_and_a_new_editor_or_a_repeat_is_not() {
        let mut shares = Shares::default();
        let reason = "approval on: codex is in Auto";
        shares.apply(&editor_share(Some(reason), json!([])));
        assert!(shares.take_editor_notes().is_empty(), "the first view has nothing to compare");
        shares.apply(&editor_share(None, json!([])));
        shares.apply(&editor_share(Some(reason), json!([])));
        assert_eq!(shares.take_editor_notes(), [EditorNote::WaitsAgain { share: "local/sh-1".into(), guest: "Sam".into(), id: 1 }], "the brake went from holding to not holding");
        shares.apply(&editor_share(Some("approval on: codex is in Full access"), json!([])));
        assert!(shares.take_editor_notes().is_empty(), "a new reason while it waits already is no news");
        shares.apply(&role_view("participant", None));
        shares.apply(&editor_share(Some(reason), json!([])));
        assert!(shares.take_editor_notes().is_empty(), "a guest just made an Editor has no earlier state to lose");
    }

    #[test]
    fn a_message_that_did_not_reach_the_agent_is_noted_once_with_the_daemons_reason() {
        let mut shares = Shares::default();
        let waiting = json!([{ "id": "p1", "guest": 1, "author_name": "Sam", "text": "hi", "at": 1, "state": "waiting", "by_role": true }]);
        shares.apply(&editor_share(None, waiting));
        let failed = json!([{ "id": "p1", "guest": 1, "author_name": "Sam", "text": "hi", "at": 1, "state": "approved", "by_role": true, "decided_by": { "kind": "role", "name": "Editor Sam" }, "not_sent": "codex is not running" }]);
        shares.apply(&editor_share(None, failed.clone()));
        assert_eq!(shares.take_editor_notes(), [EditorNote::NotReached { share: "local/sh-1".into(), guest: "Sam".into(), agent: "claude".into(), reason: "codex is not running".into() }]);
        shares.apply(&editor_share(None, failed));
        assert!(shares.take_editor_notes().is_empty(), "the daemon repeating it is not a second toast");
    }

    fn proposal_json(decided_by: Option<(&str, bool)>, not_sent: bool) -> Value {
        let mut raw = json!({ "id": "p1", "guest": 1, "author_name": "Sam", "text": "hi", "at": 1, "state": "approved" });
        if let Some((kind, by_role)) = decided_by {
            raw["decided_by"] = json!({ "kind": kind, "name": "x" });
            raw["by_role"] = json!(by_role);
        }
        if not_sent {
            raw["not_sent"] = json!("codex is not running");
        }
        raw
    }

    #[test]
    fn a_failed_send_of_a_hosts_own_approve_is_no_editor_note_because_the_approve_call_shows_its_error() {
        for kind in ["person", "agent"] {
            let mut shares = Shares::default();
            shares.apply(&editor_share(None, json!([proposal_json(Some((kind, false)), false)])));
            shares.apply(&editor_share(None, json!([proposal_json(Some((kind, false)), true)])));
            assert!(shares.take_editor_notes().is_empty(), "{kind} decided it");
        }
    }

    #[test]
    fn a_role_decided_message_that_did_not_reach_the_agent_is_noted_once_also_when_it_arrives_already_failed() {
        let role = Some(("role", true));
        let mut shares = Shares::default();
        shares.apply(&editor_share(None, json!([proposal_json(role, false)])));
        shares.apply(&editor_share(None, json!([proposal_json(role, true)])));
        assert_eq!(shares.take_editor_notes().len(), 1);

        let mut shares = Shares::default();
        shares.apply(&editor_share(None, json!([])));
        shares.apply(&editor_share(None, json!([proposal_json(role, true)])));
        assert_eq!(shares.take_editor_notes().len(), 1, "a proposal absent before loses no toast");
        shares.apply(&editor_share(None, json!([proposal_json(role, true)])));
        assert!(shares.take_editor_notes().is_empty());
    }

    #[test]
    fn an_editors_row_says_its_messages_wait_whenever_the_daemon_gives_a_reason() {
        let editor = |why: Option<&str>| -> Guest { serde_json::from_value(json!({ "id": 1, "role": "editor", "approval_on": why })).unwrap() };
        let at_skip = editor(Some("approval on: claude is in Bypass permissions for Skip all permissions"));
        assert!(at_skip.role_now().starts_with("Suggests messages. You approve each one."), "{}", at_skip.role_now());
        assert!(!at_skip.role_now().contains("asks first"));
        assert!(editor(None).role_now().starts_with("Sends straight to the agent"));
    }

    #[test]
    fn the_approval_line_is_cleaned_and_an_empty_one_is_no_line() {
        let guest = |why: &str| -> Guest { serde_json::from_value(json!({ "id": 1, "approval_on": why })).unwrap() };
        assert_eq!(guest("approval on: codex is in Auto\u{202e}").approval_line().as_deref(), Some("approval on: codex is in Auto"));
        assert_eq!(guest("  ").approval_line(), None);
    }

    #[test]
    fn initials_come_from_the_first_two_words() {
        let guest = |name: &str| Guest {
            id: 1,
            name: name.into(),
            state: GuestState::Allowed,
            words: Vec::new(),
            path: None,
            back_within_ms: None,
            role: Role::default(),
            role_by: None,
            typing: false,
            approval_on: None,
            editor_effect: String::new(),
            answers: false,
            answer_note: None,
            lost_deadline: None,
        };
        assert_eq!(guest("Alex Kim").initials(), "AK");
        assert_eq!(guest("sam").initials(), "S");
        assert_eq!(guest("   ").initials(), "?");
        assert_eq!(guest("Ann Marie Jones").initials(), "AM");
        assert_eq!(guest("\u{202e}\u{200b}Alex Kim").initials(), "AK", "invisible characters are not a name's first letter");
    }

    #[test]
    fn a_guests_name_and_words_are_cleaned_in_one_place() {
        let guest = Guest {
            id: 1,
            name: "Al\u{202e}ex\u{200b}".into(),
            state: GuestState::Requesting,
            path: None,
            back_within_ms: None,
            role: Role::default(),
            role_by: None,
            typing: false,
            approval_on: None,
            editor_effect: String::new(),
            answers: false,
            answer_note: None,
            lost_deadline: None,
            words: vec!["le\u{200d}mon".into(), "\u{202e}orbit".into(), "\u{200b}".into()],
        };
        assert_eq!(guest.shown_name(), "Alex");
        assert_eq!(guest.shown_words(), "lemon-orbit");
        assert_eq!(Guest { name: "\u{200b}  ".into(), ..guest.clone() }.shown_name(), "A guest");
        assert_eq!(Guest { name: "x".repeat(100), ..guest }.shown_name().chars().count(), NAME_LIMIT);
    }

    /// The daemon's `shown_name` (crates/ktrlr-daemon/src/share/proposals.rs) holds the same table: the author line the agent gets and the name
    /// on the host's card must be one name.
    #[test]
    fn the_name_the_agent_is_told_is_the_one_shown_here() {
        for (raw, shown) in [
            ("Alex Kim", "Alex Kim"),
            ("  Alex  ", "Alex"),
            ("A\u{200B}l\u{FEFF}ex", "Alex"),
            ("\u{202E}Alex", "Alex"),
            ("Al\tex", "Alex"),
            ("\u{200B}\u{2060}", "A guest"),
            ("", "A guest"),
            ("   ", "A guest"),
            ("a guest", "a guest"),
            ("\u{E0041}Zoe", "Zoe"),
            ("x".repeat(41).as_str(), "x".repeat(40).as_str()),
        ] {
            assert_eq!(shown_name(raw), shown, "{raw:?}");
        }
    }

    fn with_guests(id: &str, state: &str, guests: &[(u8, &str)]) -> Value {
        let guests: Vec<Value> = guests.iter().map(|(n, s)| json!({ "id": n, "name": format!("Guest {n}"), "state": s })).collect();
        let mut raw = view(id, "local", "s-1", json!(guests));
        raw["state"] = json!(state);
        raw
    }

    fn role_view(role: &str, by: Option<(&str, &str)>) -> Value {
        let mut guest = json!({ "id": 1, "name": "Alex", "state": "allowed", "role": role });
        if let Some((kind, name)) = by {
            guest["role_by"] = json!({ "kind": kind, "name": name });
        }
        view("sh-1", "local", "s-1", json!([guest]))
    }

    #[test]
    fn a_guest_reads_its_role_and_who_set_it_and_a_guest_with_none_is_a_participant() {
        let raw = role_view("viewer", Some(("agent", "claude in Fix login (s-1)")));
        let share: Share = serde_json::from_value(raw).unwrap();
        assert_eq!(share.guests[0].role, Role::Viewer);
        assert_eq!(share.guests[0].role_by.as_ref().map(|by| by.kind), Some(DeciderKind::Agent));
        let bare: Share = serde_json::from_value(with_guests("sh-1", "live", &[(1, "allowed")])).unwrap();
        assert_eq!((bare.guests[0].role, bare.guests[0].role_by.clone()), (Role::Participant, None));
        let newer: Share = serde_json::from_value(role_view("admin", Some(("role", "x")))).unwrap();
        assert_eq!(
            (newer.guests[0].role, newer.guests[0].role_by.as_ref().map(|by| by.kind)),
            (Role::Other, Some(DeciderKind::Other)),
            "a word from a newer daemon is never a person and never a known role"
        );
    }

    #[test]
    fn a_role_an_agent_changed_is_queued_and_one_a_person_changed_is_not() {
        let mut shares = Shares::default();
        shares.apply(&role_view("participant", None));
        shares.apply(&role_view("viewer", Some(("person", "app"))));
        assert!(shares.take_role_changes().is_empty(), "a person's change is the host's own and needs no toast");
        shares.apply(&role_view("participant", Some(("agent", "claude in Fix login (s-1)"))));
        let news = shares.take_role_changes();
        assert_eq!(news, [RoleChange { share: "local/sh-1".into(), guest: "Alex".into(), role: Role::Participant, by: "claude in Fix login (s-1)".into() }]);
        shares.apply(&role_view("participant", Some(("agent", "claude in Fix login (s-1)"))));
        assert!(shares.take_role_changes().is_empty(), "the same view again is not a second change");
        for kind in ["unverified", "role"] {
            let role = if kind == "role" { "participant" } else { "viewer" };
            let mut shares = Shares::default();
            shares.apply(&role_view(if role == "viewer" { "participant" } else { "viewer" }, None));
            shares.apply(&role_view(role, Some((kind, ""))));
            assert_eq!(shares.take_role_changes().len(), 1, "{kind} is not a person");
        }
    }

    #[test]
    fn a_share_the_app_just_learned_of_queues_no_role_change() {
        let mut shares = Shares::default();
        shares.replace_now(&json!({ "shares": [role_view("viewer", Some(("agent", "claude in x (s-1)")))], "machines": [] }));
        assert!(shares.take_role_changes().is_empty());
    }

    #[test]
    fn a_requesting_guest_says_the_role_it_joins_with() {
        let mut raw = requesting(1, "Alex");
        raw["role"] = json!("viewer");
        let guest: Guest = serde_json::from_value(raw).unwrap();
        assert_eq!(guest.request_line(), "Joins as Viewer. Words: lemon-orbit");
        let mut shares = Shares::default();
        shares.apply(&view("sh-1", "local", "s-1", json!([{ "id": 1, "name": "Alex", "state": "requesting", "role": "viewer", "words": ["a", "b"] }])));
        assert_eq!(shares.take_requests()[0].role, Role::Viewer);
    }

    #[test]
    fn a_lost_guests_countdown_runs_from_how_long_the_host_says_it_has_left_and_the_time_since_the_view_arrived() {
        let lost = |lost_for_ms: u64| {
            let mut raw = with_guests("sh-1", "live", &[(1, "allowed"), (2, "lost")]);
            raw["guests"][1]["back_within_ms"] = json!(120_000 - lost_for_ms);
            raw
        };
        let mut shares = Shares::default();
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "allowed")]));
        let share = |shares: &Shares| shares.get("local/sh-1").cloned().unwrap();
        assert_eq!(share(&shares).lost_left(2, Instant::now()), None, "a guest who is in has no countdown");
        shares.apply(&lost(50_000));
        let (view, seen) = (share(&shares), Instant::now());
        let left = view.lost_left(2, seen).expect("a lost guest counts down");
        assert!(left <= Duration::from_secs(70) && left > Duration::from_secs(65), "50 s of 120 are gone when the view arrives: {left:?}");
        let after = view.lost_left(2, seen + Duration::from_secs(60)).expect("still counting");
        assert!(after <= Duration::from_secs(10) && after > Duration::from_secs(5), "{after:?}");
        assert_eq!(view.lost_left(2, seen + Duration::from_secs(500)), Some(Duration::ZERO), "past the grace nothing is left");
        shares.apply(&lost(110_000));
        assert!(share(&shares).lost_left(2, Instant::now()).unwrap() <= Duration::from_secs(10), "each view restates how long, so the countdown follows the host");
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "allowed")]));
        assert_eq!(share(&shares).lost_left(2, seen), None, "a guest who came back has none");
    }

    #[test]
    fn a_guest_whose_grace_ran_out_is_one_departure_and_a_voluntary_leave_is_none() {
        let mut shares = Shares::default();
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "allowed")]));
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "lost")]));
        assert!(shares.take_departures().is_empty(), "losing the connection is not leaving");
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "left")]));
        assert_eq!(shares.take_departures(), [Departure { share: "local/sh-1".into(), name: "Guest 2".into() }], "lost then left: the grace ran out");
        shares.apply(&with_guests("sh-1", "live", &[(1, "allowed"), (2, "left")]));
        assert!(shares.take_departures().is_empty(), "the daemon repeating it is not a second one");
        shares.apply(&with_guests("sh-1", "live", &[(1, "left"), (2, "left")]));
        assert!(shares.take_departures().is_empty(), "a guest who leaves of their own accord never passes through lost");
    }

    #[test]
    fn a_reconnect_listing_and_an_ended_share_note_departures_the_same_way() {
        let mut shares = Shares::default();
        shares.apply(&with_guests("sh-1", "live", &[(1, "lost")]));
        shares.replace_now(&json!({ "shares": [with_guests("sh-1", "live", &[(1, "left")])], "machines": [] }));
        assert_eq!(shares.take_departures().len(), 1, "a list that arrives after the grace ran out says so once");
        shares.apply(&with_guests("sh-2", "live", &[(1, "lost")]));
        shares.apply(&with_guests("sh-2", "ended", &[(1, "left")]));
        assert!(shares.take_departures().is_empty(), "the share ending says the rest");
    }

    #[test]
    fn the_hosts_view_gives_a_guests_path_the_codes_reason_and_what_waits() {
        let raw = json!({
            "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "code_off": "wrong_code", "ends_in_ms": 42 * 60_000u64,
            "guests": [{ "id": 1, "name": "Alex", "state": "allowed", "path": { "direct": true, "rtt_ms": 12 } }, { "id": 2, "name": "Sam", "state": "allowed", "path": { "direct": false, "rtt_ms": 84 } }, { "id": 3, "name": "Jo", "state": "left" }],
            "proposals": [{ "id": "p1", "guest": 1, "state": "waiting" }, { "id": "p2", "guest": 1, "state": "approved" }, { "id": "p3", "guest": 2, "state": "waiting" }],
        });
        let share: Share = serde_json::from_value(raw).unwrap();
        assert_eq!(share.code_off, Some(CodeOff::WrongCode));
        assert_eq!(share.guests[0].path.map(GuestPath::words).as_deref(), Some("direct, 12 ms"));
        assert_eq!(share.guests[1].path.map(GuestPath::words).as_deref(), Some("relay, 84 ms"));
        assert_eq!(share.guests[2].path, None);
        assert_eq!((share.waiting_of(1), share.waiting_of(2), share.waiting_of(3)), (1, 1, 0), "only waiting messages count");
        assert_eq!(share.holding_a_place(), 2, "a guest who left holds no place");
        let arrived = Instant::now();
        assert_eq!(share.clone().anchored(arrived).ends_in(arrived).map(ends_in_words).as_deref(), Some("ends in 42 min"));
        assert_eq!(share.anchored(arrived).ends_in(arrived + Duration::from_secs(60)).map(ends_in_words).as_deref(), Some("ends in 41 min"), "it counts down from when the view arrived");
        let unknown: Share = serde_json::from_value(json!({ "id": "sh-1", "session": "s", "agent": "a", "code_off": "something_new" })).unwrap();
        assert_eq!(unknown.code_off, Some(CodeOff::Unknown), "a reason a newer daemon adds does not break the view");
    }

    #[test]
    fn the_end_reads_in_whole_minutes_rounded_up_and_a_manual_share_has_none() {
        assert_eq!(ends_in_words(Duration::from_secs(41 * 60 + 1)), "ends in 42 min");
        assert_eq!(ends_in_words(Duration::from_secs(5)), "ends in 1 min");
        assert_eq!(ends_in_words(Duration::from_secs(3600)), "ends in 1 h");
        assert_eq!(ends_in_words(Duration::from_secs(3600 + 5 * 60)), "ends in 1 h 5 min");
        assert_eq!(ends_in_words(Duration::ZERO), "ends now");
        let manual: Share = serde_json::from_value(view("sh-1", "local", "s-1", json!([]))).unwrap();
        assert_eq!(manual.anchored(Instant::now()).ends_in(Instant::now()), None);
    }

    fn with_invite(off: Option<&str>) -> Value {
        let mut share = view("sh-1", "local", "s-1", json!([]));
        share["invite"] = json!({ "role": "viewer", "uses": 4, "used": 2, "expires_in_ms": 60_000u64, "denials": 5, "off": off });
        share
    }

    #[test]
    fn an_invite_that_turns_itself_off_is_news_once_and_one_the_host_turned_off_is_not() {
        let mut shares = Shares::default();
        shares.apply(&with_invite(None));
        assert!(shares.take_invite_ends().is_empty(), "a link that works is no news");
        shares.apply(&with_invite(Some("expired")));
        shares.apply(&with_invite(Some("expired")));
        let ends = shares.take_invite_ends();
        assert_eq!(ends, [InviteEnd { share: "local/sh-1".into(), agent: "claude".into(), why: InviteOff::Expired, uses: 4, denials: 5 }], "once, though the daemon said it twice");

        shares.apply(&with_invite(None));
        shares.apply(&with_invite(Some("off")));
        assert!(shares.take_invite_ends().is_empty(), "Turn off is the host's own act");
        shares.apply(&with_invite(None));
        shares.apply(&with_invite(Some("used_up")));
        shares.apply(&with_invite(None));
        shares.apply(&with_invite(Some("denials")));
        assert_eq!(shares.take_invite_ends().iter().map(|end| end.why).collect::<Vec<_>>(), [InviteOff::UsedUp, InviteOff::Denials], "each change raises its own");

        let mut one = with_invite(None);
        one["invite"]["uses"] = json!(1);
        shares.apply(&one);
        one["invite"]["off"] = json!("used_up");
        shares.apply(&one);
        assert!(shares.take_invite_ends().is_empty(), "the host allowed the one guest a moment ago");
    }

    #[test]
    fn a_link_that_was_off_when_the_app_first_saw_the_share_is_no_news() {
        let mut shares = Shares::default();
        shares.apply(&with_invite(Some("expired")));
        shares.replace_now(&json!({ "shares": [with_invite(Some("expired"))], "machines": [] }));
        assert!(shares.take_invite_ends().is_empty());
    }

    #[test]
    fn the_invite_counts_down_from_the_time_the_host_sent_and_the_link_is_cut_for_screens() {
        let arrived = Instant::now();
        let share = serde_json::from_value::<Share>(with_invite(None)).unwrap().anchored(arrived);
        let invite = share.invite.unwrap();
        assert_eq!(invite.left(arrived + Duration::from_secs(20)), Some(Duration::from_secs(40)));
        assert_eq!(invite.uses - invite.used, 2);
        assert_eq!(masked_link("ktrlr://join#invite-k7m2qxabcdefghijklmnopqrstuvwxyz234567abcdefghijkl"), "ktrlr://join#invite-k7m2qx\u{2026}");
        assert_eq!(masked_link("7-amber-kelp-lemon"), "7-amber-kelp-lemon", "a code is not an invite link");
        let newer: Invite = serde_json::from_value(json!({ "off": "a_reason_from_later" })).unwrap();
        assert_eq!(newer.off, Some(InviteOff::Unknown), "a reason this app does not know still reads as off");
    }
}
