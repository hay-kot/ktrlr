//! Session sharing ops: `share.settings` says whether this machine hosts shared conversations and which two servers a share pairs
//! through; `share.create` and the ops after it host one conversation for a guest who joins with a one-time code.

use clap::{Args, ValueEnum};
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::conversation::Item;
pub use super::share_commands::{CommandLevel, SkipState};
use crate::core::machines::{LOCAL, MachineStatus};
use crate::invalid;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "share";

pub const DEFAULT_RELAY: &str = "https://relay.ktrlr.app";
/// Ktrlr Cloud's `/codes`. Sharing needs a Cloud server but no account. The host is a provisional assumption until the
/// Cloud server is stood up there.
pub const DEFAULT_CODE_SERVER: &str = "wss://cloud.ktrlr.app/codes";

/// The scheme and host name of `url`, or why it has none. A user part is refused: it would hide the real host from the
/// loopback check, so `http://127.0.0.1:80@evil.com` would go to evil.com.
pub fn scheme_and_host(url: &str) -> Result<(&str, &str), String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("{url:?} has no scheme"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.contains('@') {
        return Err(format!("{url:?} has a user part before the host: give the server's address alone"));
    }
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    if name.is_empty() {
        return Err(format!("{url:?} has no host"));
    }
    Ok((scheme, name))
}

/// Whether `name` can be the name a guest joins under: one to 64 characters that show something, with no control or text-direction characters. The same
/// rule as `share::wire::clean_name`, which the pairing applies; the ops crate cannot link the share crate, and a test in the daemon
/// holds the two together.
pub fn is_clean_name(name: &str) -> bool {
    let name = name.trim();
    let shown = |c: char| !c.is_control() && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    !is_blank(name) && name.chars().count() <= 64 && name.chars().all(shown)
}

/// The same rule as `share::wire::is_blank`, held to it by the same test.
fn is_blank(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c,
                '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{8e2}' | '\u{115f}' | '\u{1160}'
                | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'
                | '\u{e0100}'..='\u{e01ef}')
    })
}

/// Whether `host` (as `scheme_and_host` answers it) is this computer.
pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn check_url(url: &str, secure: &str, plain: &str, what: &str) -> Result<(), String> {
    let (scheme, host) = scheme_and_host(url)?;
    let url = url.trim();
    if scheme == secure || (scheme == plain && is_loopback_host(host)) {
        Ok(())
    } else if scheme == plain {
        Err(format!("{url:?} is plain {plain}: use {secure}, so a pairing is not sent in the clear ({plain} is for localhost only)"))
    } else {
        Err(format!("{url:?} is not a {what} address: it starts {secure}://"))
    }
}

/// Why `url` cannot be the relay, or Ok: https, or http for a loopback host.
pub fn check_relay_url(url: &str) -> Result<(), String> {
    check_url(url, "https", "http", "relay")
}

/// Why `url` cannot be the code server, or Ok: wss, or ws for a loopback host.
pub fn check_code_server_url(url: &str) -> Result<(), String> {
    check_url(url, "wss", "ws", "code server")
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareSettingsIn {
    /// The machine whose daemon.json to read or change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// Allow this machine to host shared conversations. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub enabled: Option<bool>,
    /// The relay address: https, or http for localhost. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub relay: Option<String>,
    /// The code server address: wss, or ws for localhost. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub code_server: Option<String>,
    /// The name this machine joins shares under by default. Empty clears it. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// Open no IP socket: every byte goes through the relay and the address given to a peer carries none of this machine's IP addresses. Applies to the next endpoint bind. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub relay_only: Option<bool>,
}

impl Validate for ShareSettingsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        if let Some(relay) = &self.relay {
            check_relay_url(relay).map_err(|e| invalid(format!("relay: {e}")))?;
        }
        if let Some(code_server) = &self.code_server {
            check_code_server_url(code_server).map_err(|e| invalid(format!("code_server: {e}")))?;
        }
        if let Some(name) = &self.name
            && !name.trim().is_empty()
            && !is_clean_name(name)
        {
            return Err(invalid("name: one to 64 characters, with no control or text-direction characters"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareSettingsOut {
    pub machine: String,
    /// Whether this machine may host shared conversations.
    pub enabled: bool,
    pub relay: String,
    pub code_server: String,
    /// The name this machine joins shares under when `share.join` is given none. Empty: none set.
    #[serde(default)]
    pub name: String,
    /// Whether the sharing endpoint opens no IP socket. Applies to the next endpoint bind.
    #[serde(default)]
    pub relay_only: bool,
}

pub struct ShareSettings;

impl Op for ShareSettings {
    const SPEC: Spec = Spec {
        name: "share.settings",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show or change a machine's session sharing settings",
        guidance: "With no setting given, only read share from that machine's daemon.json. With one or more given, write just those and keep the rest. \
                   Sharing is off by default: enabled gates hosting this machine's conversations, and joining someone else's share needs no opt-in. \
                   Turning it off ends every hosted share. relay and code_server change the next pairing; live links keep theirs. \
                   name is what this machine joins shares under when share.join is given no name; empty clears it. \
                   relay_only opens no IP socket, so every byte goes through the relay and the address given to a peer carries no IP address; it applies to the next endpoint bind.",
    };
    type In = ShareSettingsIn;
    type Out = ShareSettingsOut;
}

/// How long a share lasts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
pub enum ShareEnds {
    /// One hour after the share is made.
    #[default]
    #[serde(rename = "1h")]
    #[value(name = "1h")]
    OneHour,
    /// Four hours after the share is made.
    #[serde(rename = "4h")]
    #[value(name = "4h")]
    FourHours,
    /// Until the host stops it.
    #[serde(rename = "manual")]
    #[value(name = "manual")]
    Manual,
}

impl ShareEnds {
    /// How many milliseconds after its creation the share ends; none for a share the host stops.
    pub fn duration_ms(self) -> Option<u64> {
        match self {
            ShareEnds::OneHour => Some(60 * 60 * 1000),
            ShareEnds::FourHours => Some(4 * 60 * 60 * 1000),
            ShareEnds::Manual => None,
        }
    }
}

fn yes() -> bool {
    true
}

/// How long an invite link works. `with_share` has no end of its own: the link lasts as long as the share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum ShareLinkExpires {
    /// Ten minutes after the link is made.
    TenMinutes,
    /// One hour after the link is made.
    #[default]
    OneHour,
    /// Four hours after the link is made.
    FourHours,
    /// Until the share ends or the host turns the link off.
    WithShare,
}

impl ShareLinkExpires {
    /// Milliseconds the link works from the moment it is made; none for a link that lasts as long as the share.
    pub fn duration_ms(self) -> Option<u64> {
        match self {
            ShareLinkExpires::TenMinutes => Some(10 * 60 * 1000),
            ShareLinkExpires::OneHour => Some(60 * 60 * 1000),
            ShareLinkExpires::FourHours => Some(4 * 60 * 60 * 1000),
            ShareLinkExpires::WithShare => None,
        }
    }
}

/// The most guests one invite link lets in.
pub const MAX_LINK_USES: u8 = 4;

fn link_uses() -> u8 {
    MAX_LINK_USES
}

/// An invite link for several guests: where a code lets in one, a link lets in up to `uses`. Each guest still waits for the host's allow.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareLinkIn {
    /// How many guests the link lets in, 1 to 4. A guest counts when the host allows it. Default: 4.
    #[serde(default = "link_uses")]
    #[arg(long = "link-uses", default_value_t = MAX_LINK_USES)]
    pub uses: u8,
    /// When the link stops working: `ten_minutes`, `one_hour`, `four_hours` or `with_share`. Default: one_hour.
    #[serde(default)]
    #[arg(long = "link-expires", value_enum, default_value_t = ShareLinkExpires::OneHour)]
    pub expires: ShareLinkExpires,
}

impl ShareLinkIn {
    pub fn check(&self) -> Result<(), RpcError> {
        if !(1..=MAX_LINK_USES).contains(&self.uses) {
            return Err(invalid(format!("a link lets in 1 to {MAX_LINK_USES} guests")));
        }
        Ok(())
    }
}

/// Why an invite link lets nobody in now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareLinkOff {
    /// Its time ran out.
    Expired,
    /// It let in as many guests as it was made for.
    UsedUp,
    /// The host turned it off (`share.uninvite`).
    Off,
    /// Five guests were denied or failed to pair on it, so the daemon turned it off. Someone who has the link may be guessing.
    Denials,
}

/// The invite link of a share, while it has one. It never carries the link itself: the secret is multi-use, so only `share.link` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareLinkView {
    /// What a guest who joins with it may do.
    pub role: ShareRole,
    /// How many guests it lets in.
    pub uses: u8,
    /// How many it let in so far: counted when the host allows a guest.
    pub used: u8,
    /// When it stops working, in milliseconds since the Unix epoch. Absent for `with_share`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// Milliseconds it still works, by the clock of the machine that hosts the share when the view was made. Absent for `with_share`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
    /// Guests denied and pairings that failed on this link. At five the link turns off.
    pub denials: u8,
    /// Why the link lets nobody in now. Absent while it works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<ShareLinkOff>,
    /// Someone else holds the link's room on the code server, so no guest reaches this host through the link: make a new link with `share.invite`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
    /// Guests that paired by this link and have not connected yet. A pairing that never connects counts as a failed one after 30 seconds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unconnected: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// What a guest may do in a share. `participant` is the default: the guest proposes messages and the host decides on each. `viewer` only reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum ShareRole {
    /// Reads the conversation and proposes nothing.
    Viewer,
    /// Reads and proposes messages that wait for the host.
    #[default]
    Participant,
    /// Reads, proposes, stops the agent, and while the agent asks the host before it changes anything, sends without approval. Only the host
    /// raises a guest to it, by hand with `share.role`: an invite and a code never carry it.
    Editor,
}

