//! A session as clients see it: the record, its checkout's branch, and its
//! live terminals with their agent status.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentState, Session, Timestamp};

/// The label that ties a core terminal to its session: the session id.
pub const SESSION_LABEL: &str = "ktrlr.session";
/// The terminal's name inside its session (`claude`, `shell`).
pub const TERMINAL_LABEL: &str = "ktrlr.terminal";
/// The app space a terminal shows in. A session's space id is the session id.
pub const SPACE_LABEL: &str = "ktrlr.space";
/// `<space>:<tab>`: the tab a terminal shows in.
pub const TAB_LABEL: &str = "ktrlr.tab";
/// `agent` or `shell`.
pub const ROLE_LABEL: &str = "ktrlr.role";
/// The last turn a person looked at (docs/labels.md).
pub const SEEN_LABEL: &str = "ktrlr.seen";
/// On an extra claude or pi agent terminal: the conversation id ktrlr started it with, so its conversation view
/// resumes that conversation and not another agent's in the same folder.
pub const AGENT_SESSION_LABEL: &str = "ktrlr.agent_session";
/// On an agent terminal that runs another command than its session's agent (a `claude` tab in a pi session): that
/// command line, which its conversation view runs.
pub const AGENT_COMMAND_LABEL: &str = "ktrlr.agent_command";
/// On an agent terminal: what its command runs (`Identity`), as the daemon resolved it when it started the terminal.
/// A terminal whose command runs no agent ktrlr knows has none.
pub const AGENT_DRIVER_LABEL: &str = "ktrlr.agent_driver";
pub const AGENT_ADAPTER_LABEL: &str = "ktrlr.agent_adapter";
pub const AGENT_VARIANT_LABEL: &str = "ktrlr.agent_variant";
pub const AGENT_WRAPPER_LABEL: &str = "ktrlr.agent_wrapper";
/// On an agent terminal the daemon is about to end because its agent moved to the conversation view: `conversation`.
/// Set before the kill, so whoever sees the terminal end (every screen, through core's finished record) reads why and
/// keeps its pane as the conversation. Not the session prop `ktrlr.view`.
pub const ENDING_VIEW_LABEL: &str = "ktrlr.ending_view";
/// On an agent terminal or shell the daemon starts for a session, not on its setup terminal, until that start is over: an id of the start.
/// When core answers too late, or after the daemon that asked is gone, the daemon knows the terminal by it and ends it when nobody wants it.
pub const LAUNCH_LABEL: &str = "ktrlr.launch";
/// On the terminal of an agent that takes over from another one (`session.switch`), beside `LAUNCH_LABEL` until the old one ended: which one,
/// as the daemon writes it. A daemon that finds both labels of an earlier daemon ends one of the two agents.
pub const REPLACES_LABEL: &str = "ktrlr.replaces";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Agent,
    Shell,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Agent => "agent",
            Role::Shell => "shell",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionView {
    #[serde(flatten)]
    pub session: Session,
    /// The checkout's branch; None for a detached HEAD or a folder outside git.
    pub branch: Option<String>,
    /// The checkout's uncommitted file count and its place against its upstream, as the daemon last read it: every 5 s while an agent works or an app shows the session, up to 60 s late for a quiet one. None for a chat, a folder outside git, or before the first read.
    #[serde(default)]
    pub git: Option<crate::git::GitStatus>,
    /// The pull request of the checkout's branch, as its forge reported it on the session's machine (every 60 s). None without a branch, without a pull request, for a host with no forge in `forges` of daemon.json, when the forge's CLI is missing or logged out, and before the first read.
    #[serde(default)]
    pub pr: Option<crate::pr::PullRequest>,
    /// The ship settings that apply to the session (daemon.json, its rules and its own override) with the agent's pull request draft, as the pull request thread last resolved them. None for a chat and before the first read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship: Option<crate::ship::ShipState>,
    /// What needs the person most over its agents and terminals, whichever view an agent runs in: blocked, done, working or idle. None: no agent reports.
    pub status: Option<String>,
    /// Agents first, then by name.
    pub terminals: Vec<SessionTerminal>,
    /// The session's agents, oldest first, from its `session_agents` rows. A running agent terminal that has no row follows them.
    #[serde(default)]
    pub agents: Vec<SessionAgent>,
    /// The newest run for the session (its create or recycle): the one to open to see what it is doing or why it failed.
    #[serde(default)]
    pub run_id: Option<String>,
    /// Commands this session's kind does not support (`Kind::refuses`): the daemon refuses them, and clients do not offer them.
    #[serde(default)]
    pub refuses: Vec<String>,
}

