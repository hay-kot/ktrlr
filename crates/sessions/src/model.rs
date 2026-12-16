use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use ktrlr_kernel::Timestamp;
pub use ktrlr_kernel::pins::{Pin, PinKind};

/// What a tag sits on: the two kinds a pin points at (a chat is a session), and an inbox or a folder of one, which the inbox
/// keeps by `<workflow>/<node>` and `<workflow>/<folder>`, a workflow by its id, a chat workspace by its key and one of its
/// schedules by `<workspace key>#<schedule id>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Terminal,
    Session,
    Inbox,
    Folder,
    Workflow,
    /// A repository, by owner/repo.
    Repo,
    /// A chat workspace, by its key.
    Workspace,
    /// A workspace's schedule, by `<workspace key>#<schedule id>`.
    Schedule,
    /// A run, by its id (`r-1a2b3c4d`). Its tags go when the run store prunes it.
    Run,
    /// A Drive document or folder, by `<project>/<path>` (`hay-kot/ktrlr/plans/a.md`), or `<project>` for the project folder.
    /// Its tags follow drive.move and go when it is deleted.
    Drive,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Terminal => "terminal",
            ItemKind::Session => "session",
            ItemKind::Inbox => "inbox",
            ItemKind::Folder => "folder",
            ItemKind::Workflow => "workflow",
            ItemKind::Repo => "repo",
            ItemKind::Workspace => "workspace",
            ItemKind::Schedule => "schedule",
            ItemKind::Run => "run",
            ItemKind::Drive => "drive",
        }
    }

    pub fn parse(text: &str) -> Option<ItemKind> {
        match text {
            "terminal" => Some(ItemKind::Terminal),
            "session" => Some(ItemKind::Session),
            "inbox" => Some(ItemKind::Inbox),
            "folder" => Some(ItemKind::Folder),
            "workflow" => Some(ItemKind::Workflow),
            "repo" => Some(ItemKind::Repo),
            "workspace" => Some(ItemKind::Workspace),
            "schedule" => Some(ItemKind::Schedule),
            "run" => Some(ItemKind::Run),
            "drive" => Some(ItemKind::Drive),
            _ => None,
        }
    }
}

impl From<PinKind> for ItemKind {
    fn from(kind: PinKind) -> ItemKind {
        match kind {
            PinKind::Terminal => ItemKind::Terminal,
            PinKind::Session => ItemKind::Session,
        }
    }
}

/// One tag in use on this daemon, with how many items of each kind carry it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagCount {
    /// The tag as it was first spelled.
    pub tag: String,
    /// Sessions and chats that carry it.
    pub sessions: u32,
    /// Plain terminals that carry it.
    pub terminals: u32,
    /// Inboxes that carry it.
    pub inboxes: u32,
    /// Inbox folders that carry it.
    pub folders: u32,
    /// Workflows that carry it.
    pub workflows: u32,
    /// Repositories that carry it.
    pub repos: u32,
    /// Chat workspaces that carry it.
    pub workspaces: u32,
    /// Workspace schedules that carry it.
    pub schedules: u32,
    /// Runs that carry it.
    pub runs: u32,
    /// Drive documents and folders that carry it.
    pub drive: u32,
}

impl TagCount {
    pub fn add(&mut self, kind: ItemKind) {
        match kind {
            ItemKind::Session => self.sessions += 1,
            ItemKind::Terminal => self.terminals += 1,
            ItemKind::Inbox => self.inboxes += 1,
            ItemKind::Folder => self.folders += 1,
            ItemKind::Workflow => self.workflows += 1,
            ItemKind::Repo => self.repos += 1,
            ItemKind::Workspace => self.workspaces += 1,
            ItemKind::Schedule => self.schedules += 1,
            ItemKind::Run => self.runs += 1,
            ItemKind::Drive => self.drive += 1,
        }
    }
}

/// What this machine's scheduler remembers of one schedule of an agent workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleState {
    /// The machine whose scheduler owns the row: `local` for the daemon's own.
    pub machine: String,
    /// The workspace key on that machine.
    pub workspace: String,
    pub schedule_id: String,
    pub paused: bool,
    /// The newest due time (Unix seconds) the scheduler has dealt with, whether it fired, skipped or suppressed it.
    pub last_due: i64,
    /// The newest fire the scheduler tried: when, how it went (`started` or `failed`), the chat and run it made, and why it failed.
    pub last_at: Option<Timestamp>,
    pub last_status: Option<String>,
    pub last_session: Option<String>,
    pub last_run: Option<String>,
    pub last_error: Option<String>,
}