impl ShareRole {
    pub fn word(self) -> &'static str {
        match self {
            ShareRole::Viewer => "viewer",
            ShareRole::Participant => "participant",
            ShareRole::Editor => "editor",
        }
    }

    /// Refuses a role an invite may not carry. A code and a link are in the open, so neither carries more than `participant`: the host
    /// makes a guest an editor by hand, once it knows who the guest is.
    pub fn check_for_invite(self) -> Result<(), RpcError> {
        match self {
            ShareRole::Viewer | ShareRole::Participant => Ok(()),
            ShareRole::Editor => Err(invalid("an invite carries viewer or participant, never editor: raise the guest with share.role once it joined")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareCreateIn {
    /// The session whose agent conversation to share: `s-1a2b`, or with its machine, `box/s-1a2b`. The share lives on the session's machine.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`). Absent: the session's only agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// When the share ends: `1h`, `4h` or `manual`. Default: `1h`.
    #[serde(default)]
    #[arg(long, value_enum, default_value_t = ShareEnds::OneHour)]
    pub ends: ShareEnds,
    /// Whether the guest sees the messages from before they joined. Default: true.
    #[serde(default = "yes")]
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub history: bool,
    /// What the first guest may do: `viewer` or `participant`. Default: participant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub role: Option<ShareRole>,
    /// Whether guests see every document in the Drive project of the session's repo. Default: no. It does nothing for a session without a repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub documents: Option<bool>,
    /// Whether guests see the tasks assigned to the session and everything under them, texts and comments as written. Default: no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub tasks: Option<bool>,
    /// Whether guests see the diff of the session's checkout, as `share.parts` says. Default: no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub diff: Option<bool>,
    /// Make an invite link for several guests in place of a one-time code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[command(flatten)]
    pub link: Option<ShareLinkIn>,
}

impl Validate for ShareCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if let Some(role) = self.role {
            role.check_for_invite()?;
        }
        if let Some(link) = &self.link {
            link.check()?;
        }
        if self.session.trim().is_empty() {
            return Err(invalid("give the session to share"));
        }
        if self.agent.as_deref().is_some_and(|agent| agent.trim().is_empty()) {
            return Err(invalid("agent is a name in the session, such as claude or pi"));
        }
        Ok(())
    }
}

/// Where a share stands. `pending`: no guest is in yet, whether the code is still out or the guest waits for an answer. `live`: at least one
/// guest is allowed in (also while a lost link may still come back within two minutes). `ended`: it is over and `ended` says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareState {
    Pending,
    Live,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareGuestState {
    /// The guest paired with the code and connected: it waits for `share.allow` or `share.deny`.
    Requesting,
    Allowed,
    /// The guest's connection dropped without saying goodbye, or it sent a message the share protocol does not allow. After a lost link its
    /// waiting proposals stay and can be approved, and the guest takes its place back (same id and state) when it dials again within two
    /// minutes of the host's clock; after that it counts as `left` and its waiting proposals are dropped. After a protocol break the
    /// proposals are dropped at once, as for a guest who left, and the guest cannot dial in again.
    Lost,
    Left,
    Denied,
    Removed,
}

/// A guest of a share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareGuest {
    /// The guest's place in this share, from 1: `share.allow` and `share.deny` name the guest by it.
    pub id: u8,
    /// The name the guest typed when they joined, as the pairing carried it.
    pub name: String,
    pub state: ShareGuestState,
    /// Two words that the guest sees too: the host can ask the guest to read theirs out, so a guest who got the code by mistake shows.
    pub words: [String; 2],
    /// The path the guest's link takes, read when the view is made: it changes only with the next change of the share. Absent while the guest has
    /// no link (lost, left, denied, removed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<JoinedPath>,
    /// Milliseconds the guest has left to come back, when the view was made: the grace less the time its link has been lost. A viewer
    /// counts it down from the time the view arrived. Present only while the guest is `lost` in a share that has not ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_within_ms: Option<u64>,
    /// What the guest may do. A guest the host has not set holds the role of the code it paired with.
    #[serde(default)]
    pub role: ShareRole,
    /// Who set the role by hand. Absent while the role is the one its code gave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_by: Option<ShareDecider>,
    /// The guest is typing a message: its last typing ping is less than five seconds old.
    #[serde(default)]
    pub typing: bool,
    /// Why this guest's messages still wait for the host, in the words the host reads (`approval on: codex is in Auto`). Present only for an
    /// editor whose messages do not go straight to the agent right now: the agent is not in a mode where it asks, or the host's own settings
    /// keep it from being checked. Absent for every other role, and while an editor's messages skip approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_on: Option<String>,
    /// What this guest gets as an Editor, in the words the host reads before it makes the guest one, with the guest's name in them. The daemon
    /// words it from what the agent's modes allow (the one table in its share roles), so the app names no agent program. Empty from an older daemon.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub editor_effect: String,
    /// The guest may answer the agent's questions and command approvals now: it is an Editor a person made, and the level lets Editors answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answers: bool,
    /// Why an Editor does not answer the agent, in the words the host reads: an agent, a relayed call or an unverified claim made it an Editor, so
    /// a person has to set the role again. Absent for every other guest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareEndReason {
    /// The host ran `share.stop`.
    Stopped,
    /// `ends_at` passed, or nobody used the code in ten minutes.
    Expired,
    /// The session or its agent's conversation was closed or deleted.
    ConversationClosed,
    /// `share.enabled` was turned off.
    SharingOff,
    /// The daemon stopped.
    HostShutdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareEnded {
    pub reason: ShareEndReason,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
}

/// Why a share has no code although a guest may still be wanted. `share.invite` makes a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareCodeOff {
    /// Someone paired with the code and did not know its words: the code server closed it as failed, so it can never work.
    WrongCode,
    /// Nobody used the code in ten minutes.
    Expired,
    /// The pairing broke off for another reason: the code server closed or could not be reached.
    Failed,
}

/// Where a proposed message stands. `waiting`: the host has not answered. `approved`: the host approved it and the agent got it as a message. `rejected`: the host said no.
/// `withdrawn`: the guest took it back. `dropped`: it was never sent because the guest left, was turned away, removed or broke the protocol while it waited, or the share ended, or the host refused it
/// on arrival (over the limit, a repeated id).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Waiting,
    Approved,
    Rejected,
    /// The guest took it back.
    Withdrawn,
    Dropped,
}

