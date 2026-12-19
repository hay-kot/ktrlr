//! Session sharing ops: `share.settings` says whether this machine hosts shared conversations and which two servers a share pairs
//! through; `share.create` and the ops after it host one conversation for a guest who joins with a one-time code.

use clap::{Args, ValueEnum};
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
                   Turning it off ends every hosted share. relay and code_server change the next pairing; live links keep theirs.",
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
}

impl Validate for ShareCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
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
/// guest is allowed in (also while a lost link may still come back). `ended`: it is over and `ended` says why.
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
    /// The guest's connection dropped without saying goodbye, or it sent a message the share protocol does not allow.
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
    /// The join link for the code: `ktrlr://join#7-amber-kelp`. Its secret sits after the `#`.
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
    /// Whether a guest sees the messages from before they were allowed in.
    pub history: bool,
    /// Milliseconds since the Unix epoch.
    pub created_at: u64,
    pub guests: Vec<ShareGuest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ShareEnded>,
}

pub struct ShareCreate;

impl Op for ShareCreate {
    const SPEC: Spec = Spec {
        name: "share.create",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Share a session's agent conversation with a guest who joins with a one-time code",
        guidance: "Answers the share with its code and join link. The guest reads the conversation live and sends nothing to the agent. \
                   It runs on the session's machine and needs share.enabled there (share.settings --enabled true): sharing is off by default, and a machine that has it off fails with kind invalid. \
                   The session needs an agent that runs in the conversation view; one in its terminal, or none, fails with kind invalid. \
                   One code per share: it works for one guest, and it stops working ten minutes after the share is made. A share whose code nobody used in that time ends as expired. \
                   history false hides the messages from before a guest is allowed in. ends is 1h (default), 4h or manual. \
                   A guest who pairs shows in the share as requesting until share.allow or share.deny answers. A daemon restart ends every share; shares are not stored. \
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
        summary: "List the shares a machine hosts, newest first",
        guidance: "The shares of every machine, each with its machine. A daemon keeps its shares in memory: a restart drops them. \
                   The twenty newest ended shares stay listed. A machine that is offline adds none; machines says so.",
    };
    type In = ShareListIn;
    type Out = ShareListOut;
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
    fn the_defaults_pass_their_own_checks() {
        assert!(check_relay_url(DEFAULT_RELAY).is_ok());
        assert!(check_code_server_url(DEFAULT_CODE_SERVER).is_ok());
    }
}
