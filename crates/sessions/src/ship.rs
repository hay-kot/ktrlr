//! Ship settings: what ktrlr does when a session's pull request's checks fail, it gets review comments or it conflicts with
//! its base. Every layer is partial: the defaults, then the machine's
//! `ship` in daemon.json, then each matching rule's `ship` in file order, then the session's own override. A key a layer
//! leaves out keeps the value under it.

use std::sync::atomic::{AtomicBool, Ordering};

use schemars::JsonSchema;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};

/// Agent fix rounds per pull request when no layer sets them.
pub const DEFAULT_MAX_FIX_ROUNDS: u32 = 3;
/// The most fix rounds a layer may set: a higher cap is a loop, not a limit.
pub const MAX_FIX_ROUNDS: u32 = 20;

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
    pub checks: WatchMode,
    pub reviews: WatchMode,
    pub conflicts: ConflictMode,
    /// Messages to the agent per pull request before the daemon stops and notifies the person instead.
    pub max_fix_rounds: u32,
}

impl Default for ShipSettings {
    /// Everything off: nothing acts on a forge until the person turns it on.
    fn default() -> Self {
        ShipSettings { checks: WatchMode::Off, reviews: WatchMode::Off, conflicts: ConflictMode::Off, max_fix_rounds: DEFAULT_MAX_FIX_ROUNDS }
    }
}

impl ShipSettings {
    /// The settings with `layer` on top.
    pub fn with(mut self, layer: &ShipLayer) -> Self {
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ShipLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fix_rounds: Option<u32>,
}

static WARNED_REMOVED: AtomicBool = AtomicBool::new(false);

impl<'de> Deserialize<'de> for ShipLayer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `open` and `draft` (offering and opening the pull request) were removed after 0.1.289. A daemon.json, rule or session
        // record that still has them must load, or the pull request watch stops too: the keys are dropped. The session records
        // parse on every pull request poll, so the warning shows once per daemon run.
        #[derive(Default, Deserialize)]
        #[serde(deny_unknown_fields, default)]
        struct Stored {
            watch: Option<WatchLayer>,
            max_fix_rounds: Option<u32>,
            open: Option<IgnoredAny>,
            draft: Option<IgnoredAny>,
        }
        let stored = Stored::deserialize(deserializer)?;
        if (stored.open.is_some() || stored.draft.is_some()) && !WARNED_REMOVED.swap(true, Ordering::Relaxed) {
            tracing::warn!("ship \"open\" and \"draft\" are no longer supported and are ignored; open pull requests from the branch popup or ktrl pr open");
        }
        Ok(ShipLayer { watch: stored.watch, max_fix_rounds: stored.max_fix_rounds })
    }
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
        self.max_fix_rounds.is_none() && self.watch.is_none_or(|w| w == WatchLayer::default())
    }

    /// This layer with `top` on it: each key `top` sets replaces this one's.
    pub fn merged(&self, top: &ShipLayer) -> ShipLayer {
        let under = self.watch.unwrap_or_default();
        let watch = top.watch.map(|over| WatchLayer { checks: over.checks.or(under.checks), reviews: over.reviews.or(under.reviews), conflicts: over.conflicts.or(under.conflicts) }).or(self.watch);
        ShipLayer { watch: watch.filter(|w| *w != WatchLayer::default()), max_fix_rounds: top.max_fix_rounds.or(self.max_fix_rounds) }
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

/// What moved on a session's open pull request between two reads that the ship settings can react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrChange {
    /// The checks turned failing, or failed again on a new head commit.
    ChecksFailed,
    /// More reviews than at the last read.
    NewReviews,
    /// It turned conflicting with its base.
    Conflicts,
}

