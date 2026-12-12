//! Shipping a session's branch: the ship settings that say whether ktrlr opens its pull request and what it does when the
//! pull request's checks fail, it gets review comments or it conflicts with its base.

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sessions::ship::{ShipLayer, ShipSettings, WatchLayer};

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
