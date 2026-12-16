//! The coding agents a machine can run: which are installed there, and the
//! profiles in that machine's `daemon.json` that sessions start them with.

use crate::invalid;
use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::conversation::AgentView;
use super::rules::AgentProfile;
use super::sessions::{SwitchHow, TOOLSET};
use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

fn check_program(command: &str) -> Result<(), RpcError> {
    let command = command.trim();
    if command.is_empty() || command.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"') {
        return Err(invalid(format!("{command:?} is not one program name, such as claude")));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentDetectIn {
    /// The programs to look for, as a command line starts them (`claude codex pi`).
    #[arg(index = 1, num_args = 1.., required = true)]
    pub commands: Vec<String>,
    /// The machine to look on. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The agent command of a session you may switch with `session.switch`, as its launch names it (`claude`, `pi --model x`). An empty string stands for a session whose launch names none, which runs the default agent. With it, each answer says in `switch` how a switch to that agent would go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub switch_from: Option<String>,
}

impl Validate for AgentDetectIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        if self.commands.is_empty() {
            return Err(invalid("give at least one program, such as claude"));
        }
        self.commands.iter().try_for_each(|c| check_program(c))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentLevel {
    /// `ask`, `auto` or `full`.
    pub level: String,
    /// The flags this level adds to the agent's command line. Empty for `ask`.
    pub flags: Vec<String>,
}

/// The profile in the machine's daemon.json that runs a detected command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DetectedProfile {
    /// The profile's name in `agents.profiles`.
    pub name: String,
    pub command: String,
    pub flags: Vec<String>,
    /// The permission level a start uses: `agents.settings.<name>.permission`, else the one the profile's flags match. None: the agent has no levels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Whether it is `agents.default`.
    pub default: bool,
    /// What is wrong with the profile, when something is. Set when its command or flags carry a continue or resume
    /// flag: ktrlr sets the conversation itself and drops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Whether sessions get the ktrl MCP server and the ktrl-* skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct WiringFlags {
    pub mcp: bool,
    pub skills: bool,
}

/// What ktrlr can give an agent's sessions, and what it gives now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct AgentWiringInfo {
    /// The agent can take the ktrl MCP server.
    pub mcp: bool,
    /// The agent can take the ktrl-* skills.
    pub skills: bool,
    /// What its sessions on this machine start with now.
    pub current: WiringFlags,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DetectedAgent {
    pub command: String,
    /// What `command -v` printed in the person's login shell there. None: not installed.
    #[serde(default)]
    pub found: Option<String>,
    /// The permission levels this agent has and the flags each adds. Empty when it has none.
    #[serde(default)]
    pub levels: Vec<AgentLevel>,
    /// The machine's existing profile for this command. None: it has none.
    #[serde(default)]
    pub profile: Option<DetectedProfile>,
    /// What `agent.wire` can set for this agent and what is set now.
    #[serde(default)]
    pub wiring: AgentWiringInfo,
    /// The view `agent.view` set for this agent's new agents, and why it cannot take the conversation view.
    #[serde(default)]
    pub view: AgentViewInfo,
    /// Only with `switch_from`: how `session.switch` moves a session's conversation to this agent by default. `transcript` keeps the conversation as the agent's own transcript, `handoff` sends it a summary. None when a session cannot switch to this agent: it is the session's own agent, or it has no conversation view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<SwitchHow>,
}

/// An agent's view setting on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct AgentViewInfo {
    /// The view a new agent of it opens in on the machine; `terminal` when nothing sets one.
    pub current: AgentView,
    /// Why the agent has no conversation view, in words for a person. None: it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentDetectOut {
    pub machine: String,
    /// One per command asked for, in the order asked.
    pub agents: Vec<DetectedAgent>,
}

pub struct AgentDetect;