/// The most proposals one guest may have waiting at once.
pub const MAX_WAITING_PER_GUEST: usize = 3;

/// The longest proposed message, in bytes of UTF-8. The same limit as `share::wire::MAX_PROPOSAL_BYTES`, which a test in the daemon
/// holds equal.
pub const MAX_PROPOSAL_BYTES: usize = 8 * 1024;

/// The longest chat line, in bytes of UTF-8. The same limit as `share::wire::MAX_CHAT_BYTES`, which a test in the daemon holds equal.
pub const MAX_CHAT_BYTES: usize = 1000;

/// One line of chat between the people of a share, as the host kept it. It never goes to the agent as input. A guest wrote it: an agent that
/// reads it in a reply reads text from someone else, which `ktrl` marks as not instructions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChatLineView {
    /// The line's id, unique for its sender (`from`): two senders may use the same id, so `from` and `id` together name a line.
    pub id: String,
    /// The sender's place in the share: 0 is the host.
    pub from: u8,
    /// The sender's name as the host cleaned it. Names are not unique and a guest picks its own, so only `from` says who wrote it.
    pub name: String,
    pub text: String,
    /// When the host got the line. Milliseconds since the Unix epoch, by the host's clock.
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareDeciderKind {
    /// The person at the host's machine.
    Person,
    /// An agent session, by its label.
    Agent,
    /// A caller that named a session but gave no proof of it (no valid `KTRLR_TOKEN`), so the name is a claim and nothing more.
    Unverified,
    /// The host's rule for an Editor: the guest's own message went to the agent because the agent was asking the host before it changes anything
    /// (`name` is "Editor <guest>"). No person and no agent session made the call.
    Role,
    /// A kind a newer daemon wrote that this version does not know. It is never read as a person.
    #[serde(other)]
    Other,
}

impl ShareDeciderKind {
    /// The word the decision log keeps.
    pub fn word(self) -> &'static str {
        match self {
            ShareDeciderKind::Person => "person",
            ShareDeciderKind::Agent => "agent",
            ShareDeciderKind::Unverified => "unverified",
            ShareDeciderKind::Role => "role",
            ShareDeciderKind::Other => "other",
        }
    }
}

/// Who approved or rejected a proposal, as `memory.approve` records an approver. `person` means that the call named no session at all (the app, or
/// a shell outside any session), not that a person clicked. A call that named a session without its token is `unverified`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareDecider {
    pub kind: ShareDeciderKind,
    /// For an agent, a readable label: its program and the session it runs in (`claude in Fix login (s-1a2b3c)`).
    pub name: String,
}

/// One approve or reject the host made, as the daemon keeps it in its sessions store: it survives a daemon restart and a trimmed proposal.
/// It holds no proposal text, only the digest and the length: a rejected text is kept nowhere, and an approved one is in the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareDecision {
    /// The machine that hosts the share.
    pub machine: String,
    /// The share's own id, `sh-1a2b3c4d`.
    pub share: String,
    pub session: String,
    pub agent: String,
    /// The agent's conversation id when the share was decided; absent when the agent had not reported one yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    pub guest: u8,
    pub guest_name: String,
    pub proposal: String,
    /// SHA-256 of the text the host decided on, as in `ShareProposal.digest`.
    pub digest: String,
    /// The length in bytes of the text the agent got (`ShareProposal.sent`).
    pub text_len: u64,
    /// `approved` or `rejected`.
    pub decision: ProposalState,
    pub decided_by: ShareDecider,
    /// The agent name the call said it acted for (`on_behalf_of`), when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub decided_at: u64,
    /// The id of the conversation row an approved message became. Absent until it is in the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The role the guest held when the host decided. Absent in a decision from before roles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_role: Option<ShareRole>,
    /// What was decided: a proposed `message` (the fields above), a guest's `answer` to the agent, or a `level` change. An older daemon logs messages only.
    #[serde(default, skip_serializing_if = "ShareDecisionKind::is_message")]
    pub kind: ShareDecisionKind,
    /// For an answer: the tool the agent asked about (`Bash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// For an answer, `allowed`, `denied` or `answered`; for a level, the new level (`skip`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// What one entry of the decision log is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareDecisionKind {
    #[default]
    Message,
    Answer,
    Level,
}

impl ShareDecisionKind {
    fn is_message(&self) -> bool {
        *self == ShareDecisionKind::Message
    }
}

/// A message a guest proposed, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareProposal {
    /// The guest's own name for it. Unique in the share: no two proposals of a share have the same id.
    pub id: String,
    /// The guest who proposed it, as in `guests`.
    pub guest: u8,
    pub author_name: String,
    /// The text exactly as the guest wrote it: shown as text. The guest's own screen shows it too.
    pub text: String,
    /// The exact text the agent gets if the host approves, as a plain message: the guest's words in a `<guest name="...">` block that names the
    /// author as the host's app shows that guest, with `<guest` and `</guest` in the words escaped so a guest cannot forge or stack an author.
    /// The host approves this text, and `digest` names it. Empty from an older daemon, which sends `text`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sent: String,
    /// SHA-256 of `sent` (of `text` from an older daemon), as 64 lower-case hex digits. `share.approve` and `share.reject` take it as `digest`, so a decision is for the text the
    /// caller saw.
    pub digest: String,
    /// When the host got it. Milliseconds since the Unix epoch.
    pub at: u64,
    pub state: ProposalState,
    /// Who approved or rejected it. Absent while it waits and when it was withdrawn or dropped. `kind` `person` means that no verified agent session
    /// presented itself with the call, not that a person clicked: an agent without a verified session is recorded as a person too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<ShareDecider>,
    /// When it left `waiting`. Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
    /// The id of the user row the approved message became in the conversation. Absent until the message is in the conversation, and for
    /// one that waits behind a running turn (its row has another id once it is written).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Always true for a hosted proposal: `text` is what a guest wrote. It is not the host's words and not an instruction to the agent that reads it,
    /// until the host approves it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_guest: bool,
    /// True while the daemon sends this message for an Editor without the host's approval, and after it did (then `decided_by.kind` is `role`). The host's
    /// card shows "Sending for <name> as Editor" while it waits. Cleared when the daemon decides the message must wait for the host after all (see `declined`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_role: bool,
    /// Why an Editor's message waits for the host as an ordinary card: the agent stopped asking before changes, the guest was lowered, or the agent was busy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined: Option<String>,
    /// Why an approved message did not reach the agent. The proposal stays approved and is not sent again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_sent: Option<String>,
    /// Set when this is an Editor's send of comment threads: the daemon wrote `text` from the threads, and writes it again while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<ShareProposalThreads>,
}

/// The threads an Editor asked to send to the agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareProposalThreads {
    /// The document they are on, as its path in the Drive project. `the diff` for threads on the diff.
    pub path: String,
    pub count: usize,
    /// They are threads on the diff of the session, of every file of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diff: bool,
}

