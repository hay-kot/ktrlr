use crate::invalid;
use clap::{Args, ValueEnum};
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sessions::Risk;
use sessions::view::SessionView;

use super::conversation::named_agent;
use super::workspaces::WorkspaceId;
use crate::core::machines::MachineStatus;
use crate::core::tasks::{is_false, parse_props};
use crate::core::terminals::{SendText, SentOut};
use crate::{Effect, Layer, Op, Spec, Validate};

pub(super) const TOOLSET: &str = "sessions";

/// A terminal name inside a session: letters, digits, `-` and `_`.
pub fn valid_terminal_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// An inbox item id, bare (`i-1a2b3c4d`, this machine's) or with its machine (`box/i-1a2b3c4d`).
pub fn check_item_id(item: &str) -> Result<(), RpcError> {
    let bare = match item.split_once('/') {
        Some((machine, rest)) if !machine.is_empty() && !machine.contains('/') => rest,
        Some(_) => return Err(invalid(format!("source_item {item:?} is an item id: i-1a2b3c4d or box/i-1a2b3c4d"))),
        None => item,
    };
    match bare.strip_prefix("i-") {
        Some(rest) if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) => Ok(()),
        _ => Err(invalid(format!("source_item {item:?} is an item id: i-1a2b3c4d or box/i-1a2b3c4d"))),
    }
}

/// A branch name git takes as one argument: never an option (`-x`), no spaces or control characters, no `..`.
fn check_branch_name(branch: &str) -> Result<(), RpcError> {
    let bad = branch.is_empty()
        || branch.starts_with(['-', '/'])
        || branch.ends_with(['/', '.'])
        || branch.contains("..")
        || branch.chars().any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c));
    if bad {
        return Err(invalid(format!("branch {branch:?} is not a branch name")));
    }
    Ok(())
}

/// One session to create: every field of a single create. Entries of `sessions` are this.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionSpec {
    /// The session's name. Unique among the sessions that hold a name, by its slug.
    pub name: String,
    /// The machine to start it on. Default: local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// A git remote to clone. A recycled clone of the same repository is reused when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// An existing folder on this machine to use as it is. The daemon never resets or removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How to check out remote: `full` or `worktree`. Default: the `clone` of the repository's entry in daemon.json, else full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone: Option<CloneStrategy>,
    /// An existing branch of remote to start on, such as a pull request's head. The checkout tracks `origin/<branch>`. Default: a new branch from the rules' branch_template, else the default branch (a worktree gets a branch of its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// An agent workspace to start a chat in, as workspace.list shows its id (`box/workspace/homelab`). The chat runs on the workspace's machine, in the workspace's folder, with the agent given here, else the machine's default agent, at the workspace's permission level. It cannot be combined with remote, path, clone, branch, no_agent or terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The agent command, run by the login shell in the checkout (PowerShell on Windows). Default: claude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Launch the agent through this wrapper. `none` overrides a configured wrapper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<String>,
    /// Start no agent, only shells.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_agent: bool,
    /// A past conversation the agent continues, by its id from conversation.past. The agent must have it on the machine: a claude or pi conversation of another folder is copied to the session's folder, and the original stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// The agent's first message. With resume, its next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// A shell terminal to start, by name. Default: one named shell.
    #[serde(rename = "terminal", default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<String>,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<Map<String, Value>>,
    /// Tags for the session. They compare case-insensitively, keep the first spelling, are at most 40 characters and cannot contain commas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The inbox item the session is for, as `<machine>/<id>`, kept on the session record. It is an item of the machine that starts the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_item: Option<String>,
}