impl ScheduleState {
    pub fn new(machine: &str, workspace: &str, schedule_id: &str, last_due: i64) -> Self {
        ScheduleState {
            machine: machine.to_owned(),
            workspace: workspace.to_owned(),
            schedule_id: schedule_id.to_owned(),
            paused: false,
            last_due,
            last_at: None,
            last_status: None,
            last_session: None,
            last_run: None,
            last_error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// In use: its name is taken and its terminals run.
    Active,
    /// Its terminals are ended but its checkout and record stay, and it keeps its name.
    Stopped,
    /// Done with. A clone the daemon owns waits here to be reused by the next session of its repo.
    Recycled,
    /// Its checkout failed a check; it is never reused.
    Corrupted,
    /// A create is still checking it out and starting its terminals. It holds its name.
    Creating,
    /// A create ended without finishing. The record, its name and any partial checkout stay for a retry or a delete.
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Stopped => "stopped",
            State::Recycled => "recycled",
            State::Corrupted => "corrupted",
            State::Creating => "creating",
            State::Failed => "failed",
        }
    }

    /// Whether a session in this state keeps its name from every other session.
    pub fn holds_name(self) -> bool {
        matches!(self, State::Active | State::Stopped | State::Creating | State::Failed)
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(State::Active),
            "stopped" => Some(State::Stopped),
            "recycled" => Some(State::Recycled),
            "corrupted" => Some(State::Corrupted),
            "creating" => Some(State::Creating),
            "failed" => Some(State::Failed),
            _ => None,
        }
    }
}

/// Session commands that only one kind supports, by the name the app's
/// commands use (`command:arg` where one argument decides). This is the one
/// list: the daemon refuses the rest for a kind, and the session view carries
/// them as `refuses` so every menu, button and palette entry leaves them out.
/// A chat has a workspace folder, not a checkout: nothing to recycle. Its agents run the workspace's command for their
/// driver, and `session.start` brings them back. `session.risk` answers for it with nothing at risk, so a delete asks
/// the same way for every kind.
pub const KIND_ONLY: &[(&str, Kind)] = &[("session.recycle", Kind::Code)];

/// What a session is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A checkout with an agent and shells.
    #[default]
    Code,
    /// An agent in an agent workspace folder: no repository, no clone, and no shell behind the agent.
    Chat,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Code => "code",
            Kind::Chat => "chat",
        }
    }

    /// Whether a session of this kind supports `command` (see `KIND_ONLY`).
    pub fn allows(self, command: &str) -> bool {
        KIND_ONLY.iter().all(|(only, kind)| *only != command || *kind == self)
    }

    /// The commands a session of this kind does not support, for its view.
    pub fn refuses(self) -> Vec<String> {
        KIND_ONLY.iter().filter(|(_, kind)| *kind != self).map(|(command, _)| (*command).to_owned()).collect()
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "code" => Some(Kind::Code),
            "chat" => Some(Kind::Chat),
            _ => None,
        }
    }
}

/// What an agent command runs, resolved once when the agent starts and kept from then on. Nothing reads a command line
/// again to learn it, so a renamed binary or a command inside a wrapper keeps its agent's behaviour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Identity {
    /// The agent driver's name (`claude`, `codex`, `pi`), or the name of an agent ktrlr runs over ACP.
    pub driver: String,
    /// The integration of a custom driver, or `none` for terminal-only. Built-in identities infer it from `driver`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// The driver's named variant the agent started as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// The wrapper the agent's command runs inside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapper: Option<String>,
}

impl Identity {
    pub fn of(driver: &str) -> Identity {
        Identity { driver: driver.to_owned(), adapter: None, variant: None, wrapper: None }
    }
}

/// What a session was started with, so `session.start` can start it again. The prompt is not kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Launch {
    /// The command of the session's oldest agent that is not closed, which the daemon fills in when it answers; None without one.
    /// The session's agents are its `agents`: the stored record does not keep this.
    pub agent: Option<String>,
    /// What `agent` runs, as the daemon fills it in when it answers. None when the session has no agent or its command runs none ktrlr knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    /// The shell terminals, by name.
    pub terminals: Vec<String>,
    /// The command a terminal runs, by name, for terminals a rule gave one. The rest are plain shells.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, String>,
    /// The existing branch of the remote the checkout started on (`session.create`'s `branch`), so a retried create checks out the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl Default for Launch {
    /// What sessions started with before the record kept it.
    fn default() -> Self {
        Launch { agent: Some("claude".into()), identity: None, terminals: vec!["shell".into()], commands: BTreeMap::new(), branch: None }
    }
}