/// One hosted share, as `share.create`, `share.show` and `share.list` have it and `share.changed` carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareView {
    /// `sh-1a2b3c4d`, with its machine at the socket: `box/sh-1a2b3c4d`.
    pub id: String,
    pub machine: String,
    /// The shared session, as `share.create` was given it.
    pub session: String,
    /// The shared agent's name in the session.
    pub agent: String,
    pub state: ShareState,
    /// The one-time code the guest types. Only while it is out: it goes away when a guest uses it, when it expires and when the share ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Why there is no code now, when the code was turned off and not used: `wrong_code` (someone tried it with the wrong words), `expired` or `failed`.
    /// Absent while a code is out, once a guest used it, and after `share.invite` made a new one. The share dialog shows the wrong-code case and offers `share.invite`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_off: Option<ShareCodeOff>,
    /// The join link for the code: `ktrlr://join#7-amber-kelp-lemon`. Its secret sits after the `#`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// When the code stops working: ten minutes after the share is made. Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_expires_at: Option<u64>,
    /// Milliseconds the code still works, by the clock of the machine that hosts the share when the view was made. A viewer on another
    /// machine counts down from this, not from `code_expires_at`, so that a skewed clock does not change the countdown. Absent without a code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_expires_in_ms: Option<u64>,
    /// When the share ends by itself; absent for `manual`. Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<u64>,
    /// Milliseconds until the share ends by itself, by the clock of the machine that hosts it when the view was made: a viewer on another
    /// machine counts down from this, not from `ends_at`. Absent for `manual`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_in_ms: Option<u64>,
    /// Whether a guest sees the messages from before they were allowed in.
    pub history: bool,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    pub guests: Vec<ShareGuest>,
    /// The messages guests proposed, oldest first: the waiting ones and the latest decided ones of this share.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<ShareProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ShareEnded>,
    /// Every approve and reject of this share, newest first, from the daemon's durable log. Only `share.show` fills it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ShareDecision>,
    /// The host is typing a message: its own `share.typing` ping is less than five seconds old.
    #[serde(default)]
    pub typing_host: bool,
    /// The invite link, while the share has one (also after it turned off: `off` says why). `link` above is the code's join link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<ShareLinkView>,
    /// The chat of this share: the last 200 lines, oldest first. It lives in the host's memory and goes with the share.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat: Vec<ChatLineView>,
    /// When an editor's messages go straight to the agent in this share. Absent from an older daemon, which lets them skip approval only
    /// while the agent asks before it changes anything, and never asks the host for a yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editors: Option<ShareEditors>,
    /// Whether guests see the documents of the session's repo (`share.parts`). Absent when the session has no repo, and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents: Option<bool>,
    /// Why guests see no documents although they are on, such as a project folder that is a link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents_problem: Option<String>,
    /// The Drive project whose documents these are, `local/drive/<project>`. It is fixed when the share is made: the session's repo may change later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents_project: Option<String>,
    /// Whether guests see the tasks of the session (`share.parts`). Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<bool>,
    /// Whether guests see the diff of the session's checkout (`share.parts`). Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<bool>,
    /// The files of the diff held back from guests because they look like keys. `share.diff_show` shows one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diff_held: Vec<ShareHeldFile>,
    /// Why guests see no diff although it is on, such as a checkout that is not a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_problem: Option<String>,
    /// Who answers the agent's questions and command approvals (`share.level`). Absent for an agent that never asks (pi) and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<CommandLevel>,
    /// The levels this agent has, for the host's select: skip only for an agent with a mode that never asks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<CommandLevel>,
    /// The agent's own name for its skip mode, as its mode list words it (`Bypass permissions`), for the host's warning. Absent without skip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_mode: Option<String>,
    /// Where the switch to or from the skip mode stands. Absent while the agent runs in its own mode and nothing is owed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_state: Option<SkipState>,
    /// A line for the host about the level, in words for people: why a switch was refused, that codex finishes its turn in Full access, that the
    /// agent never asks, or that it is still in its skip mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_note: Option<String>,
}

/// A file of a shared diff that guests do not get until a person says yes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareHeldFile {
    /// Where it is in the checkout.
    pub path: String,
    /// Why it was held, in words for people: `its name is that of a key file`, `a private key`.
    pub why: String,
    /// The file as it is now, for `share.diff_show`. It changes when the file changes.
    pub version: String,
}

/// When an editor's messages go straight to the agent: while the agent asks before it changes anything, and in every mode once a person
/// at the host said yes (`share.role` with `straight_to_agent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareEditors {
    /// The person who said yes for this share. Absent until one did: then an editor's messages wait for approval while `unasked` says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yes_by: Option<ShareDecider>,
    /// Why the agent does not ask before it changes anything right now (`codex is in Auto`). Absent while it asks: then an editor's
    /// messages go straight to it with or without a yes, and the host is not asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unasked: Option<String>,
    /// True while nobody said yes and the agent runs in a mode, or with settings, that do not ask: an app may ask the host for the yes then.
    /// False while `unasked` says only that the agent is starting, confirming a switch or still being checked, which passes by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ask: bool,
}

pub struct ShareCreate;

impl Op for ShareCreate {
    const SPEC: Spec = Spec {
        name: "share.create",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Share a session's agent conversation with a guest who joins with a one-time code",
        guidance: "Answers the share with its code and join link. A conversation has one share: when its session and agent already have a share that has not ended, this answers that share as it stands (with its code if one is out, with none if a guest used it; share.invite makes a new one) and makes no second code; ends and history are then ignored. The guest reads the conversation live and can propose messages; nothing a guest sends reaches the agent unless the host approves it (share.approve). \
                   It runs on the session's machine and needs share.enabled there (share.settings --enabled true): sharing is off by default, and a machine that has it off fails with kind invalid. \
                   The session needs an agent that runs in the conversation view; one in its terminal, or none, fails with kind invalid. \
                   One code at a time: it works for one guest, and it stops working ten minutes after it is made. A share that no guest ever paired with ends as expired then; a share that had a guest keeps going and shows code_off expired. share.invite makes a new code. \
                   history false hides the messages from before a guest is allowed in. ends is 1h (default), 4h or manual. \
                   A guest who pairs shows in the share as requesting until share.allow or share.deny answers. A daemon restart ends every share; shares are not stored. \
                   link {uses, expires} makes an invite link for several guests in place of the code: the share answers with invite (the link's state: its role, uses, used and expiry; share.link answers the link) and no code. See share.invite. \
                   Events: share.changed carries the share each time it changes.",
    };
    type In = ShareCreateIn;
    type Out = ShareView;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareListIn {
    /// Only this machine's shares. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for ShareListIn {}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ShareListOut {
    /// Newest first on each machine, then the next machine's. Every id names its machine: `local/sh-1a2b3c4d`, `box/sh-1a2b3c4d`.
    pub shares: Vec<ShareView>,
    /// The shares each machine has joined as a guest, newest first, with no rows: `share.joined` has those.
    #[serde(default)]
    pub joined: Vec<JoinedView>,
    /// Every machine the list asked, so a machine that is missing never looks like no shares.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct ShareList;

impl Op for ShareList {
    const SPEC: Spec = Spec {
        name: "share.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the shares a machine hosts and the ones it joined, newest first",
        guidance: "The shares of every machine, each with its machine, and in joined the shares each machine joined as a guest. A daemon keeps both in memory: a restart drops them. \
                   The twenty newest ended shares stay listed. A machine that is offline adds none; machines says so.",
    };
    type In = ShareListIn;
    type Out = ShareListOut;
}

// `share.invite`: the share, and the role the next guest joins with.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareInviteIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// What the guest who uses the new code may do: `viewer` or `participant`. Default: participant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub role: Option<ShareRole>,
    /// Make an invite link for several guests in place of a one-time code. It replaces the share's current link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[command(flatten)]
    pub link: Option<ShareLinkIn>,
}

impl Validate for ShareInviteIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if let Some(role) = self.role {
            role.check_for_invite()?;
        }
        if let Some(link) = &self.link {
            link.check()?;
        }
        Ok(())
    }
}

// `share.role`: a guest of a share, and the role it gets.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareRoleIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// The guest's id in the share, from `share.show`.
    #[arg(index = 2)]
    pub guest: u8,
    /// `viewer`, `participant` or `editor`.
    #[arg(index = 3, value_enum)]
    pub role: ShareRole,
    /// With `editor`: the host read what an editor can do and says yes to it. From then on, for the rest of this share, every editor's
    /// messages go straight to the agent, also in a mode where it does not ask before it changes anything. Only a person can say yes: a
    /// call from an agent session fails with kind conflict. Without it an editor's messages wait for approval while the agent does not ask.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub straight_to_agent: bool,
    /// Who made the call. The daemon that took the call from its client writes it and replaces any value the client sent; a hub passes on
    /// the one its own edge wrote. Only an Editor a person made answers the agent. Leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<ShareDecider>,
}

impl Validate for ShareRoleIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if self.straight_to_agent && self.role != ShareRole::Editor {
            return Err(invalid("straight_to_agent goes with role editor"));
        }
        Ok(())
    }
}