/// An agent of the session, in the terminal or the conversation view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionAgent {
    /// Unique within the session: the agent's terminal name, and the key of its conversation view.
    pub name: String,
    /// What the agent runs (`claude`, `pi`): from its record, else from its terminal. None when neither knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    /// `terminal` or `conversation`.
    pub view: String,
    pub state: AgentState,
    /// The conversation id the agent holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// The address of the agent's live core terminal, for the terminal ops. None for an agent in the conversation view and for one that does not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// blocked, done, working or idle, as for a terminal: from the agent's terminal, or from its conversation in the conversation view. None for an agent that does not run and one that has not reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// What an agent in the conversation view waits for the person to answer: its question, or the tool it wants to run, cut at 500 characters. None while it does not wait, and for an agent in a terminal, whose report has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Names what `question` waits for: the same while the agent waits, another one the next time. A hub whose link was down tells by it that the agent asks something new. None as for `question`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<String>,
    /// Whether no turn waits for that answer, as for a question of an extension between turns, so that the answer finishes none. None while the agent does not wait, and from an older ktrl.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_turn: Option<bool>,
    /// Its daemon just started again and still reads what an agent in the conversation view said before, so `status` cannot tell yet if it waits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaying: bool,
    /// When the agent last changed (opened, closed, stopped, started): a click on a session with several agents opens the one with the newest. None for a running agent terminal that has no row yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionTerminal {
    pub name: String,
    pub role: Role,
    /// The core terminal's address, for the terminal ops.
    pub address: String,
    /// The machine its core runs on (`local` for this one), from the address.
    pub machine: String,
    /// blocked, done, working or idle, by the shared rules in docs/labels.md; None until its program reports.
    pub status: Option<String>,
    /// The program's own report (OSC 7501), as it sent it.
    pub report: Option<Report>,
    /// Core's turn counter: it rises each time the terminal stops working.
    pub turn: u64,
    /// An agent's context use, read from its screen's status line when its status or turn moves; None when the screen shows none.
    #[serde(default)]
    pub context: Option<crate::context::ContextUse>,
    /// An agent's input box, read from its screen when its status or turn moves; None when the screen shows no box. Dim suggestions are not input: see `InputBox`.
    #[serde(default)]
    pub input: Option<crate::input::InputBox>,
    /// Whether this agent terminal's pane offers the conversation view: its program has one the daemon can drive.
    /// False on a shell.
    #[serde(default)]
    pub conversation: bool,
    /// Why an agent terminal's pane offers no conversation view, in words for a person; None on a shell and when it
    /// offers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_off: Option<String>,
    /// The conversation an agent terminal holds, for its tab's tooltip; None on a shell and on an agent with no id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<ConversationAbout>,
}

/// What a tab says about an agent's conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationAbout {
    /// The agent's own id of the conversation.
    pub id: String,
    /// The person's first message, on one line and cut short; None until the agent wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// When the agent's transcript last changed, in Unix milliseconds; None before it wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    pub state: String,
    pub app: Option<String>,
    /// For blocked: permission or question, as the program says.
    pub kind: Option<String>,
    pub msg: Option<String>,
}

/// A status as a person should see it (docs/labels.md): blocked and error need
/// them, working is working, and anything else is done until they look at the
/// turn (`seen`), then idle. With no seen label, an ended turn counts as done.
pub fn shown_status(word: &str, turn: u64, seen: Option<u64>) -> &'static str {
    match word {
        "blocked" | "error" => "blocked",
        "working" => "working",
        _ if seen.map_or(turn > 0, |seen| turn > seen) => "done",
        _ => "idle",
    }
}

/// How much a status needs the person, as the app ranks it.
pub fn priority(status: Option<&str>) -> u8 {
    match status {
        Some("blocked") => 4,
        Some("done") => 3,
        Some("working") => 2,
        Some("idle") => 1,
        _ => 0,
    }
}

pub fn rollup<'a>(statuses: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    statuses.into_iter().flatten().max_by_key(|s| priority(Some(s))).map(str::to_owned)
}

impl SessionView {
    pub fn new(session: Session, branch: Option<String>, mut terminals: Vec<SessionTerminal>) -> Self {
        terminals.sort_by(|a, b| (a.role != Role::Agent, &a.name, &a.address).cmp(&(b.role != Role::Agent, &b.name, &b.address)));
        let status = rollup(terminals.iter().map(|t| t.status.as_deref()));
        SessionView { refuses: session.kind.refuses(), session, branch, git: None, pr: None, ship: None, status, terminals, agents: Vec::new(), run_id: None }
    }