impl SessionSpec {
    pub fn validate(&self) -> Result<(), RpcError> {
        sessions::name::validate(&self.name).map_err(invalid)?;
        if let Some(item) = &self.source_item {
            check_item_id(item)?;
        }
        if self.resume.as_deref().is_some_and(|id| id.trim().is_empty()) {
            return Err(invalid("resume cannot be empty"));
        }
        if let Some(workspace) = &self.workspace {
            return self.validate_chat(workspace);
        }
        match (&self.remote, &self.path) {
            (Some(_), Some(_)) => return Err(invalid("give remote or path, not both")),
            (None, None) => return Err(invalid("give remote (a repository to clone) or path (a folder to use)")),
            (Some(r), _) | (_, Some(r)) if r.trim().is_empty() => return Err(invalid("remote and path cannot be empty")),
            _ => {}
        }
        if self.clone.is_some() && self.remote.is_none() {
            return Err(invalid("clone applies to a remote; a folder at path is used as it is"));
        }
        if let Some(branch) = &self.branch {
            if self.remote.is_none() {
                return Err(invalid("branch applies to a remote; a folder at path keeps its branch"));
            }
            check_branch_name(branch)?;
        }
        if self.no_agent && (self.agent.is_some() || self.prompt.is_some() || self.wrap.is_some() || self.resume.is_some()) {
            return Err(invalid("no_agent cannot be combined with agent, prompt, resume or wrap"));
        }
        if self.agent.as_deref().is_some_and(|a| a.trim().is_empty()) {
            return Err(invalid("agent cannot be empty"));
        }
        if let Some(bad) = self.terminals.iter().find(|t| !valid_terminal_name(t)) {
            return Err(invalid(format!("terminal name {bad:?}: use letters, digits, - and _, up to 40")));
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(twice) = self.terminals.iter().find(|t| !seen.insert(t.as_str())) {
            return Err(invalid(format!("terminal {twice:?} is named twice")));
        }
        sessions::tags::check(&self.tags).map_err(|e| invalid(e.to_string()))?;
        Ok(())
    }

    /// A chat's folder and machine come from its workspace, so every field that would set one of them is an error, not a silent drop.
    fn validate_chat(&self, workspace: &str) -> Result<(), RpcError> {
        let id = WorkspaceId::parse(workspace)?;
        let clashes: Vec<&str> = [
            ("remote", self.remote.is_some()),
            ("path", self.path.is_some()),
            ("clone", self.clone.is_some()),
            ("branch", self.branch.is_some()),
            ("no_agent", self.no_agent),
            ("terminal", !self.terminals.is_empty()),
        ]
        .into_iter()
        .filter_map(|(field, given)| given.then_some(field))
        .collect();
        if !clashes.is_empty() {
            return Err(
                invalid(format!("workspace starts a chat, so it cannot be combined with {}", clashes.join(", "))).hint("the workspace's folder is the chat's folder, and a chat always runs an agent")
            );
        }
        if let Some(machine) = self.machine.as_deref().filter(|m| *m != id.machine) {
            return Err(invalid(format!("machine {machine:?} is not the workspace's machine {:?}", id.machine)).hint("a workspace id names its machine, so leave machine out"));
        }
        sessions::tags::check(&self.tags).map_err(|e| invalid(e.to_string()))?;
        Ok(())
    }
}

/// The error of a list create that has bad entries: nothing was created, and `detail` is `[{index, error}]`.
pub fn invalid_entries(bad: Vec<(usize, String)>, of: usize) -> RpcError {
    let first = bad.first().map(|(index, error)| format!(": entry {index}: {error}")).unwrap_or_default();
    let detail: Vec<Value> = bad.iter().map(|(index, error)| serde_json::json!({"index": index, "error": error})).collect();
    invalid(format!("{} of {of} sessions cannot be created, so none was{first}", bad.len())).detail(Value::Array(detail))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionCreateIn {
    /// The session's name. Unique among active and stopped sessions by its slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub name: Option<String>,
    /// The machine to start it on. Default: local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// A git remote to clone. A recycled clone of the same repository is reused when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remote: Option<String>,
    /// An existing folder on this machine to use as it is. The daemon never resets or removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub path: Option<String>,
    /// How to check out remote: a full clone of its own, or a git worktree off one shared clone of the
    /// repository. Default: the `clone` of the repository's entry in daemon.json, else full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub clone: Option<CloneStrategy>,
    /// An existing branch of remote to start on, such as a pull request's head. The checkout tracks `origin/<branch>`. Default: a new branch from the rules' branch_template, else the default branch (a worktree gets a branch of its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub branch: Option<String>,
    /// An agent workspace to start a chat in, as workspace.list shows its id (`box/workspace/homelab`). The chat runs on the workspace's machine, in the workspace's folder, with the agent given here, else the machine's default agent, at the workspace's permission level. It cannot be combined with remote, path, clone, branch, no_agent or terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub workspace: Option<String>,
    /// The agent command, run by the login shell in the checkout (PowerShell on Windows). Default: claude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Launch the agent through this wrapper. `none` overrides a configured wrapper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub wrap: Option<String>,
    /// Start no agent, only shells.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub no_agent: bool,
    /// A past conversation the agent continues, by its id from conversation.past. The agent must have it on the machine: a claude or pi conversation of another folder is copied to the session's folder, and the original stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub resume: Option<String>,
    /// The agent's first message. With resume, its next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub prompt: Option<String>,
    /// A shell terminal to start, by name. Repeat for more. Default: one named shell.
    #[serde(rename = "terminal", default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "terminal", value_name = "NAME")]
    pub terminals: Vec<String>,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
    /// A tag for the session. Repeat for more. Tags compare case-insensitively, keep the first spelling, are at most 40 characters and cannot contain commas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// The inbox item the session is for, as `<machine>/<id>`, kept on the session record. It is an item of the machine that starts the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub source_item: Option<String>,
    /// Several sessions in one call, each with the fields above (name, remote or path, ...). Then the fields above must be absent.
    /// The answer is a batch_id and one result per entry. From the command line, give them with `--input`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub sessions: Option<Vec<SessionSpec>>,
    /// Answer when the create has ended: the active session, or the error that failed it. With sessions, answer when the whole batch has ended, with final statuses.
    /// Default: answer at once with the sessions still creating.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub wait: bool,
}

impl SessionCreateIn {
    /// The sessions to create, in order, and whether the input was a list (it answers a batch, not a session).
    pub fn specs(&self) -> Result<(Vec<SessionSpec>, bool), RpcError> {
        match &self.sessions {
            Some(list) => Ok((list.clone(), true)),
            None => {
                let name = self.name.clone().ok_or_else(|| invalid("give the session's name, or sessions to create several"))?;
                let single = SessionSpec {
                    name,
                    machine: self.machine.clone(),
                    remote: self.remote.clone(),
                    path: self.path.clone(),
                    clone: self.clone,
                    branch: self.branch.clone(),
                    workspace: self.workspace.clone(),
                    agent: self.agent.clone(),
                    wrap: self.wrap.clone(),
                    no_agent: self.no_agent,
                    resume: self.resume.clone(),
                    prompt: self.prompt.clone(),
                    terminals: self.terminals.clone(),
                    props: self.props.clone(),
                    tags: self.tags.clone(),
                    source_item: self.source_item.clone(),
                };
                Ok((vec![single], false))
            }
        }
    }

    fn single_fields_given(&self) -> Vec<&'static str> {
        [
            ("name", self.name.is_some()),
            ("machine", self.machine.is_some()),
            ("remote", self.remote.is_some()),
            ("path", self.path.is_some()),
            ("clone", self.clone.is_some()),
            ("branch", self.branch.is_some()),
            ("workspace", self.workspace.is_some()),
            ("agent", self.agent.is_some()),
            ("wrap", self.wrap.is_some()),
            ("no_agent", self.no_agent),
            ("resume", self.resume.is_some()),
            ("prompt", self.prompt.is_some()),
            ("terminal", !self.terminals.is_empty()),
            ("props", self.props.is_some()),
            ("tags", !self.tags.is_empty()),
            ("source_item", self.source_item.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, given)| given.then_some(field))
        .collect()
    }
}

impl Validate for SessionCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        let (specs, is_list) = self.specs()?;
        if !is_list {
            return specs[0].validate();
        }
        let given = self.single_fields_given();
        if !given.is_empty() {
            return Err(invalid(format!("with sessions, put {} in each entry, not at the top", given.join(", "))));
        }
        if specs.is_empty() {
            return Err(invalid("sessions is empty: give at least one session"));
        }
        // The entries are checked together with the daemon's own checks, so one error names every bad entry.
        Ok(())
    }
}

/// Checks each entry of a list as a single create is checked and names every bad one.
pub fn validate_entries(specs: &[SessionSpec]) -> Result<(), RpcError> {
    let bad: Vec<(usize, String)> = specs.iter().enumerate().filter_map(|(i, spec)| spec.validate().err().map(|e| (i, e.message))).collect();
    if bad.is_empty() { Ok(()) } else { Err(invalid_entries(bad, specs.len())) }
}

/// What a session of a list is when the answer goes out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    /// Accepted and not finished: its create run is waiting or working.
    Creating,
    Active,
    /// Its create failed, or it was accepted and then lost its name; `error` says why.
    Failed,
    /// The batch stopped after 3 failures before this one started. The session is `failed` with this as its reason.
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBatchResult {
    /// The entry's position in `sessions`, from 0.
    pub index: usize,
    pub name: String,
    pub status: BatchStatus,
    /// The session, as session.show has it. Absent when none was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionView>,
    /// The session's create run: follow it with run.logs, repeat it with run.retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Why it failed or was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBatchOut {
    /// The id of the `session.batch` run: one step per session, in order. `run.list` with batch lists the creates it started.
    pub batch_id: String,
    /// One per entry, in order.
    pub results: Vec<SessionBatchResult>,
}

/// One session for a single create, or a batch for a list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionCreateOut {
    Batch(SessionBatchOut),
    One(Box<SessionCreated>),
}

/// The session a single create made, as `session.show` gives it, and the name of the agent it starts.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionCreated {
    #[serde(flatten)]
    pub session: SessionView,
    /// The name of the agent the session starts (`claude`): the key of its `agents` entry. Absent for a session created with no agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl JsonSchema for SessionCreateOut {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SessionCreateOut".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        // The root stays an object schema: MCP output schemas must be objects.
        let one = generator.subschema_for::<SessionCreated>();
        let batch = generator.subschema_for::<SessionBatchOut>();
        schemars::json_schema!({
            "type": "object",
            "description": "The session for a single create, or the batch (batch_id and results) for sessions.",
            "anyOf": [one, batch]
        })
    }
}

pub struct SessionCreate;