/// What `share.typing`, `share.joined_typing` and `share.joined_stop` answer: nothing.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ShareTypingOut {}

// `share.typing`: whether the host is typing a message.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareTypingIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// `true` while the host types, `false` when it stops. A `true` lasts five seconds, so send it again while the typing goes on.
    #[arg(index = 2, action = clap::ArgAction::Set)]
    pub on: bool,
}

impl Validate for ShareTypingIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareRef {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
}

impl Validate for ShareRef {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        Ok(())
    }
}

pub struct ShareShow;

impl Op for ShareShow {
    const SPEC: Spec = Spec {
        name: "share.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show one hosted share with its code and guests",
        guidance: "The share's state, its code while one is out, and each guest with the two check words. An ended share shows why it ended, until the daemon restarts or twenty newer ones ended.",
    };
    type In = ShareRef;
    type Out = ShareView;
}

/// How many decisions `share.decisions` answers when `limit` is not given.
pub const DEFAULT_DECISIONS: u32 = 100;
/// The most decisions one `share.decisions` call answers.
pub const MAX_DECISIONS: u32 = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareDecisionsIn {
    /// The machine whose log to read. Default: the machine `share` or `session` names, else this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only the decisions of this share: `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub share: Option<String>,
    /// Only the decisions on this session's conversation: `s-1a2b`, or with its machine, `box/s-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The most decisions to answer, 1 to 500. Default: 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<u32>,
}

impl ShareDecisionsIn {
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_DECISIONS) as usize
    }
}

impl Validate for ShareDecisionsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if let Some(limit) = self.limit
            && !(1..=MAX_DECISIONS).contains(&limit)
        {
            return Err(invalid(format!("limit {limit} is out of range: give 1 to {MAX_DECISIONS}")));
        }
        for (name, id) in [("share", &self.share), ("session", &self.session)] {
            if id.as_deref().is_some_and(|id| id.trim().is_empty()) {
                return Err(invalid(format!("{name} is empty: give an id or leave it out")));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ShareDecisionsOut {
    /// Newest first. Every share and session id names its machine: `local/sh-1a2b3c4d`, `box/sh-1a2b3c4d`.
    pub decisions: Vec<ShareDecision>,
}

pub struct ShareDecisions;

impl Op for ShareDecisions {
    const SPEC: Spec = Spec {
        name: "share.decisions",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the approves and rejects the host made on guests' proposals, from the durable log",
        guidance: "Reads the daemon's durable decision log, not the live share: the decisions stay after the share ends and after a daemon restart, which forget the share itself. \
                   Newest first, at most limit (default 100, most 500). share and session narrow it to one share or one session's conversation; machine picks the machine, and an id with its machine (box/sh-1a2b3c4d) picks it too. \
                   A machine named by two of them that differ is invalid. Each decision has the proposal's digest and text length, never its text: a rejected text is kept nowhere. \
                   A log that cannot be read fails; it is never an empty list. Sharing is off by default and not usable yet.",
    };
    type In = ShareDecisionsIn;
    type Out = ShareDecisionsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareGuestIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// The guest's id in the share, from `share.show`.
    #[arg(index = 2)]
    pub guest: u8,
}

impl Validate for ShareGuestIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        Ok(())
    }
}

pub struct ShareAllow;

impl Op for ShareAllow {
    const SPEC: Spec = Spec {
        name: "share.allow",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Let a guest into a share",
        guidance: "The guest gets the conversation: every message so far when the share keeps history, else only what comes after, then each new message as it is written. \
                   A guest that is not requesting (it left, lost its connection or was denied) fails with kind conflict.",
    };
    type In = ShareGuestIn;
    type Out = ShareView;
}

pub struct ShareDeny;

impl Op for ShareDeny {
    const SPEC: Spec = Spec {
        name: "share.deny",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Turn a guest away from a share",
        guidance: "The guest hears that it was denied and its connection closes. The code was used up when the guest paired, so the guest cannot try again with it. \
                   A guest that is not requesting fails with kind conflict.",
    };
    type In = ShareGuestIn;
    type Out = ShareView;
}

pub struct ShareInvite;

impl Op for ShareInvite {
    const SPEC: Spec = Spec {
        name: "share.invite",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Give a share a new one-time code for another guest",
        guidance: "Answers the share with the new code and join link, as share.create does for a new share, and the code works for ten minutes. The share id carries its machine (box/sh-1a2b3c4d), and the share runs there. \
                   A share has one code at a time and at most four guests (requesting, allowed or lost) counting those who paired and have not connected yet: it is a conflict while a code is out, \
                   at four guests, when the share used every guest id it has (ids are never reused), and when the share ended. Turning a code off because someone tried it with the wrong words (code_off wrong_code in the share) leaves the share as it was: call this to make a new one. \
                   Counts toward the eight shares a machine keeps waiting for a guest. \
                   link {uses, expires} makes an invite link in place of a code, and the answer's invite shows it. A link lets in 1 to 4 guests (uses, default 4) until it expires (ten_minutes, one_hour (default), four_hours or with_share) and each guest still waits for share.allow. \
                   It carries viewer or participant. A new link replaces the old one, which stops working at once: guests that paired or asked by the old one and wait are dropped, and guests already allowed stay. The link turns off by itself when it expires, when it let in all its guests (used counts at allow) and after five denied or failed pairings on it (off says which); share.uninvite turns it off. \
                   A link works beside a code. A guest who joins by link and is not allowed within two minutes is denied. Sharing is off by default and not usable yet.",
    };
    type In = ShareInviteIn;
    type Out = ShareView;
}

pub struct ShareSetRole;

impl Op for ShareSetRole {
    const SPEC: Spec = Spec {
        name: "share.role",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Change what a guest of a share may do",
        guidance: "Sets the guest's role to viewer, participant or editor. A viewer reads the conversation and proposes nothing: its waiting proposals are dropped and announced, and a later propose is dropped. \
                   A participant proposes messages that wait for the host. The guest hears the change at once, and a guest that lost its link gets the role the host holds when it comes back. \
                   Raising a role releases nothing that already waits. Works for a guest that is requesting, allowed or lost; any other state fails with kind conflict. \
                   A participant proposes messages that wait for the host. An editor's messages go straight to the agent while it asks the host before it changes anything (codex in Read only, with the host's own codex settings keeping it asking and no MCP server set; ktrlr's own ktrl server counts, so in practice that needs the yes too). In any other mode they wait for the host until a person at the host says yes with straight_to_agent: the editor can then run commands, change files and read any file the agent can read on the host's computer as the host. One yes covers every editor and every later mode switch of that share, and a new share starts without it; editors' messages then go straight to the agent (the guest's can lists send), and one the agent would hold until its turn ends waits in its queue until it goes, the guest is lowered (it is a card again) or removed, or the share ends (it is dropped). An editor can also stop the agent. Only share.role makes an editor: share.invite and share.create refuse role editor, for a code and for a link. \
                   A caller that is an agent session is not refused for the role, and is recorded in role_by of the guest. straight_to_agent from an agent session, here or relayed by a hub, fails with kind conflict: only a person says that yes. share.invite and share.create take viewer or participant for the guest who uses the code. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareRoleIn;
    type Out = ShareView;
}

pub struct ShareTyping;

impl Op for ShareTyping {
    const SPEC: Spec = Spec {
        name: "share.typing",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Tell a share's guests the host is typing a message",
        guidance: "on true marks the host as typing for five seconds, so call it again while the typing goes on; on false clears it at once. Every allowed guest hears who types when the set changes, \
                   at most twice a second, and the host's own user name is the name it sees. Answers nothing. The share id carries its machine (box/sh-1a2b3c4d), and fails with kind not_found for an unknown share and kind conflict for an ended one. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareTypingIn;
    type Out = ShareTypingOut;
}

pub struct ShareRemove;

impl Op for ShareRemove {
    const SPEC: Spec = Spec {
        name: "share.remove",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Take a guest out of a share",
        guidance: "The guest turns removed and hears that it was removed (its joined share ends as removed). Its link closes once that message went out, its waiting proposals are dropped and announced, \
                   and it cannot dial in again. Works for a guest that is requesting, allowed or lost; any other state fails with kind conflict. The guest keeps its id, which no later guest gets. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareGuestIn;
    type Out = ShareView;
}

pub struct ShareUninvite;

impl Op for ShareUninvite {
    const SPEC: Spec = Spec {
        name: "share.uninvite",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Turn a share's invite link off",
        guidance: "The link stops letting guests in: a guest who knocks with it hears that it is off, and the invite in the share shows off `off`. A guest that paired or asked by the link and waits for share.allow is dropped, and share.allow refuses it: a link the host gave up lets no one else in. Guests already allowed stay. \
                   A share without an invite link, and one whose link is off already, answer the share unchanged. share.invite with a link makes a new one. \
                   The share id carries its machine (box/sh-1a2b3c4d). Sharing is off by default and not usable yet.",
    };
    type In = ShareRef;
    type Out = ShareView;
}

pub struct ShareLink;

/// The invite link of a share: the one place its secret leaves the daemon.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareLinkOut {
    /// `ktrlr://join#invite-...`. Whoever has it can ask to join until it is off.
    pub link: String,
}

impl std::fmt::Debug for ShareLinkOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareLinkOut").field("link", &"<hidden>").finish()
    }
}