/// The changes from `before` to `now`. Nothing fires for a pull request seen for the first time (a daemon that restarts must
/// not report what it reported before), for another pull request number, or for one that is not open.
pub fn pr_changes(before: Option<&crate::pr::PullRequest>, now: &crate::pr::PullRequest) -> Vec<PrChange> {
    let Some(before) = before.filter(|b| b.number == now.number) else { return Vec::new() };
    if now.state != "open" {
        return Vec::new();
    }
    let failing = |pr: &crate::pr::PullRequest| pr.checks.as_deref() == Some("failing");
    let conflicting = |pr: &crate::pr::PullRequest| pr.mergeable.as_deref() == Some("conflicting");
    let mut changes = Vec::new();
    if failing(now) && (!failing(before) || (!now.head.is_empty() && before.head != now.head)) {
        changes.push(PrChange::ChecksFailed);
    }
    if now.reviews > before.reviews {
        changes.push(PrChange::NewReviews);
    }
    if conflicting(now) && !conflicting(before) {
        changes.push(PrChange::Conflicts);
    }
    changes
}

/// What the daemon does about one change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction {
    Notify,
    /// Tell the session's agent, which counts as a fix round.
    Agent,
    /// Catch the branch up with its base; a clash goes to the agent.
    CatchUp,
    /// The agent would get it, but it had `max_fix_rounds` messages on this pull request already: tell the person.
    OutOfRounds,
}