impl Op for AgentDetect {
    const SPEC: Spec = Spec {
        name: "agent.detect",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Find which agent programs are installed on a machine",
        guidance: "Looks for every program in one login shell on that machine, as a session's terminal there would find it. \
                   found is None for a program that is not installed. Use it to offer only the agents a machine can run. \
                   Each answer also lists the permission levels the agent has with their flags, and the profile that machine's daemon.json already has for it (with its level and whether it is the default). wiring says whether it can take the ktrl tools (mcp) and skills, and what agent.wire has set. \
                   With switch_from (the agent command of a session), switch says how session.switch would move that session's conversation to the agent: transcript or handoff, and None for the session's own agent or one with no conversation view.",
    };
    type In = AgentDetectIn;
    type Out = AgentDetectOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentSetIn {
    /// The profile's name, the agent's id (`claude`, `codex`). Sessions, rules and agents.default name it.
    #[arg(index = 1)]
    pub name: String,
    /// The program it runs. Default: the name for a new profile, the profile's own for an existing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub command: Option<String>,
    /// How much the agent may do without asking: ask, auto or full. Replaces the profile's permission flags and keeps its other flags.
    /// Only agents whose driver has permission levels take it (claude, codex, a custom driver with `permissions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub level: Option<String>,
    /// Make it agents.default, the agent of a session that names none.
    #[serde(default)]
    #[arg(long)]
    pub default: bool,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for AgentSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        let name = self.name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(invalid("a profile name is letters, digits, - and _"));
        }
        if let Some(command) = &self.command
            && command.trim().is_empty()
        {
            return Err(invalid("command cannot be empty"));
        }
        if let Some(level) = &self.level
            && !["ask", "auto", "full"].contains(&level.as_str())
        {
            return Err(invalid(format!("level {level:?} is not ask, auto or full")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentSetOut {
    pub machine: String,
    pub name: String,
    pub profile: AgentProfile,
    /// agents.default after the change.
    #[serde(default)]
    pub default: Option<String>,
}

pub struct AgentSet;

impl Op for AgentSet {
    const SPEC: Spec = Spec {
        name: "agent.set",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Add or change an agent profile in a machine's daemon.json",
        guidance: "Writes agents.profiles.<name> (and agents.default with default) in that machine's daemon.json, keeping the rest of the file as written. \
                   level sets the agent's permission flags (the levels of its driver: ask, auto, full), clears agents.settings.<name>.permission, and keeps its other flags and env. \
                   The change applies to sessions created after it; a running session keeps the command it started with.",
    };
    type In = AgentSetIn;
    type Out = AgentSetOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentWireIn {
    /// The agent: claude (tools and skills), codex (tools), pi (skills) or a custom driver's name.
    #[arg(index = 1)]
    pub agent: String,
    /// Give its sessions the ktrl MCP server. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub mcp: Option<bool>,
    /// Give its sessions the ktrl-* skills. Unset: keep what is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub skills: Option<bool>,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for AgentWireIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        check_program(&self.agent)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentWireOut {
    pub machine: String,
    pub agent: String,
    pub mcp: bool,
    pub skills: bool,
}

pub struct AgentWire;

impl Op for AgentWire {
    const SPEC: Spec = Spec {
        name: "agent.wire",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Give an agent's sessions the ktrl MCP server and skills",
        guidance: "Writes agent_wiring.<agent> in that machine's daemon.json, or agents.settings.<agent>.wire for a custom driver or an agent that has that key, which wins. Each session start then adds flags to the agent's command line \
                   (claude: --plugin-dir, codex: -c mcp_servers.ktrl...., pi: --skill) and nothing is written into the person's own agent config. \
                   claude takes both, codex only mcp and pi only skills; asking for one an agent cannot take is an error. \
                   It applies to every session's next start, also of sessions created before.",
    };
    type In = AgentWireIn;
    type Out = AgentWireOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct AgentViewIn {
    /// The agent: claude, codex, pi, gemini, copilot, opencode or a custom driver's name.
    #[arg(index = 1)]
    pub agent: String,
    /// The view a newly started agent of this program opens in: terminal (the default) or conversation.
    #[arg(index = 2)]
    pub view: AgentView,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for AgentViewIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(invalid("give the machine's name"));
        }
        check_program(&self.agent)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentViewOut {
    pub machine: String,
    pub agent: String,
    pub view: AgentView,
}

pub struct AgentViewSet;

impl Op for AgentViewSet {
    const SPEC: Spec = Spec {
        name: "agent.view",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set the view new agents of a program open in",
        guidance: "Writes agents.open_in.<agent> in that machine's daemon.json, or agents.settings.<agent>.open_in for a custom driver or an agent that has that key, which wins: the view a newly started agent of that program opens in, in a new session \
                   (session.create) or a new tab (session.open agent). terminal is the default. With conversation the agent starts in the conversation view \
                   and never in a terminal, and a create prompt is its first message. An agent already started keeps the view it was left in, and any agent with a \
                   conversation view can still switch either way. An agent without a conversation view cannot take conversation: the error says why.",
    };
    type In = AgentViewIn;
    type Out = AgentViewOut;
}