impl Op for ShareLink {
    const SPEC: Spec = Spec {
        name: "share.link",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read a share's invite link",
        guidance: "Answers {link} with the invite link, `ktrlr://join#invite-...`, of a share that has one. Nothing else carries it: share.show, share.list and the share.changed event show the link's state without the secret, because the link lets in several guests until it is off or used up. \
                   Hand it only to the people who should ask to join; the host still allows each guest. `not_found` for a share with no link, `conflict` for an ended share. The share id carries its machine (box/sh-1a2b3c4d). Sharing is off by default and not usable yet.",
    };
    type In = ShareRef;
    type Out = ShareLinkOut;
}

pub struct ShareExtend;

impl Op for ShareExtend {
    const SPEC: Spec = Spec {
        name: "share.extend",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Add one hour to a share's end",
        guidance: "ends_at becomes the later of ends_at and now, plus one hour, by the host's clock. Each guest that is in hears the new end. A share that never ends by itself (ends manual) and an ended share fail with kind conflict. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareRef;
    type Out = ShareView;
}

pub struct ShareStop;

impl Op for ShareStop {
    const SPEC: Spec = Spec {
        name: "share.stop",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "End a share now",
        guidance: "Every guest hears that the share ended and its connection closes; the code stops working. An ended share is not an error: stopping it again answers it unchanged.",
    };
    type In = ShareRef;
    type Out = ShareView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareProposalRef {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// The proposal's id, from `proposals` in `share.show`.
    #[arg(index = 2)]
    pub proposal: String,
    /// For an app that forwards an agent's call: the agent the call is for, `{"kind": "agent", "name": "..."}`. The daemon takes it into
    /// account only for a caller that is no verified session (the app), and records `decided_by` as that agent. It never records a
    /// person for an agent, and a verified agent session is recorded as itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub on_behalf_of: Option<ShareDecider>,
    /// The `digest` of the proposal the caller saw. When it does not match the proposal's text now, the call fails with kind conflict and nothing is
    /// sent or decided. Leave it out to decide on whatever text the proposal has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub digest: Option<String>,
}

impl Validate for ShareProposalRef {
    fn validate(&self) -> Result<(), RpcError> {
        if self.on_behalf_of.as_ref().is_some_and(|by| by.kind != ShareDeciderKind::Agent || by.name.trim().is_empty()) {
            return Err(invalid("on_behalf_of names an agent: {\"kind\": \"agent\", \"name\": \"...\"}"));
        }
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if self.proposal.trim().is_empty() {
            return Err(invalid("give the proposal's id"));
        }
        Ok(())
    }
}

pub struct ShareApprove;

impl Op for ShareApprove {
    const SPEC: Spec = Spec {
        name: "share.approve",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Approve a message a guest proposed: the host's agent gets it as a plain message",
        guidance: "The only way a guest's words reach the agent. The text goes through the same send as conversation.send, as the host would send it now, and arrives once as plain message text: \
                   no author, no note, and never as a shell command (conversation.shell) or an agent command; every approved text gets a zero-width space in front, so a leading / or ! never reads as a command. \
                   The proposal turns approved before anything is sent, so a second approve, a withdraw or a leave at the same moment cannot send it twice. \
                   Records who approved, a person by name or an agent by its session; `person` means that no verified agent session presented itself with the call, not that a person clicked. \
                   An optional `digest` (from the proposal in `share.show`) makes the call a conflict, with nothing sent, when the text is not the text that digest names. \
                   Every approved message goes out with a zero-width space in front, so no agent reads its first character as a command. Only a waiting proposal of a guest who is still in can be approved; anything else fails with kind conflict. \
                   The call checks that the guest is still in and that the conversation can take a message before it approves; if either fails the proposal stays waiting. \
                   From the moment the send starts the proposal stays approved whatever happens, so it never goes twice: if the send then fails, the error says the proposal is approved and may not have reached the agent, \
                   and the guest has to propose it again; the proposal's `not_sent` says why. `item` of the proposal is the id of the row the message became. \
                   The daemon itself approves, as kind `role`, the message of an Editor while the agent asks the host before it changes anything (`by_role` of the proposal); it does that through this same path and never sends anything else. Sharing is off by default and not usable yet.",
    };
    type In = ShareProposalRef;
    type Out = ShareView;
}

pub struct ShareReject;

impl Op for ShareReject {
    const SPEC: Spec = Spec {
        name: "share.reject",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Turn down a message a guest proposed",
        guidance: "The proposal turns rejected, the guests see it, and nothing reaches the agent. Records who rejected it. \
                   Only a waiting proposal can be rejected; anything else fails with kind conflict. Sharing is off by default and not usable yet.",
    };
    type In = ShareProposalRef;
    type Out = ShareView;
}

/// Where a joined share stands. `pairing`: the code is being used. `waiting`: paired, and the host has not let this guest in yet (the two check
/// words are in `words`). `live`: the host let the guest in and the rows come. `offline`: the link to the host dropped and is being tried again.
/// `ended`: over, and `ended` says why. `failed`: it never got in, and `error` says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedState {
    Pairing,
    Waiting,
    Live,
    Offline,
    Ended,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedEndReason {
    /// The host ran `share.stop`.
    Stopped,
    Expired,
    ConversationClosed,
    SharingOff,
    HostShutdown,
    /// The host removed this guest.
    Removed,
    /// The host answered the request with no.
    Denied,
    /// This guest left (`share.leave`).
    Left,
    /// The link to the host was lost and did not come back within two minutes.
    HostUnreachable,
    /// A reason a newer host sent that this version does not know.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedEnded {
    pub reason: JoinedEndReason,
    /// Milliseconds since the Unix epoch, by the clock of the machine that joined.
    pub at: u64,
}

/// A message proposed in a joined share: this guest's own or another guest's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedProposal {
    /// The author's own name for it, unique among that guest's proposals.
    pub id: String,
    /// The guest who proposed it: a place in the share, as `you` is.
    pub author: u8,
    pub author_name: String,
    pub text: String,
    /// When the host got it, by the host's clock. Milliseconds since the Unix epoch.
    pub at: u64,
    pub state: ProposalState,
    /// This guest proposed it, so only this guest can withdraw it.
    pub mine: bool,
    /// The id of the user row an approved proposal became in this conversation's rows. Absent until the host's row is known, and for a
    /// message that waited behind a running turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Why an approved message of this guest never reached the agent. Only this guest's own proposals carry it. The proposal is not sent again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_sent: Option<String>,
}

/// The path the link to the host takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedPath {
    /// False when the bytes go through the relay.
    pub direct: bool,
    pub rtt_ms: u64,
}

/// Someone who types in a joined share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedTypist {
    /// Its place in the share: 0 is the host, a guest counts from 1.
    pub id: u8,
    pub name: String,
}

