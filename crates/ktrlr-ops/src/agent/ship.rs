//! Shipping a session's branch: the ship settings that say whether ktrlr opens its pull request and what it does when the
//! pull request's checks fail, it gets review comments or it conflicts with its base.

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sessions::ship::{PrDraft, ShipLayer, ShipSettings, WatchLayer};

use super::diff::need_session;
use super::sessions::TOOLSET;
use crate::{Effect, Layer, Op, Spec, Validate, invalid};
use ktrlr_proto::RpcError;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionShipIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Opening the pull request: off, ask or auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub open: Option<String>,
    /// Open pull requests as drafts: true or false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub draft: Option<bool>,
    /// Failing checks: off, notify or agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub checks: Option<String>,
    /// New review comments: off, notify or agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub reviews: Option<String>,
    /// A conflict with the base: off, notify, catch_up or agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub conflicts: Option<String>,
    /// Messages to the agent per pull request before the daemon asks the person instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub max_fix_rounds: Option<u32>,
    /// Drop the session's own settings first, so daemon.json and its rules apply again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub reset: bool,
}

fn parse<T: serde::de::DeserializeOwned>(field: &str, value: &Option<String>, allowed: &str) -> Result<Option<T>, RpcError> {
    value.as_ref().map(|v| serde_json::from_value(Value::String(v.clone())).map_err(|_| invalid(&format!("{field} is {allowed}, not {v:?}")))).transpose()
}

impl SessionShipIn {
    /// The keys this call sets, as one layer for the session's own settings.
    pub fn layer(&self) -> Result<ShipLayer, RpcError> {
        let watch = WatchLayer {
            checks: parse("checks", &self.checks, "off, notify or agent")?,
            reviews: parse("reviews", &self.reviews, "off, notify or agent")?,
            conflicts: parse("conflicts", &self.conflicts, "off, notify, catch_up or agent")?,
        };
        let layer =
            ShipLayer { open: parse("open", &self.open, "off, ask or auto")?, draft: self.draft, watch: (watch != WatchLayer::default()).then_some(watch), max_fix_rounds: self.max_fix_rounds };
        layer.check().map_err(|why| invalid(&why))?;
        Ok(layer)
    }
}

impl Validate for SessionShipIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        self.layer().map(|_| ())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionShipOut {
    pub machine: String,
    pub session: String,
    /// The canonical `owner/repo` the rules matched; empty for a checkout with no remote.
    pub repo: String,
    /// What applies now: daemon.json's `ship`, then the matching rules', then the session's own.
    pub ship: ShipSettings,
    /// The session's own settings; empty when it follows daemon.json and its rules.
    pub own: ShipLayer,
}

pub struct SessionShip;

impl Op for SessionShip {
    const SPEC: Spec = Spec {
        name: "session.ship",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show or set how ktrlr opens and watches a session's pull request",
        guidance: "Without settings, answer what applies to the session: `ship` in daemon.json on the session's machine, then each matching rule's `ship`, then the session's own. \
                   Each setting given becomes the session's own and outlasts restarts; reset drops the session's own first. \
                   open: off (no step), ask (offer Open pull request once the branch is pushed) or auto (open it when the agent's draft arrives). \
                   checks and reviews: off, notify (a notification) or agent (a message to the session's agent). conflicts also takes catch_up (catch the branch up; a clash goes to the agent). \
                   max_fix_rounds caps the agent messages per pull request; past it the person gets a notification. Everything is off by default.",
    };
    type In = SessionShipIn;
    type Out = SessionShipOut;
}

/// The longest pull request title GitHub takes.
pub const MAX_TITLE: usize = 256;
/// The longest pull request body GitHub takes.
pub const MAX_BODY: usize = 65_536;

fn check_text(title: Option<&str>, body: Option<&str>) -> Result<(), RpcError> {
    if title.is_some_and(|t| t.trim().is_empty()) {
        return Err(invalid("title is empty"));
    }
    if title.is_some_and(|t| t.chars().count() > MAX_TITLE) {
        return Err(invalid(format!("title is longer than {MAX_TITLE} characters")));
    }
    if body.is_some_and(|b| b.len() > MAX_BODY) {
        return Err(invalid(format!("body is longer than {MAX_BODY} bytes")));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct PrDraftIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The pull request's title.
    #[arg(long)]
    pub title: String,
    /// The pull request's description, in Markdown.
    #[serde(default)]
    #[arg(long, default_value = "")]
    pub body: String,
}

impl Validate for PrDraftIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        check_text(Some(&self.title), Some(&self.body))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrDraftOut {
    pub machine: String,
    pub session: String,
    pub draft: PrDraft,
    /// The pull request the draft opened at once: the session's `open` is auto and its branch was pushed with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened: Option<PrOpenOut>,
    /// Why `auto` did not open it now (the branch is not pushed yet, a pull request is open). The daemon opens it once the branch
    /// is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
}

pub struct PrDraftSet;

impl Op for PrDraftSet {
    const SPEC: Spec = Spec {
        name: "pr.draft",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Hand ktrlr a pull request title and body for a session's branch",
        guidance: "An agent calls this when asked to draft the pull request of its session's branch: the person reads and edits the draft before the pull request opens. \
                   Write the title like the repository's recent commit subjects and the body as what changed and why, for a reviewer. \
                   This never opens a pull request by itself, unless the session's ship settings say open: auto and its branch is pushed with none open. \
                   A new draft replaces the last one; the daemon keeps it until the pull request opens or the daemon restarts.",
    };
    type In = PrDraftIn;
    type Out = PrDraftOut;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct PrOpenIn {
    /// The session's id (`box/s-1a2b` for another machine's), or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The title. Default: the agent's draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    /// The description, in Markdown. Default: the agent's draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// Open it as a draft: true or false. Default: the session's ship settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub draft: Option<bool>,
    /// The branch to merge into. Default: the repository's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub base: Option<String>,
}

impl Validate for PrOpenIn {
    fn validate(&self) -> Result<(), RpcError> {
        need_session(&self.session)?;
        if self.base.as_deref().is_some_and(|b| b.trim().is_empty()) {
            return Err(invalid("base is empty"));
        }
        check_text(self.title.as_deref(), self.body.as_deref())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PrOpenOut {
    pub machine: String,
    pub session: String,
    pub number: u64,
    pub url: String,
    pub draft: bool,
    /// The branch it merges into.
    pub base: String,
    /// The session's branch.
    pub branch: String,
}

pub struct PrOpen;

impl Op for PrOpen {
    const SPEC: Spec = Spec {
        name: "pr.open",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Open a GitHub pull request for a session's pushed branch",
        guidance: "Opens a pull request from the session's branch into base, through gh on the session's machine with its login. Other people see it: \
                   open one only when the person asked for it, or when the session's ship settings say open: auto. \
                   Title and body default to the agent's draft (pr.draft); with neither, it is invalid. draft defaults to the session's ship settings (true unless set). \
                   The branch must be pushed with nothing left to push, and have no open pull request (conflict). GitHub only: other forges are unsupported.",
    };
    type In = PrOpenIn;
    type Out = PrOpenOut;
}