impl Op for SessionCreate {
    const SPEC: Spec = Spec {
        name: "session.create",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Start one coding session, or many in one call: each a checkout with an agent and shells",
        guidance: "Agents are the main callers, so there is one op for one session or many: never loop over a single create for a list. \
                   For one session give name and remote or path. For several give sessions, a list of entries with the same fields (name, remote or path, clone, branch, agent, no_agent, resume, prompt, terminal, props, tags, machine); the top-level session fields must then be absent. \
                   From the command line, give a JSON object or array on a file or stdin: `ktrl session create --input - <<'EOF'\n[{\"name\":\"a\",\"remote\":\"git@host:org/repo.git\",\"tags\":[\"batch-1\"]},{\"name\":\"b\",\"remote\":\"git@host:org/repo.git\",\"prompt\":\"fix the flaky test\",\"tags\":[\"batch-1\",\"flaky\"]}]\nEOF`. \
                   Flags still work for one session. \
                   With workspace (an id from workspace.list) the session is a chat, not a checkout: no repository, no clone and no run. It starts on the workspace's machine, in the workspace's folder, as one agent terminal that runs the workspace's command (or in the conversation view, with prompt its first message, when agents.open_in opens that agent there), and the call answers with the active session (kind chat). \
                   The chat has no shell behind the agent: when the agent exits the chat is stopped, and session.start resumes the agent's conversation when it can. \
                   workspace cannot be combined with remote, path, clone, branch, no_agent or terminal. \
                   Clone remote (or reuse a recycled clone of it), or add a git worktree on a new branch off a shared clone of it (clone: worktree), \
                   or use the folder at path, then start the agent and the shell terminals in it. \
                   branch starts the checkout on an existing branch of remote instead (a pull request's head), tracking origin/<branch>; it wins over the rules' branch_template, and the retry of a failed create keeps it. \
                   resume continues a past conversation that conversation.past lists, in a checkout or a chat: the id must be one the session's agent has on that machine (not_found otherwise), and a conversation the agent keeps in one place (codex, an ACP agent) must not be running in another session (conflict). \
                   Every terminal gets KTRLR_SESSION set to <machine_id>/<session id>, so ktrl calls from inside act for the session on its own machine only. \
                   The input is checked and the name taken before anything else: those errors answer at once. \
                   For a list, every entry is checked first: one bad entry (a name that is taken or repeats another entry's slug, no remote or path, a path that is not a folder, a bad agent, terminal name or tag) is an invalid error, nothing is created, and detail lists {index, error} for each bad entry. \
                   Then the call answers with the session in state creating and its run_id, and the checkout and the terminals follow in a run (kind session.create). \
                   For a list the answer is {batch_id, results}: one result per entry with index, name, status (creating, active, failed or skipped), session, run_id and error. \
                   The batch is one run (kind session.batch, id batch_id) with a step per session; each session also has its own session.create run, and `run.list --batch <batch_id>` lists them. \
                   The sessions are created one after another in order. After 3 failures the rest are skipped: they end failed with the error \"skipped: the batch stopped after 3 failures\", and their runs are cancelled. \
                   Follow a run with `ktrl run logs <run_id> --follow`, or watch the sessions topic for session.updated: the session becomes active, or failed with the run holding the error. \
                   A failed session keeps its name and any partial checkout: `ktrl run retry <run_id>` repeats the create on it (the first message is not sent again), \
                   and session.delete removes it. Cancel a creating session with run.cancel. \
                   With wait the call holds until the run ends and answers the active session, or the error that failed the create; for a list it holds until the batch run ends and answers every result with its final status.",
    };
    type In = SessionCreateIn;
    type Out = SessionCreateOut;
}

/// How a session checks out its remote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum CloneStrategy {
    /// A clone of its own. Recycling resets it for the next session of the repository.
    #[default]
    Full,
    /// A worktree on a new branch off one shared clone per repository. Recycling removes the
    /// worktree and its branch.
    Worktree,
}

/// Copy-on-write checkouts per clone strategy (APFS clonefile on macOS; a plain checkout elsewhere). Unset is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyOnWrite {
    /// A full clone is a copy of a cached clone of the remote, fetched first, instead of a clone of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<bool>,
    /// A worktree gets its files and index from a cached worktree of the shared clone instead of a checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<bool>,
}

impl CopyOnWrite {
    /// `self`'s settings over `under`'s, field by field.
    pub fn over(self, under: CopyOnWrite) -> CopyOnWrite {
        CopyOnWrite { full: self.full.or(under.full), worktree: self.worktree.or(under.worktree) }
    }

    /// Whether a checkout of `strategy` is a copy.
    pub fn applies(self, strategy: CloneStrategy) -> bool {
        match strategy {
            CloneStrategy::Full => self.full,
            CloneStrategy::Worktree => self.worktree,
        }
        .unwrap_or(false)
    }