/// One share this machine joined as a guest, as `share.join`, `share.joined` and `share.list` have it and `share.joined.changed` carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedView {
    /// `sj-1a2b3c4d`, with its machine at the socket: `box/sj-1a2b3c4d`.
    pub id: String,
    /// The machine that joined, and holds the link to the host.
    pub machine: String,
    pub state: JoinedState,
    /// The name this guest joined under: the host shows it.
    pub name: String,
    /// The two check words, once paired. The host sees the same two. They show the link is up and prove nothing about who the guest is: anyone who has the code gets them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<[String; 2]>,
    /// The host's user name, from the welcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The shared agent's program (`claude`), from the welcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// This guest's place in the share, from the welcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub you: Option<u8>,
    /// When the host's share ends by itself, from the welcome. Milliseconds since the Unix epoch, by the host's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<u64>,
    /// The host's agent is working on a turn.
    pub working: bool,
    /// The link's path, once one is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<JoinedPath>,
    /// Counts the snapshots the host sent: when it rises, `rows` was replaced as a whole and a view reads it again.
    pub revision: u64,
    /// Why it `failed`, or why it is `offline`, in words for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<JoinedEnded>,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    /// The proposals the host told this guest of, oldest first, at most 64: the newest, with decided ones going first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<JoinedProposal>,
    /// What the host lets this guest do, from the welcome and the host's later changes. Absent before the welcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ShareRole>,
    /// The capabilities of the role, as words: `propose`. A guest draws and sends only what this lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub can: Vec<String>,
    /// The names of the others who are typing a message now, as the host sent them: never this guest's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typing: Vec<String>,
    /// The same people as `typing`, each with its place in the share, so a client draws each one as the host's surfaces do. Absent from a
    /// daemon older than the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typists: Vec<JoinedTypist>,
    /// What the shared session is called on the host, one clean line. Absent from a host older than this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// What the share holds, as words: `agent`, `chat`, `people`, `documents`, `tasks`. Absent from a host older than this field, whose shares hold those three.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// Rises each time the tasks the host shares change: `share.joined_tasks` reads them.
    #[serde(default)]
    pub tasks_revision: u64,
    /// The chat lines this guest may read, oldest first, at most 200: with the ones from before it was let in, unless the share hides its history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat: Vec<ChatLineView>,
    /// Counts the changes of the list `share.joined_documents` answers.
    #[serde(default)]
    pub documents_revision: u64,
    /// Counts the changes of the list `share.joined_diff` answers and of the files `share.joined_diff_files` holds.
    #[serde(default)]
    pub diff_revision: u64,
    /// A line for the guest when the host changed its role (`Priya made you a Viewer`), shown for a few seconds from `role_note_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_note: Option<String>,
    /// When the note was made, by the clock of the machine that joined. Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_note_at: Option<u64>,
    /// The conversation as the host shares it, oldest first. Only `share.joined` fills it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Item>,
    /// Who answers the host's agent, as the host last said. Absent from an older host and for an agent that never asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<CommandLevel>,
    /// How the host took this guest's last answer when it did not reach the agent, in words for the guest (`Only Priya can answer now`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_note: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareJoinIn {
    /// What the host gave: an invite link, `ktrlr://join#invite-...`, a one-time code, `7-amber-kelp-lemon`, or its join link, `ktrlr://join#7-amber-kelp-lemon`.
    #[arg(index = 1)]
    pub code: String,
    /// The name the host sees: one to 64 characters. Absent: `share.name` of this machine's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// The machine that joins and holds the link. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

/// The code lets whoever holds it into the host's share, so a log line or a panic message must not carry it.
impl std::fmt::Debug for ShareJoinIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareJoinIn").field("code", &"<redacted>").field("name", &self.name).field("machine", &self.machine).finish()
    }
}

impl Validate for ShareJoinIn {
    fn validate(&self) -> Result<(), RpcError> {
        let code = self.code.trim();
        if code.is_empty() || code.chars().count() > 200 || code.chars().any(char::is_control) {
            return Err(invalid("give the code the host gave, such as 7-amber-kelp-lemon"));
        }
        if let Some(name) = &self.name
            && !is_clean_name(name)
        {
            return Err(invalid("name: one to 64 characters, with no control or text-direction characters"));
        }
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        Ok(())
    }
}

pub struct ShareJoin;

impl Op for ShareJoin {
    const SPEC: Spec = Spec {
        name: "share.join",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Join a shared conversation with the host's invite link or one-time code",
        guidance: "Answers at once with the joined share in state pairing; pairing and the link run in the background. Joining needs no share.enabled. \
                   code is the host's invite link (ktrlr://join#invite-...), which works for the guests and the time the host chose, or a one-time code (or its ktrlr://join#... link), which works once and for ten minutes. name is what the host sees (default: the name in share.settings). \
                   A joined share goes pairing, then waiting (paired, with the two check words the host sees too; they only show the link is up, never who the other side is), then live once the host runs share.allow. \
                   A wrong, used or expired code or link, or a code server that does not answer, ends in state failed with an error in words for people. \
                   Read it with share.joined; events on the shares topic: share.joined.changed carries the share each time it changes and share.row each row that arrives. \
                   A guest reads, and can propose messages with share.propose; nothing a guest sends reaches the host's agent unless the host approves it. The share lives on the machine named, in memory, until share.leave.",
    };
    type In = ShareJoinIn;
    type Out = JoinedView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedRef {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
}

impl Validate for JoinedRef {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        Ok(())
    }
}

pub struct ShareJoined;

impl Op for ShareJoined {
    const SPEC: Spec = Spec {
        name: "share.joined",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show one joined share with the conversation's rows",
        guidance: "The joined share and its rows, oldest first, as conversation items: text, kind, tool call, event, streaming, parent. \
                   Images are listed with their availability; share.joined_image reads their bytes. Nothing else of the host's conversation: no files or paths. A daemon holds at most 5000 rows and 32 MiB of them per joined share and drops the oldest first. \
                   revision rises each time the host sends the whole conversation again; read the rows again then, and apply share.row events (replace by id) between.",
    };
    type In = JoinedRef;
    type Out = JoinedView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedImageIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The image's id, from a row's `images`.
    #[arg(index = 2)]
    pub image: String,
}

impl Validate for JoinedImageIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.image.trim().is_empty() {
            return Err(invalid("give the image's id"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedImage {
    pub joined: String,
    pub machine: String,
    pub image: String,
    pub media_type: String,
    /// The image's bytes, base64.
    pub data: String,
}

pub struct ShareJoinedImage;

impl Op for ShareJoinedImage {
    const SPEC: Spec = Spec {
        name: "share.joined_image",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read an image of a joined share's conversation",
        guidance: "Answer the bytes (base64) and media type of an image a row of share.joined names in its images, once the host has sent it. \
                   The host sends each image once per link, scaled to at most 512 KiB; a row's image stays available: false until its bytes arrive, or for good with the reason as its name. \
                   Fails with kind not_found when this daemon holds no such image.",
    };
    type In = JoinedImageIn;
    type Out = JoinedImage;
}

pub struct ShareLeave;

impl Op for ShareLeave {
    const SPEC: Spec = Spec {
        name: "share.leave",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Leave a joined share, or forget one that ended",
        guidance: "A share that is pairing, waiting, live or offline: tells the host this guest leaves, waits a few seconds for the host to close the link, and answers the share ended as left. \
                   A share that already ended or failed is forgotten: it is removed from this machine's memory and the last view is answered. Leaving twice therefore closes it.",
    };
    type In = JoinedRef;
    type Out = JoinedView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareProposeIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The message to propose, at most 8 KiB. It is only ever shown as text to the host.
    #[arg(index = 2)]
    pub text: String,
}

impl Validate for ShareProposeIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.text.trim().is_empty() {
            return Err(invalid("text is empty"));
        }
        if self.text.len() > MAX_PROPOSAL_BYTES {
            return Err(invalid(format!("the message is over {MAX_PROPOSAL_BYTES} bytes")));
        }
        Ok(())
    }
}

pub struct SharePropose;

impl Op for SharePropose {
    const SPEC: Spec = Spec {
        name: "share.propose",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Propose a message to the host of a joined share",
        guidance: "Sends the text to the host, who may approve it with share.approve; only then does the agent get it, as a plain message. The guest daemon makes the proposal's id. \
                   Answers the joined share with the new proposal in proposals. Fails with kind conflict unless the share is live, when three of this guest's proposals already wait, or while the host's earlier answer is still on its way. \
                   The text is at most 8 KiB. Read the outcome in proposals (waiting, approved, rejected, withdrawn, dropped); share.joined.changed carries each change. Sharing is off by default and not usable yet.",
    };
    type In = ShareProposeIn;
    type Out = JoinedView;
}

// `share.joined_typing`: whether this guest is typing a message.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedTypingIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// `true` while this guest types, `false` when it stops.
    #[arg(index = 2, action = clap::ArgAction::Set)]
    pub on: bool,
}