/// A session's stored record. Its terminals are not part of it: they live in core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    pub id: String,
    /// The machine the session runs on: `local` for the daemon's own.
    pub machine: String,
    pub name: String,
    /// The name as a slug: unique among active and stopped sessions.
    pub slug: String,
    /// The git remote it was cloned from; empty for a folder that is not a clone.
    pub remote: String,
    /// owner/repo from the remote, empty when there is none.
    pub repo: String,
    /// The checkout on this machine.
    pub path: String,
    /// The daemon cloned the folder, so it may reset and reuse it. A folder it adopted is never reset.
    pub owned: bool,
    pub state: State,
    pub launch: Launch,
    /// Client-defined data. The store keeps it as given and never reads it.
    pub props: Map<String, Value>,
    /// Labels for finding sessions, in the order they were added. Rules are in `tags`.
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub kind: Kind,
    /// A chat's workspace on this machine: the folder name under the root, or the absolute path of an external workspace.
    /// Clients see it as `<machine>/workspace/<key>`, which the daemon and the hub write into the view.
    #[serde(default)]
    pub workspace: Option<String>,
    /// The conversation id of the session's oldest agent that is not closed, which the daemon fills in when it answers. Each agent
    /// keeps its own under `agents`.
    #[serde(default)]
    pub agent_session_id: Option<String>,
    /// The inbox item the session was started from (`launch-session` actions). A bare id is an item of this machine; one of another machine names it (`box/i-1a2b3c4d`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_item: Option<String>,
    /// SHA-256 of the session's `KTRLR_TOKEN`. It never leaves the daemon.
    #[serde(skip)]
    pub token_hash: Option<String>,
}

/// Whether an agent of a session runs, waits for the session to start, or was ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// It runs, or ran when last seen and its session is active.
    Running,
    /// It ran when its session stopped, so a start brings it back.
    Stopped,
    /// The person or the agent ended it. The row stays so that opening the same program again resumes its conversation.
    Closed,
}

impl AgentState {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentState::Running => "running",
            AgentState::Stopped => "stopped",
            AgentState::Closed => "closed",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(AgentState::Running),
            "stopped" => Some(AgentState::Stopped),
            "closed" => Some(AgentState::Closed),
            _ => None,
        }
    }
}

/// One agent of a session or chat: a running or resumable instance of a driver, stored in `session_agents`.
/// Its full id is `<machine>/<session>/<name>`, with the machine of the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRecord {
    pub session: String,
    /// Unique within the session. It is the agent's terminal name (`ktrlr.terminal`) and the key of its conversation view.
    pub name: String,
    /// The command line the agent runs, as the person wrote it. Empty when nothing recorded it: a chat's agent runs its
    /// workspace's command, and an agent that only held a conversation id has no line yet.
    pub command: String,
    /// What `command` runs, as resolved when the agent started.
    pub identity: Option<Identity>,
    /// The conversation id the agent holds.
    pub conversation: Option<String>,
    /// `terminal` or `conversation`.
    pub view: String,
    pub mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub state: AgentState,
    pub created_at: Timestamp,
    /// When the agent last changed: the "last active" time for history and reopen.
    pub active_at: Timestamp,
}

/// The oldest agent that is not closed: the one that stands in for "the main agent" for clients that still think in a
/// main agent and extras. slice 5 (t-4f09dcii) removes those clients.
pub fn oldest_open(agents: &[AgentRecord]) -> Option<&AgentRecord> {
    agents.iter().filter(|a| a.state != AgentState::Closed).min_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)))
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Git(String),
    #[error(transparent)]
    Open(#[from] ktrlr_kernel::db::OpenError),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

#[cfg(test)]
mod kind_tests {
    use super::*;

    #[test]
    fn each_kind_refuses_the_other_kinds_commands_and_allows_the_rest() {
        assert!(!Kind::Chat.allows("session.recycle") && Kind::Code.allows("session.recycle"));
        assert!(Kind::Chat.allows("session.stop") && Kind::Code.allows("session.delete"), "commands both kinds have are not listed");
        assert!(Kind::Code.refuses().is_empty());
        assert!(Kind::Chat.refuses().iter().all(|c| !Kind::Chat.allows(c)));
    }
}