    pub fn is_unset(&self) -> bool {
        self.full.is_none() && self.worktree.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    Active,
    Stopped,
    Recycled,
    Corrupted,
    Creating,
    Failed,
    All,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionListIn {
    /// Only this machine's sessions: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Only sessions in this state, or all. Default: every session that holds its name: active, stopped, creating and failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub state: Option<StateFilter>,
    /// Only sessions of this repository, as owner/repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// Only sessions carrying every given tag. Repeat for more. Tags compare case-insensitively.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tags", alias = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

impl Validate for SessionListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionListOut {
    /// Local sessions first, oldest first, then each linked machine's. Each carries its machine, and every id names it: `local/s-1a2b` here, `box/s-1a2b` on another machine.
    pub sessions: Vec<SessionView>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct SessionList;

impl Op for SessionList {
    const SPEC: Spec = Spec {
        name: "session.list",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List coding sessions with their terminals and agent status",
        guidance: "List the sessions that hold their name by default: active, stopped, creating and failed. \
                   A creating or failed session has no terminals and carries run_id, the run to follow or to read the error from. Each carries its terminals with the agent's status: \
                   blocked (needs a person), working, done (finished a turn nobody has looked at) or idle, \
                   and the session's status is the most urgent of them. \
                   Each session carries its tags. With tags, only sessions that have every given tag are listed. \
                   The list merges every linked machine: each session names its machine, and its id starts with the machine's name (local/s-1a2b here, box/s-1a2b on another machine); give that id to the other session ops, where a bare id also means this machine. \
                   machines says how each machine answered. A machine that is offline answers from the hub's last copy of its sessions with stale true and as_of; a machine that cannot answer has an error. machine narrows the list to one machine.",
    };
    type In = SessionListIn;
    type Out = SessionListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionRef {
    /// The session's id, or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
}

impl Validate for SessionRef {}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionShowIn {
    /// The session's id, or an active or stopped session's name or slug. Without it: the caller's own session, else the one at cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub session: Option<String>,
    /// A folder on the daemon's machine, for a caller outside any session: the session whose checkout holds it. ktrl fills it with its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cwd: Option<String>,
}

impl Validate for SessionShowIn {}

pub struct SessionShow;

impl Op for SessionShow {
    const SPEC: Spec = Spec {
        name: "session.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read one coding session with its terminals and agent status",
        guidance: "Answer with the session as session.list shows it. Without session, read the caller's own session (the one its KTRLR_SESSION names), else the session whose checkout holds cwd, a folder on this machine; ktrl fills cwd with its working directory. With neither, or no session there, answer invalid.",
    };
    type In = SessionShowIn;
    type Out = SessionView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionUpdateIn {
    /// The session's id.
    #[arg(index = 1)]
    pub id: String,
    /// The new name. Unique among active and stopped sessions by its slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub name: Option<String>,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority. Keys merge into the session's props and a null value removes a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
    /// A tag to add. Repeat for more. A tag the session already carries is kept as it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "add-tag", value_name = "TAG")]
    pub add_tags: Vec<String>,
    /// A tag to remove, after the adds. Repeat for more. A tag the session does not carry is ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "remove-tag", value_name = "TAG")]
    pub remove_tags: Vec<String>,
    /// A new git remote for a session whose create failed, so `run.retry` clones that one instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remote: Option<String>,
}

impl Validate for SessionUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.name.is_none() && self.props.is_none() && self.add_tags.is_empty() && self.remove_tags.is_empty() && self.remote.is_none() {
            return Err(invalid("give name, props, add_tags, remove_tags or remote to change"));
        }
        if self.remote.as_deref().is_some_and(|r| r.trim().is_empty()) {
            return Err(invalid("remote is empty"));
        }
        sessions::tags::check(&self.add_tags).map_err(|e| invalid(e.to_string()))?;
        if let Some(name) = &self.name {
            sessions::name::validate(name).map_err(invalid)?;
        }
        Ok(())
    }
}

pub struct SessionUpdate;

impl Op for SessionUpdate {
    const SPEC: Spec = Spec {
        name: "session.update",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Rename a coding session or chat, or change its props or tags",
        guidance: "Rename the session when name is given. Merge props into the session's own, key by key: a null value removes the key and other keys stay. \
                   Add the tags in add_tags, then remove the tags in remove_tags: tags compare case-insensitively, a tag already there keeps its spelling, and a tag that is not there is ignored. \
                   remote changes the git remote of a session whose create failed (state failed, a clone the daemon makes), so a typo needs no delete and create again: \
                   the failed attempt's checkout is removed, the session gets a checkout path for the new repository, and run.retry on its run clones the new remote. \
                   Any other session answers conflict for remote, and a session on a folder of its own or a chat answers invalid. \
                   Answer with the session as session.show shows it.",
    };
    type In = SessionUpdateIn;
    type Out = SessionView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionForceRef {
    /// The session's id, or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Go on although the checkout has uncommitted or unpushed work, which is lost.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub force: bool,
}

impl Validate for SessionForceRef {}

pub struct SessionRecycle;

impl Op for SessionRecycle {
    const SPEC: Spec = Spec {
        name: "session.recycle",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "End a coding session and keep its clone for the next one",
        guidance: "Works on an active or stopped session; a creating or failed one fails with kind conflict. \
                   A checkout the daemon made is checked first for uncommitted files (untracked ones too) and commits no remote has: \
                   with any, and no force, the call fails with kind conflict and error data.detail carries the risk as session.risk answers it. \
                   Then the work runs as a run (kind session.recycle, linked to the session, steps Stop terminals and Reset clone or Remove worktree) and the call answers when it ends: \
                   end the session's terminals and mark it recycled, which frees its name. If the run fails the call fails with its error and the run stays to read. \
                   A clone the daemon made is reset to the remote's default branch (fetch, checkout -f, reset --hard, clean -fd), \
                   which drops uncommitted and unpushed work, and the next session of that repository reuses it. \
                   A worktree session is not kept: its worktree and its branch are removed, unpushed commits included. \
                   A folder given by path is never checked or reset. A clone that fails the git check is marked corrupted and is not recycled.",
    };
    type In = SessionForceRef;
    type Out = SessionView;
}

/// Whether an opened terminal is the session's agent or a shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum OpenRole {
    Agent,
    Shell,
}

/// A terminal's first size, in cells.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct OpenSize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionOpenIn {
    /// The session's id, or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// What to open: `agent`, `shell` (a new shell), or the name of one of the session's launch terminals.
    /// With argv it is only the new terminal's name.
    #[arg(index = 2)]
    pub terminal: String,
    /// Run this command and its arguments instead of the agent or the shell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long)]
    pub argv: Vec<String>,
    /// The terminal's role. Default: shell when argv is given, else what terminal implies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub role: Option<OpenRole>,
    /// With argv and role agent: the agent's own command line that argv runs (`claude --model opus`, without the
    /// shell around it). Its conversation view runs that agent, not the session's. Without it, the terminal's name
    /// names the program. With terminal `agent` and no argv: the agent to start instead of the session's own,
    /// as a profile's name or a command line (`codex`, to resume one of its conversations); another agent than the
    /// session's always opens as an extra agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// With terminal `agent`: the agent conversation id to continue, as a reopened agent tab does or as
    /// `conversation.history` lists one, in the terminal or the conversation view as `agents.open_in` sets for the
    /// program. The agent resumes it when its transcript exists and no running agent of the session holds it; otherwise
    /// the agent starts a new one. A claude or pi conversation that ran in another checkout is copied to this session's
    /// folder first and goes on from there; the other checkout keeps its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub resume: Option<String>,
    /// The `ktrlr.tab` label to give the terminal, which decides the app tab that adopts it. Default: `<session id>:<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub tab: Option<String>,
    /// The terminal's first size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub size: Option<OpenSize>,
}

impl Validate for SessionOpenIn {
    fn validate(&self) -> Result<(), RpcError> {
        if !valid_terminal_name(&self.terminal) {
            return Err(invalid(format!("terminal {:?}: use agent, shell or a name of letters, digits, - and _, up to 40", self.terminal)));
        }
        if self.argv.first().is_some_and(|a| a.is_empty()) {
            return Err(invalid("argv starts with a program"));
        }
        if self.tab.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(invalid("tab cannot be empty"));
        }
        if let Some(id) = &self.resume {
            if id.trim().is_empty() {
                return Err(invalid("resume cannot be empty"));
            }
            if self.terminal != "agent" || !self.argv.is_empty() {
                return Err(invalid("resume continues the session's agent: give it with terminal agent and no argv"));
            }
        }
        Ok(())
    }
}

/// What `session.open` started, and the session as it is now: a terminal, or an agent in the conversation view.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionOpenOut {
    pub session: SessionView,
    /// The started terminal's core address, qualified by its machine as the session's terminals are (`address` in the view).
    /// None when the agent opened in the conversation view (`conversation`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// The conversation the agent opened in, when `agents.open_in` puts its program in the conversation view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<OpenedConversation>,
    /// The name of the agent that started, as every op that addresses an agent takes it in `agent`. Absent when the call started a shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// An agent `session.open` started in the conversation view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OpenedConversation {
    /// The agent's name, as `conversation.show` and `conversation.switch` take it in `terminal`: the same as `agent` in the answer.
    pub terminal: String,
}

pub struct SessionOpen;

impl Op for SessionOpen {
    const SPEC: Spec = Spec {
        name: "session.open",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Start one terminal in a coding session",
        guidance: "Start one terminal in the session's checkout, with the session's labels and environment, and mark a stopped session active. \
                   terminal agent starts an agent with no prompt, in the view agents.open_in sets for its program: the program agent names, else the one the agent active last runs (claude for a session with none). \
                   In the conversation view it gets no terminal, and the answer names its conversation instead. \
                   An agent of that program that does not run comes back under its name and resumes its own conversation when its transcript exists: the newest one, or the one that holds the conversation resume names. \
                   Otherwise a new agent starts, named for its program (claude, then claude-2 and so on), on a new conversation, or on the one resume names. \
                   An agent of that program that runs is never reused. A chat's agent runs the workspace's command for its program, so a chat can hold several agents. \
                   terminal shell starts a new shell, named shell, then shell-2, shell-3 and so on: unique among the session's terminals. \
                   Any other terminal is the name of one of the session's launch terminals. \
                   With argv the terminal runs that command instead, still in the checkout with the session's labels and environment, and terminal only names it (made unique the same way); role defaults to shell then. \
                   tab sets the ktrlr.tab label the app adopts the terminal by, for a terminal that joins an existing tab; size sets its first size in cells. \
                   The call answers when the terminal has started, with the session as session.show gives it and the terminal's core address. \
                   Works on an active or stopped session; any other state fails with kind conflict, and so does a stopped session whose checkout folder is gone. \
                   session.start starts every launch terminal at once instead.",
    };
    type In = SessionOpenIn;
    type Out = SessionOpenOut;
}

pub struct SessionStop;

impl Op for SessionStop {
    const SPEC: Spec = Spec {
        name: "session.stop",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop a coding session's terminals and keep its checkout",
        guidance: "End the terminals of an active session (the agent and the shells) and mark it stopped. \
                   The checkout and the record stay and the session keeps its name; session.start runs it again. \
                   A session that is not active, a creating or failed one included, fails with kind conflict.",
    };
    type In = SessionRef;
    type Out = SessionView;
}

/// How `session.switch` carries the conversation over to the other agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SwitchHow {
    /// Rewrite the conversation into the other agent's own transcript and resume it there.
    Transcript,
    /// Start the other agent as a new conversation whose first message is a summary of the old one. Works for every
    /// agent with a conversation view, the ACP ones included.
    Handoff,
}