impl Validate for JoinedTypingIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        Ok(())
    }
}

pub struct ShareJoinedTyping;

impl Op for ShareJoinedTyping {
    const SPEC: Spec = Spec {
        name: "share.joined_typing",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Tell the host of a joined share this guest is typing",
        guidance: "Sends the host a typing ping only when the host's can for this guest lists typing; otherwise it does nothing and still answers. A true that comes less than two seconds after the last one sent, and a false when none is on, are dropped, \
                   so the guest's message budget stays for proposals. The host counts a true for five seconds. Answers nothing. The names of the others who type show in typing of share.joined. \
                   Sharing is off by default and not usable yet.",
    };
    type In = JoinedTypingIn;
    type Out = ShareTypingOut;
}

// `share.chat`: the host writes a line of chat.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareChatIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// The line, at most 1000 bytes.
    #[arg(index = 2)]
    pub text: String,
}

impl Validate for ShareChatIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        if self.text.trim().is_empty() {
            return Err(invalid("text is empty"));
        }
        if self.text.len() > MAX_CHAT_BYTES {
            return Err(invalid(format!("the line is over {MAX_CHAT_BYTES} bytes")));
        }
        Ok(())
    }
}

pub struct ShareChat;

impl Op for ShareChat {
    const SPEC: Spec = Spec {
        name: "share.chat",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Write a line of chat to the guests of a share",
        guidance: "Adds a line from the host (from 0, named as share.typing names the host) to the share's chat and sends it to every allowed guest. Chat is for the people of the share: it never goes to the agent as input, it is not in the conversation and it is not stored. \
                   The share keeps the last 200 lines in memory, and they go when the share ends. Answers the share with the line in chat. A line is at most 1000 bytes and not blank: invalid otherwise. Control, text-direction and zero-width characters are dropped. The host may write 10 lines in 10 seconds: conflict over that. Fails with kind not_found for an unknown share and kind conflict for an ended one. \
                   Sharing is off by default and not usable yet.",
    };
    type In = ShareChatIn;
    type Out = ShareView;
}

// `share.joined_chat`: this guest writes a line of chat.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedChatIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The line, at most 1000 bytes.
    #[arg(index = 2)]
    pub text: String,
}

impl Validate for JoinedChatIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.text.trim().is_empty() {
            return Err(invalid("text is empty"));
        }
        if self.text.len() > MAX_CHAT_BYTES {
            return Err(invalid(format!("the line is over {MAX_CHAT_BYTES} bytes")));
        }
        Ok(())
    }
}

pub struct ShareJoinedChat;

impl Op for ShareJoinedChat {
    const SPEC: Spec = Spec {
        name: "share.joined_chat",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Write a line of chat to the host and guests of a joined share",
        guidance: "Sends the line to the host, who sends it to every guest, this one included. The line shows in chat of share.joined when the host's copy arrives: nothing shows before. It fails with kind conflict when the host's last can for this guest does not list chat \
                   (a Viewer, or an older host) or the share is not live, and with kind invalid for a blank line or one over 1000 bytes. The guest daemon makes the line's id, and a guest may write 10 lines in 10 seconds: conflict over that. Chat never goes to the host's agent as input. Sharing is off by default and not usable yet.",
    };
    type In = JoinedChatIn;
    type Out = JoinedView;
}

pub struct ShareJoinedStop;

impl Op for ShareJoinedStop {
    const SPEC: Spec = Spec {
        name: "share.joined_stop",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop the host's agent from a joined share, as an Editor",
        guidance: "Asks the host's agent to stop what it is doing, like conversation.interrupt on the host. It sends the host a stop frame only while the host's last can for this guest lists stop, which an Editor's does; \
                   for any other role it does nothing and still answers. The host checks the role again when the frame arrives, and ignores it from a guest that is not an Editor then. Answers nothing. \
                   Sharing is off by default and not usable yet.",
    };
    type In = JoinedRef;
    type Out = ShareTypingOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedProposalRef {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The id of one of this guest's own proposals, from `proposals` in `share.joined`.
    #[arg(index = 2)]
    pub proposal: String,
}

impl Validate for JoinedProposalRef {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.proposal.trim().is_empty() {
            return Err(invalid("give the proposal's id"));
        }
        Ok(())
    }
}

pub struct ShareWithdraw;

impl Op for ShareWithdraw {
    const SPEC: Spec = Spec {
        name: "share.withdraw",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Take back a message proposed in a joined share",
        guidance: "Tells the host this guest withdraws one of its own waiting proposals. The proposal shows withdrawn once the host answers. \
                   One the host already approved or rejected stays as it is. Fails with kind not_found for an id that is not this guest's own, and kind conflict unless the share is live. Sharing is off by default and not usable yet.",
    };
    type In = JoinedProposalRef;
    type Out = JoinedView;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_is_https_or_loopback_http() {
        for good in ["https://relay.example.com", "https://relay.example.com:8443/x", "http://localhost:3340", "http://127.0.0.1:3340", "http://[::1]:3340"] {
            assert!(check_relay_url(good).is_ok(), "{good}");
        }
        for bad in ["http://relay.example.com", "http://127.0.0.1:80@evil.com", "https://me:pw@relay.example.com", "wss://relay.example.com", "ftp://x", "relay.example.com", "https://"] {
            assert!(check_relay_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn code_server_is_wss_or_loopback_ws() {
        for good in ["wss://relay.example.com/codes", "ws://127.0.0.1:3341/codes", "ws://localhost:1/codes", "ws://[::1]:3341"] {
            assert!(check_code_server_url(good).is_ok(), "{good}");
        }
        for bad in ["ws://relay.example.com/codes", "ws://127.0.0.1:80@evil.com/codes", "wss://me@relay.example.com", "https://relay.example.com", "ftp://x", "relay.example.com"] {
            assert!(check_code_server_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_decision_log_limit_is_one_to_five_hundred_and_an_empty_id_is_refused() {
        let with = |limit: Option<u32>, share: Option<&str>| ShareDecisionsIn { limit, share: share.map(str::to_owned), ..Default::default() };
        assert!(with(None, None).validate().is_ok());
        assert_eq!(with(None, None).limit(), 100);
        for good in [1, 100, 500] {
            assert!(with(Some(good), None).validate().is_ok(), "{good}");
        }
        for bad in [0, 501, u32::MAX] {
            assert!(with(Some(bad), None).validate().is_err(), "{bad}");
        }
        assert!(with(None, Some(" ")).validate().is_err());
        assert!(with(None, Some("box/sh-1a2b3c4d")).validate().is_ok());
    }

    #[test]
    fn a_join_request_does_not_print_its_code() {
        let input = ShareJoinIn { code: "7-amber-kelp-lemon".into(), name: Some("Alex".into()), machine: "local".into() };
        let shown = format!("{input:?} {input:#?}");
        assert!(!shown.contains("amber") && !shown.contains("7-"), "{shown}");
        assert!(shown.contains("Alex") && shown.contains("redacted"), "{shown}");
    }

    #[test]
    fn the_defaults_pass_their_own_checks() {
        assert!(check_relay_url(DEFAULT_RELAY).is_ok());
        assert!(check_code_server_url(DEFAULT_CODE_SERVER).is_ok());
    }
}
