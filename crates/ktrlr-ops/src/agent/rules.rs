//! Per-repo setup rules: which agent, branch, files and terminals a session of a
//! repository gets. Each machine's daemon reads its own `rules` and `agents` in
//! `daemon.json` and applies them to the sessions it creates.

use std::collections::BTreeMap;

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::conversation::AgentView;
use super::sessions::{CloneStrategy, CopyOnWrite, TOOLSET};
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

/// One rule of `daemon.json`. A rule matches the repository's canonical `owner/repo`; every matching rule applies, in file order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// A glob on `owner/repo`: `*` matches within one segment, so `grafana/*` is every Grafana repository. `""` or `*/*` matches every repository, also one with no remote.
    pub pattern: String,
    /// The agent: a name from `agents.profiles`, else a command line. The last matching rule that sets it wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Wrapper for the agent. The last matching rule wins; `none` clears the driver default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<String>,
    /// The branch a new checkout starts on, with `{slug}`, `{name}`, `{owner}` and `{repo}`. The last matching rule that sets it wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_template: Option<String>,
    /// How to check out the remote when neither session.create nor the repository's `repos` entry says. The last matching rule that sets it wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_strategy: Option<CloneStrategy>,
    /// Copy-on-write checkouts, per strategy, when the repository's `repos` entry does not say. Each of `full` and `worktree` comes from the last matching rule that sets it.
    #[serde(default, skip_serializing_if = "CopyOnWrite::is_unset")]
    pub copy_on_write: CopyOnWrite,
    /// Shell commands for the new checkout, in order. The commands of every matching rule are appended in file order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<String>,
    /// Globs of files to copy from the repository's main folder into the new checkout, for example `.env`. Relative to the repository root. The globs of every matching rule are appended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,
    /// The terminals to start beside the agent when session.create names none. The last matching rule that sets this wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<Vec<RuleTerminal>>,
    /// Opening and watching the pull requests of the repository's sessions. Each key comes from the last matching rule that sets it, over daemon.json's `ship`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship: Option<sessions::ship::ShipLayer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleTerminal {
    /// Letters, digits, `-` and `_`.
    pub name: String,
    /// Run in the login shell in the checkout; the shell stays open when it exits. Default: a plain shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// `agents` in `daemon.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct AgentsConfig {
    /// The profile (or command line) a session gets when session.create and the rules name none. Default: claude.
    pub default: Option<String>,
    pub profiles: BTreeMap<String, AgentProfile>,
    /// Machine preferences keyed by driver name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, DriverSettings>,
    /// Per agent program (`claude`, `gemini`): the view a newly started agent of it opens in, in a new session or a
    /// new tab. `terminal`, the default, is never written. A started agent keeps the view it was left in.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub open_in: BTreeMap<String, AgentView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct DriverSettings {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_in: Option<AgentView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire: Option<super::agents::WiringFlags>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentProfile {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// Variables set for the agent only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct RulesResolveIn {
    /// The machine whose rules to apply. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// A git remote, or `owner/repo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remote: Option<String>,
    /// A folder on that machine; its origin is the remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub path: Option<String>,
}

impl Validate for RulesResolveIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        match (&self.remote, &self.path) {
            (Some(_), Some(_)) => Err(RpcError::new(ErrorKind::Invalid, "give remote or path, not both")),
            (None, None) => Err(RpcError::new(ErrorKind::Invalid, "give remote (a git remote or owner/repo) or path (a folder)")),
            (Some(value), _) | (_, Some(value)) if value.trim().is_empty() => Err(RpcError::new(ErrorKind::Invalid, "remote and path cannot be empty")),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MatchedRule {
    /// Position in the `rules` list of daemon.json, from 0.
    pub index: usize,
    pub pattern: String,
}

/// Where the agent of a resolution came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    Rule,
    /// `agents.default`.
    Default,
    /// Neither a rule nor `agents.default` names one: claude.
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedAgent {
    /// A profile name or a command line, as the rule or the default gives it.
    pub name: String,
    pub source: AgentSource,
    /// The command line the agent terminal runs.
    pub command: String,
    /// `name` is a profile of `agents.profiles`.
    pub profile: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RulesResolveOut {
    pub machine: String,
    /// The canonical `owner/repo`; empty for a repository with no remote.
    pub repo: String,
    /// The rules that matched, in file order.
    pub matched: Vec<MatchedRule>,
    pub agent: ResolvedAgent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_strategy: Option<CloneStrategy>,
    #[serde(default, skip_serializing_if = "CopyOnWrite::is_unset")]
    pub copy_on_write: CopyOnWrite,
    pub setup: Vec<String>,
    pub copy: Vec<String>,
    /// None: no matching rule sets terminals, so session.create's own or the default shell apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<Vec<RuleTerminal>>,
    /// The matching rules' `ship` keys, merged; daemon.json's own `ship` and a session's override are not in it.
    #[serde(default, skip_serializing_if = "sessions::ship::ShipLayer::is_empty")]
    pub ship: sessions::ship::ShipLayer,
}

pub struct RulesResolve;

impl Op for RulesResolve {
    const SPEC: Spec = Spec {
        name: "rules.resolve",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show which setup rules apply to a repository on a machine",
        guidance: "Answer with the merged result of the machine's `rules` and `agents` (daemon.json) for a remote or a folder, and the rules that matched, as session.create would apply them. \
                   Scalar fields (agent, branch_template, clone_strategy, each copy_on_write field) come from the last matching rule, setup and copy are appended in file order, and terminals come from the last rule that sets them. \
                   Setup commands are shown, not run.",
    };
    type In = RulesResolveIn;
    type Out = RulesResolveOut;
}