/// Who wrote the summary a handoff sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SwitchSummary {
    /// The agent that was left, asked once for a summary.
    Agent,
    /// The daemon's own digest of the conversation: the person's asks, the files touched and the last turns.
    Digest,
}

/// What `session.switch` did: the session as `session.show` gives it, and how the conversation moved.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionSwitched {
    #[serde(flatten)]
    pub session: SessionView,
    /// How the conversation moved: the mode asked for, or the one the daemon chose, or `handoff` after a fallback.
    pub how: SwitchHow,
    /// For a handoff, who wrote the summary the new agent got as its first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SwitchSummary>,
    /// Why the daemon did less than it set out to: a transcript it could not write (the switch became a handoff), a summary that failed (the digest went instead), or a handoff message the new agent did not take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionSwitchIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent to switch to, as a profile's name or a command line (`pi`, `claude --model opus`): claude, codex, pi, or an ACP agent (gemini, copilot, opencode).
    #[arg(long)]
    pub to: String,
    /// How the conversation moves: `transcript` or `handoff`. The default is `transcript` when both agents keep their conversation in a file (claude, codex, pi) and `handoff` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub how: Option<SwitchHow>,
    /// Switch although the agent is working: its turn is cut off.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub force: bool,
    /// The agent to move, by its name in the session.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

impl Validate for SessionSwitchIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.to.trim().is_empty() {
            return Err(invalid("to names the agent to switch to"));
        }
        named_agent(self.agent.as_deref(), None)?;
        Ok(())
    }
}

pub struct SessionSwitch;