    /// Sets the agents and rolls the session's status up over them and the terminals: an agent in the conversation view has no terminal, so
    /// only its own status shows that it needs the person.
    pub fn with_agents(mut self, agents: Vec<SessionAgent>) -> Self {
        self.status = rollup(self.terminals.iter().map(|t| t.status.as_deref()).chain(agents.iter().map(|a| a.status.as_deref())));
        self.agents = agents;
        self
    }

    /// The named terminal, else the first agent, else the first terminal.
    pub fn terminal(&self, name: Option<&str>) -> Option<&SessionTerminal> {
        match name {
            Some(name) => self.terminals.iter().find(|t| t.name == name || t.address == name),
            None => self.terminals.iter().find(|t| t.role == Role::Agent).or_else(|| self.terminals.first()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;

    fn term(name: &str, role: Role, status: Option<&str>) -> SessionTerminal {
        SessionTerminal {
            name: name.into(),
            role,
            address: format!("t-{name}"),
            machine: crate::LOCAL_MACHINE.into(),
            status: status.map(str::to_owned),
            report: None,
            turn: 0,
            context: None,
            input: None,
            conversation: false,
            conversation_off: None,
            about: None,
        }
    }

    fn session() -> Session {
        Session {
            id: "s-1".into(),
            machine: crate::LOCAL_MACHINE.into(),
            name: "n".into(),
            slug: "n".into(),
            remote: String::new(),
            repo: String::new(),
            path: "/w".into(),
            owned: false,
            state: State::Active,
            launch: Default::default(),
            props: Default::default(),
            tags: Vec::new(),
            created_at: Timestamp(1),
            updated_at: Timestamp(1),
            kind: Default::default(),
            workspace: None,
            source_item: None,
            token_hash: None,
        }
    }

    #[test]
    fn statuses_follow_the_shared_seen_rules() {
        assert_eq!(shown_status("error", 0, None), "blocked");
        assert_eq!(shown_status("working", 3, Some(3)), "working");
        assert_eq!(shown_status("idle", 3, Some(2)), "done");
        assert_eq!(shown_status("done", 3, Some(3)), "idle");
        assert_eq!(shown_status("idle", 0, None), "idle");
        assert_eq!(shown_status("idle", 1, None), "done");
    }

    #[test]
    fn a_view_puts_agents_first_and_rolls_status_up() {
        let view = SessionView::new(session(), None, vec![term("shell", Role::Shell, None), term("codex", Role::Agent, Some("working")), term("claude", Role::Agent, Some("blocked"))]);
        let names: Vec<&str> = view.terminals.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["claude", "codex", "shell"]);
        assert_eq!(view.status.as_deref(), Some("blocked"));
        assert_eq!(view.terminal(None).unwrap().name, "claude");
        assert_eq!(view.terminal(Some("shell")).unwrap().name, "shell");
        assert_eq!(view.terminal(Some("t-codex")).unwrap().name, "codex");
        assert!(view.terminal(Some("nope")).is_none());
    }

    #[test]
    fn a_view_agent_with_no_terminal_counts_in_the_status_rollup() {
        let agent = |name: &str, status: Option<&str>| SessionAgent {
            name: name.into(),
            driver: None,
            view: "conversation".into(),
            state: AgentState::Running,
            conversation: None,
            terminal: None,
            status: status.map(str::to_owned),
            question: None,
            wait: None,
            outside_turn: None,
            replaying: false,
            active_at: None,
        };
        let view = SessionView::new(session(), None, vec![term("claude", Role::Agent, Some("working"))]);
        assert_eq!(view.status.as_deref(), Some("working"));
        let view = view.with_agents(vec![agent("claude", Some("working")), agent("pi", Some("blocked"))]);
        assert_eq!(view.status.as_deref(), Some("blocked"), "a blocked view agent shows on the session");
        let idle = SessionView::new(session(), None, Vec::new()).with_agents(vec![agent("pi", Some("idle")), agent("claude", None)]);
        assert_eq!(idle.status.as_deref(), Some("idle"));
        assert_eq!(SessionView::new(session(), None, Vec::new()).with_agents(vec![agent("pi", None)]).status, None);
    }

    #[test]
    fn the_view_flattens_the_record() {
        let value = serde_json::to_value(SessionView::new(session(), Some("main".into()), Vec::new())).unwrap();
        assert_eq!((value["id"].as_str(), value["branch"].as_str(), value["status"].is_null()), (Some("s-1"), Some("main"), true));
    }
}
