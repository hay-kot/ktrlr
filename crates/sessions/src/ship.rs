//! Ship settings: whether ktrlr opens a pull request for a session's branch, and what it does when that pull request's checks
//! fail, it gets review comments or it conflicts with its base. Every layer is partial: the defaults, then the machine's
//! `ship` in daemon.json, then each matching rule's `ship` in file order, then the session's own override. A key a layer
//! leaves out keeps the value under it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Agent fix rounds per pull request when no layer sets them.
pub const DEFAULT_MAX_FIX_ROUNDS: u32 = 3;
/// The most fix rounds a layer may set: a higher cap is a loop, not a limit.
pub const MAX_FIX_ROUNDS: u32 = 20;

/// Opening the pull request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenMode {
    /// No pull request step; a pull request opened by hand still shows.
    #[default]
    Off,
    /// Offer "Open pull request" once the branch is pushed; the person reads and edits the agent's draft first.
    Ask,
    /// Open it when the agent's draft arrives for a pushed branch with no pull request.
    Auto,
}

/// What happens when failing checks or new review comments show up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    #[default]
    Off,
    /// A notification for the person.
    Notify,
    /// A message to the session's agent, which fixes and pushes.
    Agent,
}

/// What happens when the pull request conflicts with its base.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConflictMode {
    #[default]
    Off,
    Notify,
    /// Catch the branch up with the base; a clash goes to the agent.
    CatchUp,
    Agent,
}

/// The settings that apply to one session, every layer merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShipSettings {
    pub open: OpenMode,
    /// Open pull requests as drafts.
    pub draft: bool,
    pub checks: WatchMode,
    pub reviews: WatchMode,
    pub conflicts: ConflictMode,
    /// Messages to the agent per pull request before the daemon stops and notifies the person instead.
    pub max_fix_rounds: u32,
}

impl Default for ShipSettings {
    /// Everything off: nothing acts on a forge until the person turns it on.
    fn default() -> Self {
        ShipSettings { open: OpenMode::Off, draft: true, checks: WatchMode::Off, reviews: WatchMode::Off, conflicts: ConflictMode::Off, max_fix_rounds: DEFAULT_MAX_FIX_ROUNDS }
    }
}

impl ShipSettings {
    /// The settings with `layer` on top.
    pub fn with(mut self, layer: &ShipLayer) -> Self {
        self.open = layer.open.unwrap_or(self.open);
        self.draft = layer.draft.unwrap_or(self.draft);
        self.max_fix_rounds = layer.max_fix_rounds.unwrap_or(self.max_fix_rounds);
        if let Some(watch) = &layer.watch {
            self.checks = watch.checks.unwrap_or(self.checks);
            self.reviews = watch.reviews.unwrap_or(self.reviews);
            self.conflicts = watch.conflicts.unwrap_or(self.conflicts);
        }
        self
    }

    /// Whether anything reads the session's pull request beyond showing it.
    pub fn watches(&self) -> bool {
        self.checks != WatchMode::Off || self.reviews != WatchMode::Off || self.conflicts != ConflictMode::Off
    }
}

/// One layer of ship settings, as daemon.json, a rule or a session override writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ShipLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<OpenMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fix_rounds: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct WatchLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<WatchMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviews: Option<WatchMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<ConflictMode>,
}

impl ShipLayer {
    pub fn is_empty(&self) -> bool {
        self.open.is_none() && self.draft.is_none() && self.max_fix_rounds.is_none() && self.watch.is_none_or(|w| w == WatchLayer::default())
    }

    /// This layer with `top` on it: each key `top` sets replaces this one's.
    pub fn merged(&self, top: &ShipLayer) -> ShipLayer {
        let under = self.watch.unwrap_or_default();
        let watch = top.watch.map(|over| WatchLayer { checks: over.checks.or(under.checks), reviews: over.reviews.or(under.reviews), conflicts: over.conflicts.or(under.conflicts) }).or(self.watch);
        ShipLayer { open: top.open.or(self.open), draft: top.draft.or(self.draft), watch: watch.filter(|w| *w != WatchLayer::default()), max_fix_rounds: top.max_fix_rounds.or(self.max_fix_rounds) }
    }

    pub fn check(&self) -> Result<(), String> {
        match self.max_fix_rounds {
            Some(rounds) if rounds > MAX_FIX_ROUNDS => Err(format!("max_fix_rounds is at most {MAX_FIX_ROUNDS}, not {rounds}")),
            _ => Ok(()),
        }
    }
}

/// The pull request title and body the session's agent drafted, kept by the daemon until the pull request opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrDraft {
    pub title: String,
    pub body: String,
}

/// What a session view says about shipping its branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShipState {
    #[serde(flatten)]
    pub settings: ShipSettings,
    /// The agent's draft, until the pull request opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_pr: Option<PrDraft>,
    /// Messages sent to the agent about the current pull request.
    #[serde(default)]
    pub fix_rounds: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(json: &str) -> ShipLayer {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_defaults_turn_everything_off() {
        let s = ShipSettings::default();
        assert_eq!((s.open, s.checks, s.reviews, s.conflicts, s.draft, s.max_fix_rounds), (OpenMode::Off, WatchMode::Off, WatchMode::Off, ConflictMode::Off, true, 3));
        assert!(!s.watches());
    }

    #[test]
    fn a_layer_replaces_only_the_keys_it_sets() {
        let machine = layer(r#"{"open": "ask", "watch": {"checks": "notify", "reviews": "notify"}}"#);
        let rule = layer(r#"{"open": "auto", "watch": {"checks": "agent"}}"#);
        let s = ShipSettings::default().with(&machine).with(&rule);
        assert_eq!((s.open, s.checks, s.reviews, s.conflicts, s.draft), (OpenMode::Auto, WatchMode::Agent, WatchMode::Notify, ConflictMode::Off, true));
        assert_eq!(machine.merged(&rule), layer(r#"{"open": "auto", "watch": {"checks": "agent", "reviews": "notify"}}"#));
        assert_eq!(ShipSettings::default().with(&machine.merged(&rule)), s, "merging layers first gives the same settings");
    }

    #[test]
    fn unknown_keys_and_values_and_a_huge_round_cap_are_refused() {
        assert!(serde_json::from_str::<ShipLayer>(r#"{"merge": "when_green"}"#).is_err());
        assert!(serde_json::from_str::<ShipLayer>(r#"{"open": "sometimes"}"#).is_err());
        assert!(serde_json::from_str::<ShipLayer>(r#"{"watch": {"conflicts": "catch_up", "nope": 1}}"#).is_err());
        assert!(layer(r#"{"max_fix_rounds": 21}"#).check().is_err());
        assert!(layer(r#"{"max_fix_rounds": 0}"#).check().is_ok());
        assert!(layer("{}").is_empty() && layer(r#"{"watch": {}}"#).is_empty());
    }
}