/// The reaction the settings ask for, or None when they watch nothing of this kind.
pub fn reaction(settings: &ShipSettings, change: PrChange, fix_rounds: u32) -> Option<Reaction> {
    let watched = |mode: WatchMode| match mode {
        WatchMode::Off => None,
        WatchMode::Notify => Some(Reaction::Notify),
        WatchMode::Agent => Some(Reaction::Agent),
    };
    let wanted = match change {
        PrChange::ChecksFailed => watched(settings.checks),
        PrChange::NewReviews => watched(settings.reviews),
        PrChange::Conflicts => match settings.conflicts {
            ConflictMode::Off => None,
            ConflictMode::Notify => Some(Reaction::Notify),
            ConflictMode::CatchUp => Some(Reaction::CatchUp),
            ConflictMode::Agent => Some(Reaction::Agent),
        },
    }?;
    Some(if wanted == Reaction::Agent && fix_rounds >= settings.max_fix_rounds { Reaction::OutOfRounds } else { wanted })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(checks: Option<&str>, head: &str, reviews: u64, mergeable: &str) -> crate::pr::PullRequest {
        crate::pr::PullRequest {
            number: 7,
            url: String::new(),
            state: "open".into(),
            draft: false,
            checks: checks.map(str::to_owned),
            title: String::new(),
            additions: 0,
            deletions: 0,
            mergeable: Some(mergeable.into()),
            head: head.into(),
            reviews,
        }
    }

    #[test]
    fn changes_fire_once_per_transition_and_never_on_a_first_sighting() {
        let base = pr(Some("pending"), "a", 0, "mergeable");
        assert_eq!(pr_changes(None, &pr(Some("failing"), "a", 3, "conflicting")), [], "first sighting");
        assert_eq!(pr_changes(Some(&base), &pr(Some("failing"), "a", 0, "mergeable")), [PrChange::ChecksFailed]);
        assert_eq!(pr_changes(Some(&pr(Some("failing"), "a", 0, "mergeable")), &pr(Some("failing"), "a", 0, "mergeable")), [], "still failing on the same head");
        assert_eq!(pr_changes(Some(&pr(Some("failing"), "a", 0, "mergeable")), &pr(Some("failing"), "b", 0, "mergeable")), [PrChange::ChecksFailed], "failed again after a push");
        assert_eq!(pr_changes(Some(&base), &pr(Some("pending"), "a", 1, "conflicting")), [PrChange::NewReviews, PrChange::Conflicts]);
        let mut closed = pr(Some("failing"), "a", 1, "conflicting");
        closed.state = "merged".into();
        assert_eq!(pr_changes(Some(&base), &closed), []);
        let mut other = pr(Some("failing"), "a", 0, "mergeable");
        other.number = 8;
        assert_eq!(pr_changes(Some(&base), &other), [], "another pull request is a first sighting");
    }

    #[test]
    fn each_change_takes_its_own_setting_and_the_agent_stops_after_max_fix_rounds() {
        let settings = ShipSettings { checks: WatchMode::Agent, reviews: WatchMode::Notify, conflicts: ConflictMode::CatchUp, max_fix_rounds: 2, ..ShipSettings::default() };
        assert_eq!(reaction(&settings, PrChange::ChecksFailed, 1), Some(Reaction::Agent));
        assert_eq!(reaction(&settings, PrChange::ChecksFailed, 2), Some(Reaction::OutOfRounds));
        assert_eq!(reaction(&settings, PrChange::NewReviews, 9), Some(Reaction::Notify), "a notification is never out of rounds");
        assert_eq!(reaction(&settings, PrChange::Conflicts, 0), Some(Reaction::CatchUp));
        assert_eq!(reaction(&ShipSettings::default(), PrChange::ChecksFailed, 0), None, "off by default");
    }

    fn layer(json: &str) -> ShipLayer {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_defaults_turn_everything_off() {
        let s = ShipSettings::default();
        assert_eq!((s.checks, s.reviews, s.conflicts, s.max_fix_rounds), (WatchMode::Off, WatchMode::Off, ConflictMode::Off, 3));
        assert!(!s.watches());
    }

    #[test]
    fn a_layer_replaces_only_the_keys_it_sets() {
        let machine = layer(r#"{"max_fix_rounds": 5, "watch": {"checks": "notify", "reviews": "notify"}}"#);
        let rule = layer(r#"{"watch": {"checks": "agent"}}"#);
        let s = ShipSettings::default().with(&machine).with(&rule);
        assert_eq!((s.checks, s.reviews, s.conflicts, s.max_fix_rounds), (WatchMode::Agent, WatchMode::Notify, ConflictMode::Off, 5));
        assert_eq!(machine.merged(&rule), layer(r#"{"max_fix_rounds": 5, "watch": {"checks": "agent", "reviews": "notify"}}"#));
        assert_eq!(ShipSettings::default().with(&machine.merged(&rule)), s, "merging layers first gives the same settings");
    }

    #[test]
    fn a_stored_open_or_draft_is_dropped() {
        let stored = layer(r#"{"open": "ask", "draft": false, "watch": {"checks": "notify"}}"#);
        assert_eq!(stored, layer(r#"{"watch": {"checks": "notify"}}"#));
        assert_eq!(layer(r#"{"open": "auto"}"#), ShipLayer::default());
        assert_eq!(serde_json::to_value(&stored).unwrap(), serde_json::json!({"watch": {"checks": "notify"}}));
        let settings: ShipSettings = serde_json::from_value(serde_json::json!({"open": "ask", "draft": true, "checks": "notify", "reviews": "off", "conflicts": "off", "max_fix_rounds": 3})).unwrap();
        assert_eq!(settings.checks, WatchMode::Notify);
    }

    #[test]
    fn unknown_keys_and_values_and_a_huge_round_cap_are_refused() {
        assert!(serde_json::from_str::<ShipLayer>(r#"{"merge": "when_green"}"#).is_err());
        assert!(serde_json::from_str::<ShipLayer>(r#"{"watch": {"checks": "sometimes"}}"#).is_err());
        assert!(serde_json::from_str::<ShipLayer>(r#"{"watch": {"conflicts": "catch_up", "nope": 1}}"#).is_err());
        assert!(layer(r#"{"max_fix_rounds": 21}"#).check().is_err());
        assert!(layer(r#"{"max_fix_rounds": 0}"#).check().is_ok());
        assert!(layer("{}").is_empty() && layer(r#"{"watch": {}}"#).is_empty());
    }
}