impl Op for SessionSwitch {
    const SPEC: Spec = Spec {
        name: "session.switch",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Move one agent of a session or chat to another agent, with its conversation",
        guidance: "Move one agent of the session to another agent and stop the old one, in the same place and view (terminal or conversation), on the session's machine. The target is a new agent, named for its program, that takes the old one's place among the session's agents; the old agent is closed. \
                   how transcript reads the agent's conversation from its own transcript, writes it as the target agent's own transcript under a new conversation id, and starts the target resumed on that id. \
                   The old transcript file stays where it is, untouched. Text, tool calls and their results carry over, with each tool's name and arguments mapped to the target's. Thinking, notices, harness events, images and a subagent's own steps do not. \
                   how handoff starts the target as a new conversation, in the same slot, whose first message is a summary of the old one: what was asked, what was done, the files touched, decisions, open questions and next steps, with the path of the old transcript. \
                   The old agent writes the summary when it can (claude, codex and pi, in a one-shot run of about 40 seconds at most that leaves its transcript alone); otherwise the daemon builds a digest of the asks, the files touched and the last turns, and `summary` says which. \
                   The default how is transcript when both agents keep their conversation in a file (claude, codex, pi) and handoff otherwise, so an ACP agent (gemini, copilot, opencode) on either end gets a handoff. An ACP source needs its conversation view open, since only its process holds the history. \
                   how transcript to an agent that has no transcript writer, or from one that has no readable transcript, fails with kind invalid. A transcript the daemon cannot write falls back to a handoff, and `fallback` says why. \
                   The target starts on its own default mode, model and effort. \
                   A session that is not active and one with no conversation yet fail. A working agent fails with kind conflict unless force. \
                   Answers the session as session.show gives it, with how (the mode used), summary (handoff only) and fallback (only when the daemon did less than asked).",
    };
    type In = SessionSwitchIn;
    type Out = SessionSwitched;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionEndIn {
    /// Seconds to wait before the session ends, so the agent can finish its reply first. Defaults to 10.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_s: Option<u32>,
}

impl Validate for SessionEndIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionEndOut {
    pub session: String,
    /// The delay the end waits, in seconds.
    pub delay_s: u32,
    /// When the session ends, in milliseconds since the Unix epoch.
    pub ends_at: i64,
}

pub struct SessionEnd;

impl Op for SessionEnd {
    const SPEC: Spec = Spec {
        name: "session.end",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "End the calling agent's own session",
        guidance: "End the session the caller runs in, after delay_s seconds (default 10): its terminals end and it becomes stopped, as session.stop does. \
                   For a chat that is the chat ending. A scheduled chat uses it to finish when its work is done. \
                   The caller is the session whose KTRLR_SESSION and KTRLR_TOKEN the connection sent in hello. \
                   The call answers at once with when the session ends. \
                   Fails with kind invalid when there is no caller, the token is missing or wrong, or the session is gone; and with kind conflict when the session is not active. \
                   It always acts on the daemon the caller is connected to and is never forwarded to another machine.",
    };
    type In = SessionEndIn;
    type Out = SessionEndOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionReviveIn {
    /// The calling agent's terminal, as core names it (`HC_TERMINAL_ID`, which ktrl fills in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The calling agent's name in the session (`KTRLR_AGENT`, which ktrl fills in). It names the agent terminal when terminal is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

impl Validate for SessionReviveIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.terminal.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(invalid("terminal is empty"));
        }
        named_agent(self.agent.as_deref(), None)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionReviveOut {
    pub session: String,
    /// The agent terminal's name in the session (`claude`, `claude-2`).
    pub terminal: String,
    /// What the terminal runs to bring its agent back: a shell and the agent's line.
    pub argv: Vec<String>,
    /// The conversation the agent continues or starts; None for an agent that names its own and has not yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
}

pub struct SessionRevive;

impl Op for SessionRevive {
    const SPEC: Spec = Spec {
        name: "session.revive",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Bring back the calling agent terminal's agent after herdr-core lost it (experimental)",
        guidance: "Answers the argv that runs the agent of the calling agent terminal again, on the conversation its place holds now, as session.start would start it. \
                   herdr-core calls it, through `ktrl hook agent-revive`, when it brings back an agent terminal it lost (its holder died, the core stopped, the computer restarted); it is rarely called by hand. \
                   The caller is the session whose KTRLR_SESSION the connection sent in hello, and terminal is one of its agent terminals. \
                   Fails with kind invalid without a caller, with kind conflict when the session is not active (a stopped session stays stopped) or its agent runs in the conversation view, \
                   and with kind not_found when the terminal is not one of the caller's agent terminals. \
                   It always acts on the daemon the caller is connected to and is never forwarded to another machine.",
    };
    type In = SessionReviveIn;
    type Out = SessionReviveOut;
}

pub struct SessionStart;

impl Op for SessionStart {
    const SPEC: Spec = Spec {
        name: "session.start",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Start a stopped coding session again",
        guidance: "Start the agents and the shells a stopped session was created with, in the same checkout and with the same labels and environment, and mark it active. \
                   Every agent that ran at the stop starts without a prompt, in the view it was stopped in, and continues its own conversation when it can (claude and claude-2 each resume theirs). \
                   An agent that was closed before the stop stays closed; open its program again with session.open to resume it. \
                   A stopped chat starts its agents the same way; a chat whose last agent closed starts that agent. \
                   A session that is not stopped fails with kind conflict, \
                   and so does one whose checkout folder is gone: delete it then.",
    };
    type In = SessionRef;
    type Out = SessionView;
}

/// The risk of losing work in a session's checkout.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionRiskOut {
    pub session: String,
    /// The daemon made the checkout, so recycle and delete act on it. When false the folder is the person's, nothing touches it, and the risk is only information.
    pub owned: bool,
    #[serde(flatten)]
    pub risk: Risk,
    /// Why nothing can be at risk, when the session has no checkout (a chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct SessionRisk;

impl Op for SessionRisk {
    const SPEC: Spec = Spec {
        name: "session.risk",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the work a session's checkout would lose on recycle or delete",
        guidance: "Answer with the checked-out branch, dirty (git status --porcelain lines, untracked files included) and unpushed (commits no remote has: \
                   on HEAD, on any other local branch as `<hash> (<branch>) <subject>`, and stash entries; a worktree counts only HEAD and the branch its removal deletes). \
                   other_refs names the branches, and refs/stash, that hold the commits outside HEAD. \
                   Both lists empty means nothing is at risk. A folder that is not a git checkout has no risk. owned false marks a folder the daemon never resets or deletes. \
                   A chat has no checkout: it answers empty lists, owned false and a reason, so a delete can ask the same way for every kind.",
    };
    type In = SessionRef;
    type Out = SessionRiskOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionDeleteOut {
    pub id: String,
    /// A checkout folder was removed. False for a folder the daemon never made, and for a worktree already gone.
    pub removed: bool,
}

pub struct SessionDelete;

impl Op for SessionDelete {
    const SPEC: Spec = Spec {
        name: "session.delete",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete a coding session and the checkout the daemon made for it",
        guidance: "Works on a session in any state except creating (cancel its run first, or wait for it): a failed session is deleted with its partial checkout. \
                   A checkout the daemon made is checked first as session.recycle does: \
                   with uncommitted or unpushed work and no force the call fails with kind conflict and the risk in error data.detail. \
                   Then end the terminals, remove the clone's folder (or the worktree and its branch), forget the record and free the name. \
                   A folder given by path is never touched, only forgotten. Answer with the id and whether a folder was removed.",
    };
    type In = SessionForceRef;
    type Out = SessionDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionReadIn {
    /// The session's id, or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The terminal's name in the session. Default: its agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The agent to read, by its name in the session (`claude`, `pi-2`): one of its agents that is not closed. Absent with no terminal:
    /// the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    /// Given with terminal, they must be the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Lines of history above the screen. Default: 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub lines: Option<usize>,
}

impl Validate for SessionReadIn {
    fn validate(&self) -> Result<(), RpcError> {
        named_agent(self.agent.as_deref(), self.terminal.as_deref()).map(drop)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionReadOut {
    pub session: String,
    pub terminal: String,
    pub address: String,
    pub text: String,
    pub complete: bool,
    /// For an agent, its input box as this screen shows it; None for a shell or a screen with no box. Dim text (Claude Code's prompt suggestion, Codex's placeholder) is not input; `certain` is false only when the core could not give a styled read.
    #[serde(default)]
    pub input: Option<sessions::input::InputBox>,
}

pub struct SessionRead;

impl Op for SessionRead {
    const SPEC: Spec = Spec {
        name: "session.read",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read what a session's agent or terminal shows",
        guidance: "Answer with the screen and recent history of the session's agent, or of the named terminal, as text. \
                   For an agent, input is what its input box holds on this screen: certain only when empty, because a dim prompt suggestion or placeholder reads like typed text. \
                   An agent in the conversation view has no screen: the text is its conversation's last lines ('> ' the person's messages, '* ' tool calls, the answers as written), \
                   ending with its status in brackets, and the address is conversation/<session>/<agent>.",
    };
    type In = SessionReadIn;
    type Out = SessionReadOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionSendIn {
    /// The session's id, or an active or stopped session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The text to type, as one argument: quote it. Enter is pressed after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 2)]
    pub text: Option<String>,
    /// A key to press instead of text, in herdr-core's names: enter, esc, ctrl+c, ... Repeat for more, in order.
    #[serde(rename = "key", default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "key")]
    pub keys: Vec<String>,
    /// The terminal's name in the session. Default: its agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The agent to send to, by its name in the session (`claude`, `pi-2`): one of its agents that is not closed. Absent with no terminal:
    /// the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    /// Given with terminal, they must be the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    #[serde(flatten)]
    #[command(flatten)]
    pub options: SendText,
}

impl Validate for SessionSendIn {
    fn validate(&self) -> Result<(), RpcError> {
        match (&self.text, self.keys.is_empty()) {
            (Some(_), false) => return Err(invalid("give text or key, not both")),
            (None, true) => return Err(invalid("give text, or key to press")),
            _ => {}
        }
        if !self.keys.is_empty() && (self.options.wait || self.options.only_if.is_some() || self.options.force) {
            return Err(invalid("if, force and wait apply to text only"));
        }
        named_agent(self.agent.as_deref(), self.terminal.as_deref())?;
        self.options.check()
    }
}

pub struct SessionSend;

impl Op for SessionSend {
    const SPEC: Spec = Spec {
        name: "session.send",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Send a session's agent a message, or press keys in it",
        guidance: "Type text into the session's agent (or the named terminal) and press enter, or press keys. \
                   An agent that is blocked gets no text unless force is set: it is waiting on a person. \
                   With wait the answer comes when the agent finishes the turn, so an orchestrator can send, wait, then session.read. \
                   In the conversation view the agent gets the text as a message (an answer does not mean that it read it), and esc or ctrl+c interrupts it.",
    };
    type In = SessionSendIn;
    type Out = SentOut;
}

/// The agent statuses `session.wait` can wait for, and `ready` for idle or done.
pub const WAIT_STATUSES: [&str; 5] = ["blocked", "working", "done", "idle", "ready"];
/// Seconds `session.wait` waits when it gives no timeout.
pub const DEFAULT_WAIT_TIMEOUT: f64 = ktrlr_proto::SESSION_WAIT_DEFAULT_S;
/// The most sessions one `session.wait` watches.
pub const MAX_WAIT_SESSIONS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionWaitIn {
    /// The sessions to watch: ids, or active or stopped sessions' names or slugs. Ids of another machine start with its name (box/s-1a2b).
    #[arg(index = 1, required = true, num_args = 1..)]
    pub sessions: Vec<String>,
    /// Answer once a session's status is one of these: blocked, working, done, idle, or ready (idle or done). Repeat for more. Default: any change of status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "until", value_name = "STATUS", value_delimiter = ',')]
    pub until: Vec<String>,
    /// Seconds to wait. Default: 300. 0 checks once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub timeout: Option<f64>,
}

impl Validate for SessionWaitIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.sessions.is_empty() {
            return Err(invalid("give at least one session"));
        }
        if self.sessions.len() > MAX_WAIT_SESSIONS {
            return Err(invalid(format!("wait on at most {MAX_WAIT_SESSIONS} sessions")));
        }
        if let Some(bad) = self.until.iter().find(|s| !WAIT_STATUSES.contains(&s.as_str())) {
            return Err(invalid(format!("until {bad:?} is not one of {}", WAIT_STATUSES.join(", "))));
        }
        if self.timeout.is_some_and(|t| !(0.0..=86_400.0).contains(&t)) {
            return Err(invalid("timeout is between 0 and 86400 seconds"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWaitOut {
    /// The ids of the sessions that met the condition. A session that stopped, was recycled or was deleted while watched is here too.
    pub matched: Vec<String>,
    /// Each watched session as it is now, in the order asked. A deleted session is missing.
    pub sessions: Vec<SessionView>,
    /// True when the timeout passed with nothing matched.
    pub timed_out: bool,
    /// Machines of watched sessions whose link went down during the wait: their sessions' views are the hub's last copy, so the wait answers at once.
    #[serde(default)]
    pub offline: Vec<String>,
}

pub struct SessionWait;

impl Op for SessionWait {
    const SPEC: Spec = Spec {
        name: "session.wait",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Wait until sessions' agents reach a status, with a timeout",
        guidance: "Block until one of the sessions has an agent status in until (blocked, working, done, idle, or ready for idle or done), \
                   or, without until, until any of their statuses changes from what it was at the call. \
                   A session that already matches answers at once. A session that is not active or creating (stopped, recycled, deleted) counts as matched, since it will not change. \
                   The sessions may be on different machines. The answer lists the matched ids and every session's current view; \
                   timed_out is true when timeout seconds (default 300) passed first. When the link to a machine of a watched session goes down, the wait answers at once with that machine in offline. Use it instead of polling session.list.",
    };
    type In = SessionWaitIn;
    type Out = SessionWaitOut;
}

/// The states `session.prune` takes: none of them holds a running agent or work a person left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PruneState {
    Recycled,
    Failed,
    Corrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct SessionPruneIn {
    /// The states to remove: recycled, failed, corrupted. Repeat for more. Default: recycled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "state", value_enum)]
    pub state: Vec<PruneState>,
    /// Only sessions not updated for this long: 90s, 30m, 12h or 7d. Default: 7d.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub older_than: Option<String>,
    /// Answer what would go, and remove nothing.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub dry_run: bool,
    /// The machine whose sessions to prune. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = crate::core::machines::LOCAL)]
    pub machine: String,
}

impl Validate for SessionPruneIn {
    fn validate(&self) -> Result<(), RpcError> {
        crate::core::tasks::parse_age(self.older_than.as_deref().unwrap_or(crate::core::tasks::DEFAULT_PRUNE_AGE)).map(drop)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PruneSkip {
    pub id: String,
    /// Why it stayed: the error session.delete gave.
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionPruneOut {
    /// The removed sessions. With dry_run, the ones that would go.
    pub deleted: Vec<String>,
    /// Sessions that qualified but stayed, such as a checkout with work at risk.
    pub skipped: Vec<PruneSkip>,
    pub dry_run: bool,
}

pub struct SessionPrune;

impl Op for SessionPrune {
    const SPEC: Spec = Spec {
        name: "session.prune",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Delete recycled (or failed, corrupted) sessions not updated for a while",
        guidance: "session.delete every session in one of state (recycled by default; failed and corrupted on request) that was not updated for older_than (default 7d), \
                   with the checkout the daemon made. Active and stopped sessions are never pruned. A session whose checkout has work at risk stays and is listed in skipped. \
                   dry_run answers the list and deletes nothing.",
    };
    type In = SessionPruneIn;
    type Out = SessionPruneOut;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    fn from<T: DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).expect("test input deserializes")
    }

    fn spec(value: Value) -> Result<(), RpcError> {
        from::<SessionSpec>(value).validate()
    }

    #[test]
    fn terminal_names_take_letters_digits_dash_and_underscore() {
        for name in ["shell", "dev-server", "log_tail", "a1"] {
            assert!(valid_terminal_name(name), "{name}");
        }
        for name in ["", "a b", "a/b", &"x".repeat(41)] {
            assert!(!valid_terminal_name(name), "{name}");
        }
    }

    #[test]
    fn item_ids_are_bare_or_name_their_machine() {
        for id in ["i-1a2b3c4d", "i-abc", "i-123", "box/i-1a2b3c4d"] {
            assert!(check_item_id(id).is_ok(), "{id}");
        }
        for id in ["", "i-", "i-ABC", "i-1a-2b", "x-1a2b", "/i-1a2b", "box/", "box/i-", "a/b/i-1a2b"] {
            assert!(check_item_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn a_branch_must_be_one_git_argument() {
        for branch in ["main", "feat/login", "v1.2-fix"] {
            assert!(check_branch_name(branch).is_ok(), "{branch}");
        }
        for branch in ["", "-x", "/x", "x/", "x.", "a..b", "a b", "a\u{7}b", "a~b", "a:b", "a[b"] {
            assert!(check_branch_name(branch).is_err(), "{branch:?}");
        }
    }

    #[test]
    fn a_session_takes_remote_or_path() {
        assert!(spec(json!({"name": "fix", "remote": "git@example.com:o/r.git"})).is_ok());
        assert!(spec(json!({"name": "fix", "path": "/code/r"})).is_ok());
        assert!(spec(json!({"name": "fix"})).is_err());
        assert!(spec(json!({"name": "fix", "remote": "r", "path": "/code/r"})).is_err());
        assert!(spec(json!({"name": "fix", "remote": "  "})).is_err());
        assert!(spec(json!({"name": "fix", "path": "  "})).is_err());
    }

    #[test]
    fn clone_and_branch_apply_to_a_remote() {
        assert!(spec(json!({"name": "fix", "remote": "r", "clone": "worktree", "branch": "feat/x"})).is_ok());
        assert!(spec(json!({"name": "fix", "path": "/code/r", "clone": "worktree"})).is_err());
        assert!(spec(json!({"name": "fix", "path": "/code/r", "branch": "feat/x"})).is_err());
        assert!(spec(json!({"name": "fix", "remote": "r", "branch": "-x"})).is_err());
    }

    #[test]
    fn a_session_checks_its_agent_terminals_and_item() {
        let ok = |extra: Value| {
            let mut v = json!({"name": "fix", "path": "/code/r"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            spec(v)
        };
        assert!(ok(json!({"agent": "claude", "prompt": "go"})).is_ok());
        assert!(ok(json!({"no_agent": true})).is_ok());
        assert!(ok(json!({"no_agent": true, "agent": "claude"})).is_err());
        assert!(ok(json!({"no_agent": true, "prompt": "go"})).is_err());
        assert!(ok(json!({"agent": " "})).is_err());
        assert!(ok(json!({"terminal": ["shell", "logs"]})).is_ok());
        assert!(ok(json!({"terminal": ["a b"]})).is_err());
        assert!(ok(json!({"terminal": ["shell", "shell"]})).is_err());
        assert!(ok(json!({"source_item": "box/i-1a2b"})).is_ok());
        assert!(ok(json!({"source_item": "nope"})).is_err());
    }

    #[test]
    fn a_chat_takes_its_folder_from_its_workspace_and_may_name_its_agent() {
        let chat = |extra: Value| {
            let mut v = json!({"name": "ask", "workspace": "box/workspace/homelab"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            spec(v)
        };
        assert!(chat(json!({})).is_ok());
        assert!(chat(json!({"prompt": "hi", "tags": ["x"]})).is_ok());
        assert!(chat(json!({"machine": "box"})).is_ok());
        assert!(chat(json!({"agent": "pi"})).is_ok());
        assert!(chat(json!({"machine": "local"})).is_err());
        for clash in [json!({"remote": "r"}), json!({"path": "/p"}), json!({"clone": "full"}), json!({"branch": "b"}), json!({"no_agent": true}), json!({"terminal": ["t"]})] {
            assert!(chat(clash.clone()).is_err(), "{clash}");
        }
        assert!(spec(json!({"name": "ask", "workspace": "homelab"})).is_err());
    }

    #[test]
    fn a_single_create_checks_its_one_session() {
        assert!(from::<SessionCreateIn>(json!({"name": "fix", "path": "/code/r"})).validate().is_ok());
        assert!(from::<SessionCreateIn>(json!({"name": "fix"})).validate().is_err());
        assert!(from::<SessionCreateIn>(json!({"path": "/code/r"})).validate().is_err());
    }

    #[test]
    fn a_list_create_keeps_every_field_in_its_entries() {
        let entry = json!({"name": "fix", "path": "/code/r"});
        assert!(from::<SessionCreateIn>(json!({"sessions": [entry.clone()], "wait": true})).validate().is_ok());
        assert!(from::<SessionCreateIn>(json!({"sessions": []})).validate().is_err());
        let both = from::<SessionCreateIn>(json!({"sessions": [entry], "name": "x", "tags": ["t"], "no_agent": true}));
        assert_eq!(both.single_fields_given(), vec!["name", "no_agent", "tags"]);
        let err = both.validate().unwrap_err();
        assert!(err.message.contains("name, no_agent, tags"), "{}", err.message);
        let all = from::<SessionCreateIn>(json!({
            "name": "n", "machine": "m", "remote": "r", "path": "p", "clone": "full", "branch": "b", "workspace": "w",
            "agent": "a", "no_agent": true, "prompt": "p", "terminal": ["t"], "props": {}, "tags": ["t"], "source_item": "i-1",
        }));
        assert_eq!(all.single_fields_given().len(), 14);
    }

    #[test]
    fn list_entries_are_checked_together() {
        let good: SessionSpec = from(json!({"name": "a", "path": "/p"}));
        let bad: SessionSpec = from(json!({"name": "b"}));
        assert!(validate_entries(&[good.clone(), good.clone()]).is_ok());
        let err = validate_entries(&[good, bad.clone(), bad]).unwrap_err();
        assert!(err.message.starts_with("2 of 3 sessions"), "{}", err.message);
    }

    #[test]
    fn open_checks_its_terminal_and_resume() {
        let open = |v: Value| from::<SessionOpenIn>(v).validate();
        assert!(open(json!({"session": "s", "terminal": "agent"})).is_ok());
        assert!(open(json!({"session": "s", "terminal": "a b"})).is_err());
        assert!(open(json!({"session": "s", "terminal": "t", "argv": [""]})).is_err());
        assert!(open(json!({"session": "s", "terminal": "t", "tab": " "})).is_err());
        assert!(open(json!({"session": "s", "terminal": "agent", "resume": "c-1"})).is_ok());
        assert!(open(json!({"session": "s", "terminal": "agent", "resume": " "})).is_err());
        assert!(open(json!({"session": "s", "terminal": "shell", "resume": "c-1"})).is_err());
        assert!(open(json!({"session": "s", "terminal": "agent", "argv": ["claude"], "resume": "c-1"})).is_err());
    }

    #[test]
    fn switch_names_an_agent() {
        assert!(from::<SessionSwitchIn>(json!({"session": "s", "to": "pi"})).validate().is_ok());
        assert!(from::<SessionSwitchIn>(json!({"session": "s", "to": " "})).validate().is_err());
    }

    #[test]
    fn send_takes_text_or_keys_and_text_options_only_with_text() {
        let send = |v: Value| from::<SessionSendIn>(v).validate();
        assert!(send(json!({"session": "s", "text": "hi", "wait": true})).is_ok());
        assert!(send(json!({"session": "s", "key": ["esc"]})).is_ok());
        assert!(send(json!({"session": "s"})).is_err());
        assert!(send(json!({"session": "s", "text": "hi", "key": ["esc"]})).is_err());
        for option in [json!({"wait": true}), json!({"if": "idle"}), json!({"force": true})] {
            let mut v = json!({"session": "s", "key": ["esc"]});
            v.as_object_mut().unwrap().extend(option.as_object().unwrap().clone());
            assert!(send(v).is_err(), "{option}");
        }
    }

    #[test]
    fn wait_checks_its_sessions_statuses_and_timeout() {
        let wait = |sessions: usize, until: &[&str], timeout: Option<f64>| {
            let sessions: Vec<String> = (0..sessions).map(|i| format!("s-{i}")).collect();
            SessionWaitIn { sessions, until: until.iter().map(|s| s.to_string()).collect(), timeout }.validate()
        };
        assert!(wait(1, &[], None).is_ok());
        assert!(wait(MAX_WAIT_SESSIONS, &["ready", "blocked"], Some(0.0)).is_ok());
        assert!(wait(1, &[], Some(86_400.0)).is_ok());
        assert!(wait(0, &[], None).is_err());
        assert!(wait(MAX_WAIT_SESSIONS + 1, &[], None).is_err());
        assert!(wait(1, &["asleep"], None).is_err());
        assert!(wait(1, &[], Some(-1.0)).is_err());
        assert!(wait(1, &[], Some(86_401.0)).is_err());
    }

    #[test]
    fn prune_checks_its_age() {
        assert!(from::<SessionPruneIn>(json!({})).validate().is_ok());
        assert!(from::<SessionPruneIn>(json!({"older_than": "12h"})).validate().is_ok());
        assert!(from::<SessionPruneIn>(json!({"older_than": "soon"})).validate().is_err());
    }
}
