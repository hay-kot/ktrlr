//! Coding sessions as the sidebar tree shows them: machine > repo > session >
//! terminal. Only the ktrl daemon's sessions (`DaemonSessions`): the terminals
//! of every other space are listed under Terminals (`spaces()[i].session`).

pub mod calls;
pub mod filter;
pub mod notify;
pub mod pending;
pub mod switch;
pub mod tree;

use crate::model::{Model, priority};
use std::collections::HashMap;

/// One session: a checkout on one machine plus its terminals.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    /// None: this computer.
    pub machine: Option<String>,
    /// The repo the checkout belongs to (worktrees share their repo's); None outside git.
    pub repo: Option<Repo>,
    pub name: String,
    pub branch: Option<String>,
    /// The shown session.
    pub active: bool,
    /// Its mark color: a theme token (`ansi6`) or `#rrggbb`.
    pub color: Option<String>,
    /// The session's tags, in the order the daemon keeps them.
    pub tags: Vec<String>,
    /// The daemon ended its terminals (`session.stop`); the checkout and the row stay.
    pub stopped: bool,
    /// What the window says about it in the branch's place: a call running or failed.
    pub note: Option<Note>,
    /// The machine's link is down: the row comes from the hub's last copy.
    pub offline: Option<Offline>,
    pub terminals: Vec<SessionTerminal>,
    /// An agent chat in a workspace folder, not a checkout (`kind` is `chat`).
    pub chat: bool,
    /// A chat's workspace, as `workspace.list` has the id (`box/workspace/homelab`).
    pub workspace: Option<String>,
    /// When the daemon last changed the session, in Unix seconds. None when the row has no readable stamp.
    pub updated_at: Option<i64>,
    /// When the session was created, in Unix seconds. None when the row has no readable stamp.
    pub created_at: Option<i64>,
    /// A schedule started this chat (`ktrlr.schedule` prop).
    pub scheduled: bool,
}

impl Session {
    /// Whether the Sessions tree lists it. A chat shows in Pinned or the Chats tree, never here.
    pub fn in_sessions_tree(&self) -> bool {
        !self.chat
    }
}

/// An agent workspace, the Chats tree's second level: its chats hang under it, and an empty one still shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workspace {
    /// `<machine>/workspace/<key>`, as `workspace.list` has it.
    pub id: String,
    /// None: this computer.
    pub machine: Option<String>,
    pub name: String,
    /// The machine's link is down: the row comes from the hub's last copy.
    pub offline: Option<Offline>,
    /// Its tags. On a Code page they count for its chats too.
    pub tags: Vec<String>,
}

impl Workspace {
    /// Rows `workspace.list` and the workspaces topic send. A row that names no machine is dropped, not taken as local.
    pub fn from_items<'a>(items: impl IntoIterator<Item = &'a serde_json::Value>) -> Vec<Workspace> {
        items
            .into_iter()
            .filter_map(|item| {
                let id = item["id"].as_str().filter(|i| !i.is_empty())?.to_owned();
                let machine = match item["machine"].as_str().filter(|m| !m.is_empty())? {
                    "local" => None,
                    other => Some(other.to_owned()),
                };
                let name = item["name"].as_str().filter(|n| !n.is_empty()).or(item["key"].as_str()).unwrap_or(&id).to_owned();
                Some(Workspace { id, machine, name, offline: Offline::of(item), tags: crate::session_tags::tags_of(&item["tags"]) })
            })
            .collect()
    }
}

/// A machine whose sessions are listed from the hub's copy, because its link is not connected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offline {
    pub machine: String,
    /// When the copy was true.
    pub as_of: Option<String>,
}

impl Offline {
    /// Set for a record `session.list` sent from the hub's copy (`stale`).
    pub fn of(item: &serde_json::Value) -> Option<Offline> {
        (item["stale"] == true).then(|| Offline { machine: crate::daemon::machine_of(item).to_owned(), as_of: item["as_of"].as_str().filter(|a| !a.is_empty()).map(str::to_owned) })
    }

    /// What a faded control or a row's tooltip says.
    pub fn reason(&self) -> String {
        match self.as_of.as_deref().map(crate::ui::time::ago_long).filter(|ago| !ago.is_empty()) {
            Some(ago) => format!("{} is offline, last seen {ago}", self.machine),
            None => format!("{} is offline", self.machine),
        }
    }
}

/// A line in a session row's trailing slot while a call runs or after it failed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    pub text: String,
    pub failed: bool,
    /// Work is going on: the row shows a spinner before the text.
    pub busy: bool,
    /// What the row's tooltip says: a failed create's headline.
    pub tip: Option<String>,
    /// The run behind the note, which a click on it opens.
    pub run_id: Option<String>,
    /// The lifecycle command a click on the note repeats: a call the machine did not answer.
    pub retry: Option<&'static str>,
    /// A failure the session lives on with (its setup commands): a click on the note, or Dismiss in the row's menu, acknowledges it and the note goes.
    pub dismissable: bool,
}

/// Where a daemon session keeps its color: a client prop, namespaced per
/// the daemon's props rule, so it travels with the session to every machine.
pub const COLOR_PROP: &str = "ktrlr.color";

/// The prop a schedule puts on the chats it starts (the daemon's `SCHEDULE_PROP`): the schedule's id.
pub const SCHEDULE_PROP: &str = "ktrlr.schedule";

/// What the Chats section and its dialog call a chat: user-facing words kept in one place, since the names are working ones.
pub const CHATS_LABEL: &str = "Chats";
pub const WORKSPACE_LABEL: &str = "Workspace";
pub const CHATS_EMPTY: &str = "No chats yet. Click + to start one.";

/// Why a chat could not resume its conversation. The daemon sets it on the chat when it starts one fresh and clears it once a start resumes.
pub const CHAT_NOTE_PROP: &str = "ktrlr.note";

/// The create run whose failed setup the person acknowledged. The note stays gone for that run only, and lives with the
/// session on its daemon, so every window and machine agrees.
pub const SETUP_SEEN_PROP: &str = "ktrlr.setup_seen";

/// The run of a session's failed setup that still needs the person, if any: an active session whose create run's setup
/// step failed and that nobody dismissed.
pub fn unseen_setup_failure(item: &serde_json::Value, runs: &crate::daemon::Runs) -> Option<String> {
    let run = item["run_id"].as_str().filter(|r| !r.is_empty())?;
    // Each hub names the run by its own view of the machine (`local/r-1` there, `box/r-1` here), so only the bare id compares.
    let bare = |id: &str| id.rsplit('/').next().unwrap_or(id).to_owned();
    if item["state"] != "active" || item["props"][SETUP_SEEN_PROP].as_str().map(bare) == Some(bare(run)) {
        return None;
    }
    runs.steps(run).iter().any(|s| s["title"] == SETUP_STEP && s["status"] == "failed").then(|| run.to_owned())
}

/// Where a plain space (no daemon session) keeps its color: shared state,
/// keyed by space id.
pub const SPACE_COLORS: &str = "space.colors";

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Repo {
    /// What groups sessions under it: the origin's `owner/repo` when there is
    /// one, so separate clones of a remote (how Hive sessions work) share a
    /// band; otherwise git's common dir.
    pub key: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionTerminal {
    pub address: String,
    pub pane: String,
    pub label: String,
    /// blocked, done, working or idle (`Model::status`); None: not an agent.
    pub status: Option<&'static str>,
    pub focused: bool,
    /// An agent runs in it (it reports status, or the program table says so).
    pub agent: bool,
    /// The program's icon, a path in the home folder, and whether it is a one-color glyph.
    pub icon: Option<(String, bool)>,
}

/// What the window knows about a terminal beyond the model.
#[derive(Clone, Debug, Default)]
pub struct TerminalFacts {
    /// Its program as `programs::of` shows it: key, name, icon, tint, agent.
    pub program: Option<serde_json::Value>,
}

impl Session {
    /// The status that needs the person most, over its terminals.
    pub fn status(&self) -> Option<&'static str> {
        rollup(self.terminals.iter().map(|t| t.status))
    }
}

pub fn rollup(statuses: impl IntoIterator<Item = Option<&'static str>>) -> Option<&'static str> {
    statuses.into_iter().flatten().max_by_key(|s| priority(Some(s)))
}

/// Where sessions come from: the daemon, or the window's spaces.
pub trait SessionSource {
    fn sessions(&self) -> Vec<Session>;
}

/// Sessions from the ktrl daemon (`daemon::Sessions`). The daemon labels their
/// terminals `ktrlr.space=<session id>`, so the window adopts them into a space
/// with the session's id: the space is how the tree shows and opens them.
pub struct DaemonSessions<'a> {
    /// Session views as the daemon sends them, by id.
    pub items: &'a std::collections::BTreeMap<String, serde_json::Value>,
    pub model: &'a Model,
    pub facts: &'a HashMap<String, TerminalFacts>,
    pub focused_pane: Option<&'a str>,
}

/// The daemon's create step for the rules' setup commands (crates/ktrlr-daemon/src/session_setup.rs).
const SETUP_STEP: &str = "Setup commands";

/// What a session without a checkout yet shows in its branch's place: the
/// step its create run is on while it works, "failed" with the run's headline
/// for a tooltip once it stopped. An active session whose setup commands
/// failed says so too: the daemon starts it anyway. `runs` are the daemon's, by id.
pub fn run_notes(sessions: &mut [Session], items: &std::collections::BTreeMap<String, serde_json::Value>, runs: &crate::daemon::Runs) {
    for session in sessions {
        let Some(item) = items.get(&session.id) else { continue };
        let run_id = item["run_id"].as_str().filter(|r| !r.is_empty()).map(str::to_owned);
        session.note = match item["state"].as_str() {
            Some("creating") => {
                let step = run_id.as_deref().and_then(|r| runs.current_step(r));
                Some(Note { text: step.unwrap_or_else(|| "Creating\u{2026}".into()), busy: true, run_id, ..Note::default() })
            }
            Some("failed") => {
                let headline = run_id.as_deref().and_then(|r| runs.run(r)).and_then(|r| r["error"].as_str()).map(str::to_owned);
                Some(Note { text: "failed".into(), failed: true, tip: headline, run_id, ..Note::default() })
            }
            Some("active") if session.note.is_none() => {
                let Some(run) = unseen_setup_failure(item, runs) else { continue };
                let code = runs.steps(&run).iter().find(|s| s["title"] == SETUP_STEP).and_then(|s| s["exit_code"].as_i64());
                let tip = match code {
                    Some(code) => format!("Setup commands failed with exit code {code}. Click to open the log and dismiss this."),
                    None => "Setup commands failed. Click to open the log and dismiss this.".to_owned(),
                };
                Some(Note { text: "setup failed".into(), failed: true, tip: Some(tip), run_id: Some(run), dismissable: true, ..Note::default() })
            }
            _ => continue,
        };
    }
}

impl SessionSource for DaemonSessions<'_> {
    fn sessions(&self) -> Vec<Session> {
        let m = self.model;
        self.items
            .values()
            .map(|item| {
                let text = |v: &serde_json::Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let id = text(&item["id"]).unwrap_or_default();
                let active = m.active.as_deref() == Some(id.as_str());
                let mut terminals: Vec<SessionTerminal> = item["terminals"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| {
                        let address = text(&t["address"])?;
                        let pane = m.pane_of(&address);
                        let program = self.facts.get(&address).and_then(|f| f.program.as_ref());
                        let agent = t["role"] == "agent";
                        let tint = program.and_then(|p| p.get("tint")).and_then(serde_json::Value::as_bool).unwrap_or(true);
                        let icon = program.and_then(|p| p.get("icon")).and_then(serde_json::Value::as_str).filter(|_| agent).map(|i| (i.to_owned(), tint));
                        // The window's word knows who looked; the daemon's is the fallback until the window has one.
                        let status = m.status(&address).or_else(|| static_status(t["status"].as_str()));
                        // A name given in the window (a tab or pane rename) wins over the daemon's.
                        let named = pane.as_deref().and_then(|p| window_name(m, p));
                        Some(SessionTerminal {
                            focused: active && pane.is_some() && self.focused_pane == pane.as_deref(),
                            pane: pane.unwrap_or_else(|| address.clone()),
                            label: named.or_else(|| text(&t["name"])).unwrap_or_else(|| address.clone()),
                            address,
                            status,
                            agent,
                            icon,
                        })
                    })
                    .collect();
                // One order for the tree and the tabs: the space's tab order, which tab.move changes.
                if let Some(space) = m.space(&id) {
                    let order: Vec<&str> = space.tabs.iter().flat_map(|tab| tab.root.terminals()).map(|n| n.id.as_str()).collect();
                    terminals.sort_by_key(|t| order.iter().position(|p| *p == t.pane).unwrap_or(usize::MAX));
                }
                let path = text(&item["path"]).unwrap_or_default();
                let common = terminals.iter().find_map(|t| m.folder_info.get(&t.address)).and_then(|f| f.repo.clone()).unwrap_or_else(|| format!("{}/.git", path.trim_end_matches('/')));
                // The remote names the repo when the daemon gave none: a checkout that does not exist yet has no folder to name it by.
                let repo = match text(&item["repo"]).or_else(|| text(&item["remote"]).and_then(|r| origin_slug(&r).or_else(|| Some(repo_name(&r))))) {
                    Some(slug) => Some(Repo { key: slug.clone(), name: slug }),
                    None => (text(&item["remote"]).is_some() || m.folder_info.values().any(|f| f.repo.as_deref() == Some(common.as_str()))).then(|| Repo { name: repo_name(&common), key: common }),
                };
                let color = text(&item["props"][COLOR_PROP]);
                let tags = crate::session_tags::tags_of(&item["tags"]);
                // The tree names only other machines; this one's records say `local`. A record
                // without a machine is not assumed to be local: it shows that its machine is unknown.
                let machine = match text(&item["machine"]) {
                    Some(m) if m == "local" => None,
                    Some(m) => Some(m),
                    None => Some("unknown machine".to_owned()),
                };
                let offline = Offline::of(item);
                let note = text(&item["props"][CHAT_NOTE_PROP]).map(|why| Note { text: "Started fresh".into(), tip: Some(why), ..Note::default() });
                Session {
                    id,
                    machine,
                    repo,
                    name: text(&item["name"]).unwrap_or_default(),
                    branch: text(&item["branch"]),
                    active,
                    color,
                    tags,
                    stopped: item["state"] == "stopped",
                    note,
                    offline,
                    terminals,
                    chat: item["kind"] == "chat",
                    workspace: text(&item["workspace"]),
                    updated_at: text(&item["updated_at"]).and_then(|stamp| crate::ui::time::unix_seconds(&stamp)),
                    created_at: text(&item["created_at"]).and_then(|stamp| crate::ui::time::unix_seconds(&stamp)),
                    scheduled: text(&item["props"][SCHEDULE_PROP]).is_some(),
                }
            })
            .collect()
    }
}

/// The agent a conversation-view pane shows, so its row and tab name the agent as its terminal did.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneAgent {
    /// The program's key (`claude`), as the daemon names the agent terminal.
    pub name: String,
    /// `programs::of` for it: name, icon, tint.
    pub program: serde_json::Value,
    pub status: Option<&'static str>,
}

impl PaneAgent {
    /// From the conversation's `agent` and `status` (`conversation.show`); None while the agent is not known.
    pub fn of(agent: Option<&str>, status: Option<&str>) -> Option<Self> {
        let name = agent.filter(|a| !a.is_empty())?.to_owned();
        let program = crate::programs::of(Some(&name), &[]);
        let status = match status {
            Some("starting" | "working") => Some("working"),
            Some("idle") => Some("idle"),
            Some("blocked") => Some("blocked"),
            _ => None,
        };
        Some(PaneAgent { name, program, status })
    }

    pub fn icon(&self) -> Option<(String, bool)> {
        let tint = self.program.get("tint").and_then(serde_json::Value::as_bool).unwrap_or(true);
        self.program.get("icon").and_then(serde_json::Value::as_str).map(|i| (i.to_owned(), tint))
    }
}

/// Adds each session's view panes (Tasks, Drive, a mod's view) to its
/// terminals, so the tree lists every pane of the session, in the order
/// its tabs and splits hold them. A view pane has no terminal: its row goes
/// by its pane, with its kind's title and icon unless the window named it.
/// A conversation pane in `agents` (by pane id) goes by its agent instead, as its terminal did. A stopped session's
/// conversation pane has no row.
pub fn add_view_panes(sessions: &mut [Session], m: &Model, kinds: &[crate::features::SessionView], agents: &HashMap<String, PaneAgent>, focused_pane: Option<&str>) {
    for session in sessions {
        let Some(space) = m.space(&session.id) else { continue };
        let active = m.active.as_deref() == Some(session.id.as_str());
        for tab in &space.tabs {
            for node in tab.root.panes() {
                let Some(content) = node.content() else { continue };
                // A stopped session keeps its conversation pane readable (decision #243), but no agent runs there, so the tree
                // lists no row for it (t-zqq18d9a).
                if session.stopped && matches!(content, crate::layout::Content::View { view, .. } if view == crate::conversation_view::VIEW) {
                    continue;
                }
                let Some(kind) = crate::features::view_kind_of(kinds, content) else { continue };
                let alone = !tab.name.trim().is_empty() && tab.root.panes().len() == 1;
                let named = node.title.clone().or_else(|| alone.then(|| tab.name.clone())).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
                let agent = agents.get(&node.id);
                // The first conversation view opened its own tab named after the kind; that name is no one's choice.
                let named = named.filter(|n| agent.is_none() || *n != kind.title);
                session.terminals.push(SessionTerminal {
                    address: String::new(),
                    pane: node.id.clone(),
                    label: named.or_else(|| agent.map(|a| a.name.clone())).unwrap_or_else(|| kind.title.clone()),
                    status: agent.and_then(|a| a.status),
                    focused: active && focused_pane == Some(node.id.as_str()),
                    agent: agent.is_some(),
                    icon: agent.and_then(PaneAgent::icon).or_else(|| Some((kind.svg.clone(), true))),
                });
            }
        }
        let order: Vec<&str> = space.tabs.iter().flat_map(|tab| tab.root.panes()).map(|n| n.id.as_str()).collect();
        session.terminals.sort_by_key(|t| order.iter().position(|p| *p == t.pane).unwrap_or(usize::MAX));
    }
}

/// The tree row's pane id for an agent that runs in the conversation view with no pane of the window showing it:
/// `terminal` None is the session's main agent, else the extra agent of that name (`props.conversations`).
pub fn unshown_conversation_row(session: &str, terminal: Option<&str>) -> String {
    format!("{UNSHOWN_CONVERSATION}{session}{UNSHOWN_SEP}{}", terminal.unwrap_or_default())
}

/// The session and agent an `unshown_conversation_row` pane id names.
pub fn unshown_conversation(pane: &str) -> Option<(String, Option<String>)> {
    let (session, terminal) = pane.strip_prefix(UNSHOWN_CONVERSATION)?.rsplit_once(UNSHOWN_SEP)?;
    Some((session.to_owned(), Some(terminal).filter(|t| !t.is_empty()).map(str::to_owned)))
}

const UNSHOWN_CONVERSATION: &str = "conversation\0";
const UNSHOWN_SEP: char = '\0';

/// Adds a row for each agent that runs in the conversation view while no pane of the window shows it. Such an agent has
/// no terminal, so without the row an active session that `session.create` started in the conversation view (with no
/// shell, by a rule's `terminals: []`) showed no agent and no status (t-vmrnnwoa). A click on the row opens its
/// conversation tab.
pub fn add_unshown_conversations(sessions: &mut [Session], items: &std::collections::BTreeMap<String, serde_json::Value>, m: &Model) {
    for session in sessions {
        let Some(item) = items.get(&session.id).filter(|i| i["state"] == "active") else { continue };
        let agent = conversation_agent(item);
        let main = (item["props"][VIEW_PROP] == "conversation").then(|| (None, static_status(item["status"].as_str())));
        let extras = item["props"]["conversations"].as_object().into_iter().flatten().filter(|(_, c)| c["view"] == "conversation").map(|(name, _)| (Some(name.as_str()), None));
        for (terminal, status) in main.into_iter().chain(extras) {
            if shows_conversation(m, &session.id, terminal) {
                continue;
            }
            let shown = PaneAgent::of(Some(&agent), status);
            session.terminals.push(SessionTerminal {
                address: String::new(),
                pane: unshown_conversation_row(&session.id, terminal),
                label: terminal.map_or_else(|| agent.clone(), str::to_owned),
                status,
                focused: false,
                agent: true,
                icon: shown.as_ref().and_then(PaneAgent::icon),
            });
        }
    }
}

/// The program a conversation-view agent runs, as its row names it: the launch's agent, else a chat's agent command
/// (`ktrlr.agent_command`: a chat's launch names no agent). The app does not name agent programs itself, so with
/// neither the row says "agent". An empty command would read as the shell (`programs::of`), which drew a chat's agent
/// as a "shell" row (t-2awk6158).
fn conversation_agent(item: &serde_json::Value) -> String {
    let command = [&item["launch"]["agent"], &item["props"]["ktrlr.agent_command"]].into_iter().filter_map(|c| c.as_str()).find(|c| !c.trim().is_empty());
    let Some(command) = command else { return "agent".to_owned() };
    let argv: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    crate::programs::of(None, &argv)["key"].as_str().filter(|key| *key != "shell").map(str::to_owned).or_else(|| argv.first().cloned()).unwrap_or_else(|| "agent".to_owned())
}

/// The session's view prop that puts its main agent in the conversation view (`AgentView` on the daemon).
const VIEW_PROP: &str = "ktrlr.view";

fn shows_conversation(m: &Model, session: &str, terminal: Option<&str>) -> bool {
    let Some(space) = m.space(session) else { return false };
    space.tabs.iter().flat_map(|t| t.root.panes()).any(|n| {
        matches!(n.content(), Some(crate::layout::Content::View { view, props })
            if view == crate::conversation_view::VIEW && props["session"] == session && props["terminal"].as_str() == terminal)
    })
}

/// What the window calls a pane's terminal: the pane's own name, else the
/// name of a tab that holds only it.
fn window_name(m: &Model, pane: &str) -> Option<String> {
    let tab = m.tab_of(pane)?;
    let own = tab.root.find(pane)?.title.clone();
    let alone = !tab.name.is_empty() && tab.root.terminals().len() == 1;
    own.or_else(|| alone.then(|| tab.name.clone())).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
}

/// A daemon status word as the tree's `&'static str`.
pub(crate) fn static_status(word: Option<&str>) -> Option<&'static str> {
    crate::status::AgentStatus::parse(word?).map(crate::status::AgentStatus::as_str)
}

/// Whether a space is a coding session's, which the tree lists; the sidebar
/// lists the terminals of every other space under Terminals. `daemon` is the
/// daemon's session ids once it answered: until then every space but the
/// plain one counts, so no session jumps to Terminals and back at start.
pub fn is_session(space: &str, plain: bool, daemon: Option<&std::collections::HashSet<String>>) -> bool {
    daemon.map_or(!plain, |ids| ids.contains(space))
}

/// The kind of space `space` is, for the views that open in it. `daemon` is the daemon's
/// sessions by id once it answered; until then a space that is not plain counts as a code
/// session, as in `is_session`.
pub fn place_of(space: &str, plain: bool, daemon: Option<&std::collections::BTreeMap<String, serde_json::Value>>) -> crate::features::Place {
    use crate::features::Place;
    match daemon.map(|items| items.get(space)) {
        None if plain => Place::Terminals,
        None => Place::Code,
        Some(Some(item)) if item["kind"] == "chat" => Place::Chat,
        Some(Some(_)) => Place::Code,
        Some(None) => Place::Terminals,
    }
}

/// A repo's name from its git common dir: the folder holding `.git`, a bare
/// repo's own name, or the folder holding a hidden bare repo (`<project>/.bare`).
pub fn repo_name(common: &str) -> String {
    let trimmed = common.trim_end_matches('/');
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
    if let Some(top) = trimmed.strip_suffix("/.git") {
        return base(top);
    }
    let own = base(trimmed);
    if own == ".bare" {
        return base(&trimmed[..trimmed.len() - own.len() - 1]);
    }
    own.strip_suffix(".git").map(str::to_owned).unwrap_or(own)
}

/// `owner/repo` from a remote URL: `git@github.com:owner/repo.git`,
/// `https://host/owner/repo`, `ssh://git@host:22/owner/repo.git`.
pub fn origin_slug(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => url.rsplit_once(':').map_or(url, |(_, p)| p),
    };
    let mut parts = path.rsplit('/').filter(|p| !p.is_empty());
    let (repo, owner) = (parts.next()?, parts.next()?);
    Some(format!("{owner}/{repo}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Axis, Content, Node};
    use crate::model::{Agent, FolderInfo, Tab};

    #[test]
    fn repo_names_follow_the_checkout() {
        assert_eq!(repo_name("/src/ktrlr/.git"), "ktrlr");
        assert_eq!(repo_name("/src/ktrlr.git"), "ktrlr");
        assert_eq!(repo_name("/src/ktrlr/.bare"), "ktrlr");
        assert_eq!(repo_name("/srv/mirror/"), "mirror");
    }

    #[test]
    fn origins_name_repos_by_owner() {
        assert_eq!(origin_slug("git@github.com:hay-kot/ktrlr.git").as_deref(), Some("hay-kot/ktrlr"));
        assert_eq!(origin_slug("https://github.com/hay-kot/ktrlr").as_deref(), Some("hay-kot/ktrlr"));
        assert_eq!(origin_slug("ssh://git@host:22/group/sub/app.git/").as_deref(), Some("sub/app"));
        assert_eq!(origin_slug("/srv/git/app.git"), Some("git/app".into()));
        assert_eq!(origin_slug("app"), None);
    }

    #[test]
    fn only_daemon_sessions_are_sessions_once_the_daemon_answers() {
        let ids = std::collections::HashSet::from(["s-1".to_owned()]);
        assert!(is_session("s-1", false, Some(&ids)));
        assert!(!is_session("p3", false, Some(&ids)), "a leftover space (the '~' one) goes to Terminals");
        assert!(!is_session("terminals", true, Some(&ids)));
        assert!(is_session("p3", false, None), "before the daemon answers nothing moves");
        assert!(!is_session("terminals", true, None));
    }

    #[test]
    fn a_space_is_code_chat_or_terminals() {
        use crate::features::Place;
        use serde_json::json;
        let items: std::collections::BTreeMap<String, serde_json::Value> =
            [("s-1".to_owned(), json!({ "kind": "code" })), ("c-1".to_owned(), json!({ "kind": "chat" })), ("s-2".to_owned(), json!({}))].into();
        assert_eq!(place_of("s-1", false, Some(&items)), Place::Code);
        assert_eq!(place_of("c-1", false, Some(&items)), Place::Chat);
        assert_eq!(place_of("s-2", false, Some(&items)), Place::Code, "a record without a kind is a code session");
        assert_eq!(place_of("p3", false, Some(&items)), Place::Terminals);
        assert_eq!(place_of("p3", false, None), Place::Code, "before the daemon answers nothing moves");
        assert_eq!(place_of("terminals", true, None), Place::Terminals);
    }

    #[test]
    fn daemon_sessions_use_the_window_status_and_panes() {
        let mut m = Model::default();
        m.add_space("s-1", "", "/r/app", Tab::with_pane("s-1:claude", "", Node::block("p1", Content::Terminal { terminal: "t1".into() })));
        m.folder_info.insert("t1".into(), FolderInfo { top: "/r/app".into(), branch: Some("main".into()), repo: Some("/r/app/.git".into()), origin: None });
        m.agents.insert("t1".into(), Agent { word: Some("idle".into()), app: Some("claude".into()), seen: true, turn: 2, seen_turn: Some(2), seq: 1, since: 0 });
        let items = std::collections::BTreeMap::from([
            (
                "s-1".to_owned(),
                serde_json::json!({"id": "s-1", "name": "fix menu", "state": "active", "remote": "git@github.com:a/app.git", "repo": "a/app", "path": "/r/app", "branch": "feat/x",
                "terminals": [{"name": "claude", "role": "agent", "address": "t1", "status": "done"}, {"name": "shell", "role": "shell", "address": "t2", "status": null}]}),
            ),
            ("s-2".to_owned(), serde_json::json!({"id": "s-2", "name": "scratch", "state": "active", "remote": "", "repo": "", "path": "/tmp/x", "terminals": []})),
        ]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: Some("p1") }.sessions();
        let [a, b] = sessions.as_slice() else { panic!("{sessions:?}") };
        assert_eq!((a.name.as_str(), a.branch.as_deref(), a.active), ("fix menu", Some("feat/x"), true));
        assert_eq!(a.repo, Some(Repo { key: "a/app".into(), name: "a/app".into() }), "clones of one remote share a band");
        let rows: Vec<_> = a.terminals.iter().map(|t| (t.label.as_str(), t.pane.as_str(), t.status, t.focused, t.agent)).collect();
        assert_eq!(rows, [("claude", "p1", Some("idle"), true, true), ("shell", "t2", None, false, false)], "the window saw the turn; the shell has no pane yet");
        assert_eq!(b.repo, None, "a folder with no remote and no known checkout goes under other folders");
    }

    #[test]
    fn a_remote_sessions_terminals_match_its_space_by_their_qualified_address() {
        let mut m = Model::default();
        m.add_space("box/s-1", "", "/r/app", Tab::with_pane("box/tb1", "", Node::block("box/p1", Content::Terminal { terminal: "box/t7".into() })));
        m.agents.insert("box/t7".into(), Agent { word: Some("working".into()), app: Some("claude".into()), seen: true, turn: 1, seen_turn: Some(1), seq: 1, since: 0 });
        let items = std::collections::BTreeMap::from([
            (
                "box/s-1".to_owned(),
                serde_json::json!({"id": "box/s-1", "machine": "box", "name": "app", "state": "active", "path": "/r/app", "terminals": [{"name": "claude", "role": "agent", "address": "box/t7"}]}),
            ),
            (
                "s-1".to_owned(),
                serde_json::json!({"id": "s-1", "machine": "local", "name": "app", "state": "active", "path": "/r/app", "terminals": [{"name": "claude", "role": "agent", "address": "t7"}]}),
            ),
        ]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: Some("box/p1") }.sessions();
        let [remote, local] = sessions.as_slice() else { panic!("{sessions:?}") };
        assert_eq!((remote.id.as_str(), remote.machine.as_deref(), remote.active), ("box/s-1", Some("box"), true));
        let term = &remote.terminals[0];
        assert_eq!((term.pane.as_str(), term.status, term.focused), ("box/p1", Some("working"), true));
        assert_eq!((local.machine.as_deref(), local.terminals[0].pane.as_str()), (None, "t7"), "t7 here is not box/t7");
    }

    #[test]
    fn a_stale_row_is_offline_with_when_it_was_last_seen() {
        let m = Model::default();
        let items = std::collections::BTreeMap::from([
            (
                "box/s-1".to_owned(),
                serde_json::json!({"id": "box/s-1", "machine": "box", "name": "app", "state": "active", "path": "/r", "stale": true, "as_of": "2026-12-05T10:00:00Z", "terminals": []}),
            ),
            ("s-1".to_owned(), serde_json::json!({"id": "s-1", "machine": "local", "name": "app", "state": "active", "path": "/r", "terminals": []})),
        ]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        assert_eq!(sessions[0].offline, Some(Offline { machine: "box".into(), as_of: Some("2026-12-05T10:00:00Z".into()) }));
        assert!(sessions[0].offline.as_ref().unwrap().reason().starts_with("box is offline, last seen "));
        assert_eq!(sessions[1].offline, None);
        assert_eq!(Offline { machine: "box".into(), as_of: None }.reason(), "box is offline");
    }

    /// t-2awk6158: a chat names no agent in its launch, only in `ktrlr.agent_command`. Its row after its conversation
    /// tab closed read "shell" with the shell's icon; it names the agent, and never the shell.
    #[test]
    fn a_chats_unshown_conversation_row_names_its_agent_not_the_shell() {
        let m = Model::default();
        let chat = |props: serde_json::Value| {
            serde_json::json!({"id": "s-c", "machine": "local", "name": "Holder", "kind": "chat", "state": "active", "status": "done", "path": "/r/ws",
                "terminals": [], "launch": {"agent": null, "terminals": []}, "props": props})
        };
        let row = |item: serde_json::Value| {
            let items = std::collections::BTreeMap::from([("s-c".to_owned(), item)]);
            let facts = HashMap::new();
            let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
            add_unshown_conversations(&mut sessions, &items, &m);
            let row = sessions[0].terminals.iter().find(|t| unshown_conversation(&t.pane).is_some()).cloned().expect("a row for the agent");
            (row.label, row.agent)
        };
        let command = "claude --dangerously-skip-permissions --strict-mcp-config {{ .SessionID }}";
        assert_eq!(row(chat(serde_json::json!({"ktrlr.view": "conversation", "ktrlr.agent_command": command}))), ("claude".to_owned(), true));
        assert_eq!(row(chat(serde_json::json!({"ktrlr.view": "conversation"}))), ("agent".to_owned(), true), "no command names no program, not the shell");
    }

    /// hc-biyb7zql: every pane of a session gets a row, a view pane as its terminal does.
    #[test]
    fn an_agent_in_the_conversation_view_with_no_pane_gets_a_row_that_opens_it() {
        let mut m = Model::default();
        let shown = Content::View { view: crate::conversation_view::VIEW.into(), props: serde_json::json!({"session": "s-2", "terminal": null}) };
        m.add_space("s-2", "", "/r/app", Tab::with_pane("tb1", "", Node::block("p1", shown)));
        let conversation = |id: &str, state: &str| {
            serde_json::json!({"id": id, "machine": "local", "name": id, "state": state, "status": "working", "path": "/r/app", "terminals": [],
                "launch": {"agent": "claude --dangerously-skip-permissions", "terminals": []},
                "props": {"ktrlr.view": "conversation", "conversations": {"claude-2": {"view": "conversation"}, "claude-3": {}}}})
        };
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), conversation("s-1", "active")),
            ("s-2".to_owned(), conversation("s-2", "active")),
            ("s-3".to_owned(), conversation("s-3", "stopped")),
        ]);
        let facts = HashMap::new();
        let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        add_unshown_conversations(&mut sessions, &items, &m);
        let rows = |id: &str| sessions.iter().find(|s| s.id == id).unwrap().terminals.iter().map(|t| (t.label.clone(), t.pane.clone(), t.status, t.agent)).collect::<Vec<_>>();
        assert_eq!(
            rows("s-1"),
            [("claude".into(), unshown_conversation_row("s-1", None), Some("working"), true), ("claude-2".into(), unshown_conversation_row("s-1", Some("claude-2")), None, true)],
            "the main agent and the extra in the conversation view; claude-3 runs in its terminal"
        );
        assert_eq!(rows("s-2").len(), 1, "a pane shows s-2's main agent, so only its extra gets a row");
        assert!(rows("s-3").is_empty(), "a stopped session runs no agent");
        assert_eq!(sessions.iter().find(|s| s.id == "s-1").unwrap().status(), Some("working"), "the session row shows its agent's status");
        assert_eq!(unshown_conversation(&unshown_conversation_row("box/s-1", Some("claude-2"))), Some(("box/s-1".into(), Some("claude-2".into()))));
        assert_eq!(unshown_conversation(&unshown_conversation_row("s-1", None)), Some(("s-1".into(), None)));
        assert_eq!(unshown_conversation("p1"), None);
    }

    #[test]
    fn view_panes_list_under_their_session_in_pane_order() {
        let mut m = Model::default();
        m.add_space("s-1", "", "/r/app", Tab::with_pane("tab-a", "", Node::block("p1", Content::Terminal { terminal: "t1".into() })));
        let view = |id: &str| Node::block(id, Content::View { view: "tasks".into(), props: serde_json::json!({}) });
        m.space_mut("s-1").unwrap().tabs.insert(0, Tab::with_pane("tab-v", "", view("pv")));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-n", "backlog", view("pn")));
        assert!(m.space_mut("s-1").unwrap().tabs[1].root.split("p1", Axis::Row, view("ps"), "c1".into()));
        m.active = Some("s-1".into());
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), serde_json::json!({"id": "s-1", "machine": "local", "name": "app", "state": "active", "path": "/r/app", "terminals": [{"name": "shell", "address": "t1"}]})),
            ("s-2".to_owned(), serde_json::json!({"id": "s-2", "machine": "local", "name": "other", "state": "active", "path": "/r/b", "terminals": []})),
        ]);
        let kinds = vec![crate::features::SessionView {
            svg: crate::features::view_icon(None, "tasks"),
            ..serde_json::from_value(serde_json::json!({ "kind": "tasks", "title": "Tasks", "icon": "tasks", "view": "tasks" })).unwrap()
        }];
        let facts = HashMap::new();
        let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: Some("ps") }.sessions();
        add_view_panes(&mut sessions, &m, &kinds, &HashMap::new(), Some("ps"));
        let rows: Vec<_> = sessions[0].terminals.iter().map(|t| (t.pane.as_str(), t.label.as_str(), t.address.as_str(), t.focused)).collect();
        assert_eq!(
            rows,
            [("pv", "Tasks", "", false), ("p1", "shell", "t1", false), ("ps", "Tasks", "", true), ("pn", "backlog", "", false)],
            "tab order, then split order; a named tab names its lone view"
        );
        assert_eq!(sessions[0].terminals[0].icon, Some(("mods/page-bar/tasks.svg".into(), true)));
        assert!(sessions[1].terminals.is_empty(), "a session with no space has no panes to add");
    }

    /// t-zqq18d9a: a stopped session (an ended chat, or a code session) keeps its conversation pane open, but the tree
    /// draws no agent row for it; its other view panes still list.
    #[test]
    fn a_stopped_sessions_kept_conversation_pane_has_no_row() {
        let mut m = Model::default();
        let conversation = Node::block("pc", Content::View { view: "conversation".into(), props: serde_json::json!({ "session": "s-1" }) });
        m.add_space("s-1", "", "/r/app", Tab::with_pane("tab-a", "", conversation));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-t", "", Node::block("pt", Content::View { view: "tasks".into(), props: serde_json::json!({}) })));
        let kinds: Vec<crate::features::SessionView> = ["conversation", "tasks"]
            .into_iter()
            .map(|k| crate::features::SessionView { svg: crate::features::view_icon(None, k), ..serde_json::from_value(serde_json::json!({ "kind": k, "title": k, "icon": k, "view": k })).unwrap() })
            .collect();
        let agents = HashMap::from([("pc".to_owned(), PaneAgent::of(Some("claude"), None).unwrap())]);
        let facts = HashMap::new();
        for (kind, state) in [("chat", "stopped"), ("code", "stopped"), ("chat", "active")] {
            let items = std::collections::BTreeMap::from([(
                "s-1".to_owned(),
                serde_json::json!({"id": "s-1", "machine": "local", "name": "Tooth Brush Holder", "kind": kind, "state": state, "path": "/r/app", "terminals": [], "props": {"ktrlr.view": "conversation"}}),
            )]);
            let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
            add_view_panes(&mut sessions, &m, &kinds, &agents, None);
            add_unshown_conversations(&mut sessions, &items, &m);
            let rows: Vec<_> = sessions[0].terminals.iter().map(|t| (t.pane.as_str(), t.agent)).collect();
            if state == "stopped" {
                assert_eq!(rows, [("pt", false)], "{kind}: no agent row for the kept conversation pane");
            } else {
                assert_eq!(rows, [("pc", true), ("pt", false)], "a running chat's pane is its agent row");
            }
        }
    }

    /// t-fltmbiog: a pane in the conversation view names its agent as its terminal did, with the agent's icon and status.
    #[test]
    fn a_conversation_pane_goes_by_its_agent() {
        let mut m = Model::default();
        let conversation = |id: &str| Node::block(id, Content::View { view: "conversation".into(), props: serde_json::json!({ "session": "s-1" }) });
        m.add_space("s-1", "", "/r/app", Tab::with_pane("tab-a", "", conversation("pc")));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-b", "reviewer", conversation("pn")));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-c", "", conversation("pu")));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-d", "Conversation", conversation("pv")));
        let items = std::collections::BTreeMap::from([("s-1".to_owned(), serde_json::json!({"id": "s-1", "machine": "local", "name": "app", "state": "active", "path": "/r/app", "terminals": []}))]);
        let kinds = vec![crate::features::SessionView {
            svg: crate::features::view_icon(None, "conversation"),
            ..serde_json::from_value(serde_json::json!({ "kind": "conversation", "title": "Conversation", "icon": "conversation", "view": "conversation" })).unwrap()
        }];
        let claude = PaneAgent::of(Some("claude"), Some("working")).unwrap();
        let agents = HashMap::from([("pc".to_owned(), claude.clone()), ("pn".to_owned(), claude.clone()), ("pv".to_owned(), claude)]);
        let facts = HashMap::new();
        let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        add_view_panes(&mut sessions, &m, &kinds, &agents, None);
        let rows: Vec<_> = sessions[0].terminals.iter().map(|t| (t.label.as_str(), t.status, t.icon.clone())).collect();
        let icon = Some(("icons/claude.svg".to_owned(), false));
        assert_eq!(
            rows,
            [
                ("claude", Some("working"), icon.clone()),
                ("reviewer", Some("working"), icon.clone()),
                ("Conversation", None, Some(("mods/page-bar/conversation.svg".to_owned(), true))),
                ("claude", Some("working"), icon),
            ],
            "the agent's name, icon and status; a name given in the window wins; an agent not known yet keeps the view's; a tab named after the view is not named"
        );
        assert_eq!(sessions[0].status(), Some("working"), "the session rolls up its conversation's status");
    }

    #[test]
    fn pane_agent_maps_conversation_statuses_to_terminal_words() {
        let status = |s: &str| PaneAgent::of(Some("codex"), Some(s)).unwrap().status;
        assert_eq!([status("starting"), status("working"), status("idle"), status("blocked"), status("stopped")], [Some("working"), Some("working"), Some("idle"), Some("blocked"), None]);
        assert_eq!(PaneAgent::of(None, Some("idle")), None);
        assert_eq!(PaneAgent::of(Some(""), Some("idle")), None);
        assert_eq!(PaneAgent::of(Some("pi"), None).unwrap().icon(), Some(("icons/pi.svg".to_owned(), false)));
    }

    #[test]
    fn daemon_terminals_follow_the_tab_order_and_the_window_names() {
        let mut m = Model::default();
        m.add_space("s-1", "", "/r/app", Tab::with_pane("tab-a", "", Node::block("p1", Content::Terminal { terminal: "t1".into() })));
        m.space_mut("s-1").unwrap().tabs.push(Tab::with_pane("tab-b", "logs", Node::block("p2", Content::Terminal { terminal: "t2".into() })));
        let items = std::collections::BTreeMap::from([(
            "s-1".to_owned(),
            serde_json::json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app",
            "terminals": [{"name": "shell", "role": "shell", "address": "t3"}, {"name": "server", "role": "shell", "address": "t2"}, {"name": "claude", "role": "agent", "address": "t1"}]}),
        )]);
        let facts = HashMap::new();
        let labels = |m: &Model| -> Vec<String> { DaemonSessions { items: &items, model: m, facts: &facts, focused_pane: None }.sessions()[0].terminals.iter().map(|t| t.label.clone()).collect() };
        assert_eq!(labels(&m), ["claude", "logs", "shell"], "tab order first, a renamed tab names its terminal, unplaced last");
        assert!(m.move_tab("tab-b", 1));
        assert_eq!(labels(&m), ["logs", "claude", "shell"], "moving a tab moves its row");
    }

    #[test]
    fn daemon_clones_of_one_remote_share_a_repo() {
        let m = Model::default();
        let item = |id: &str, path: &str| serde_json::json!({"id": id, "name": id, "state": "active", "remote": "git@github.com:acme/app.git", "repo": "acme/app", "path": path, "terminals": []});
        let items = std::collections::BTreeMap::from([("s-1".to_owned(), item("s-1", "/w/app")), ("s-2".to_owned(), item("s-2", "/w/app-2"))]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        let repos: Vec<_> = sessions.iter().map(|s| s.repo.clone()).collect();
        let acme = Some(Repo { key: "acme/app".into(), name: "acme/app".into() });
        assert_eq!(repos, [acme.clone(), acme]);
    }

    #[test]
    fn a_daemon_session_takes_its_color_from_its_props() {
        let m = Model::default();
        let item = |id: &str, props: serde_json::Value| serde_json::json!({"id": id, "name": id, "state": "active", "path": "/w", "terminals": [], "props": props});
        let items = std::collections::BTreeMap::from([("s-1".to_owned(), item("s-1", serde_json::json!({ COLOR_PROP: "ansi5" }))), ("s-2".to_owned(), item("s-2", serde_json::json!({})))]);
        let facts = HashMap::new();
        let colors: Vec<_> = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions().into_iter().map(|s| s.color).collect();
        assert_eq!(colors, [Some("ansi5".to_owned()), None]);
    }

    #[test]
    fn a_daemon_session_carries_its_tags_into_its_row() {
        let m = Model::default();
        let item = |id: &str, tags: serde_json::Value| serde_json::json!({"id": id, "name": id, "state": "active", "path": "/w", "terminals": [], "tags": tags});
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), item("s-1", serde_json::json!(["Bug", "ui"]))),
            ("s-2".to_owned(), serde_json::json!({"id": "s-2", "name": "s-2", "state": "active", "path": "/w", "terminals": []})),
        ]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        let rows = tree::TreeState::default().rows(&sessions);
        let tags: Vec<_> = rows.iter().filter(|r| matches!(r.id, tree::NodeId::Session(_))).map(|r| r.tags.clone()).collect();
        assert_eq!(tags, [vec!["Bug".to_owned(), "ui".to_owned()], Vec::<String>::new()]);
    }

    #[test]
    fn a_stopped_session_is_listed_with_no_terminals() {
        let m = Model::default();
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), serde_json::json!({"id": "s-1", "name": "on", "state": "active", "path": "/w", "terminals": []})),
            ("s-2".to_owned(), serde_json::json!({"id": "s-2", "name": "off", "state": "stopped", "path": "/w2", "terminals": []})),
        ]);
        let facts = HashMap::new();
        let listed: Vec<_> = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions().into_iter().map(|s| (s.id, s.stopped)).collect();
        assert_eq!(listed, [("s-1".to_owned(), false), ("s-2".to_owned(), true)]);
        let rows = tree::TreeState::default().rows(&DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions());
        let off = rows.iter().find(|r| r.label == "off").expect("the stopped session keeps its row");
        assert!(off.stopped && off.expanded.is_none() && off.count == 0);
    }

    #[test]
    fn a_creating_row_shows_its_step_and_a_failed_row_its_headline() {
        let m = Model::default();
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), serde_json::json!({"id": "s-1", "name": "new", "state": "creating", "path": "/w", "run_id": "r-1", "terminals": []})),
            ("s-2".to_owned(), serde_json::json!({"id": "s-2", "name": "bad", "state": "failed", "path": "/w2", "run_id": "r-2", "branch": "main", "terminals": []})),
            ("s-3".to_owned(), serde_json::json!({"id": "s-3", "name": "ok", "state": "active", "path": "/w3", "run_id": "r-3", "terminals": []})),
            ("s-4".to_owned(), serde_json::json!({"id": "s-4", "name": "unset", "state": "active", "path": "/w4", "run_id": "r-4", "terminals": []})),
        ]);
        let facts = HashMap::new();
        let mut sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        let mut runs = crate::daemon::Runs::default();
        runs.insert(serde_json::json!({"run": {"id": "r-3", "status": "succeeded"}, "steps": [{"idx": 0, "title": "Setup commands", "status": "succeeded", "exit_code": 0}]}));
        runs.insert(serde_json::json!({"run": {"id": "r-4", "status": "succeeded"}, "steps": [{"idx": 0, "title": "Setup commands", "status": "failed", "exit_code": 7}, {"idx": 1, "title": "Start terminals", "status": "succeeded"}]}));
        runs.insert(
            serde_json::json!({"run": {"id": "r-1", "status": "running"}, "steps": [{"idx": 0, "title": "Clone", "status": "succeeded"}, {"idx": 1, "title": "Start terminals", "status": "running"}]}),
        );
        runs.insert(serde_json::json!({"run": {"id": "r-2", "status": "failed", "error": "fatal: repository not found"}, "steps": [{"idx": 0, "title": "Clone", "status": "failed"}]}));
        run_notes(&mut sessions, &items, &runs);
        let notes: Vec<_> = sessions.iter().map(|s| s.note.clone()).collect();
        assert_eq!(notes[0], Some(Note { text: "Start terminals".into(), busy: true, run_id: Some("r-1".into()), ..Note::default() }));
        assert_eq!(notes[1], Some(Note { text: "failed".into(), failed: true, tip: Some("fatal: repository not found".into()), run_id: Some("r-2".into()), ..Note::default() }));
        assert_eq!(notes[2], None);
        assert_eq!(
            notes[3],
            Some(Note {
                text: "setup failed".into(),
                failed: true,
                tip: Some("Setup commands failed with exit code 7. Click to open the log and dismiss this.".into()),
                run_id: Some("r-4".into()),
                dismissable: true,
                ..Note::default()
            }),
            "an active session still shows its failed setup"
        );
        let mut seen = items.clone();
        seen.get_mut("s-4").unwrap()["props"] = serde_json::json!({ SETUP_SEEN_PROP: "box/r-4" });
        let mut dismissed = DaemonSessions { items: &seen, model: &m, facts: &facts, focused_pane: None }.sessions();
        run_notes(&mut dismissed, &seen, &runs);
        assert_eq!(dismissed[3].note, None, "a dismissed setup failure stays gone, whichever hub named its run");
        seen.get_mut("s-4").unwrap()["props"] = serde_json::json!({ SETUP_SEEN_PROP: "r-old" });
        assert_eq!(unseen_setup_failure(&seen["s-4"], &runs).as_deref(), Some("r-4"), "dismissing one run does not hide the next run's failure");
        assert_eq!(sessions[1].branch.as_deref(), Some("main"), "the branch is the session's own");
        let mut runless = sessions.clone();
        run_notes(&mut runless, &items, &crate::daemon::Runs::default());
        assert_eq!(runless[0].note.as_ref().map(|n| n.text.as_str()), Some("Creating\u{2026}"), "before the first step the row still says it is working");
    }

    #[test]
    fn a_session_without_a_checkout_groups_under_its_repo_from_the_remote() {
        let m = Model::default();
        let items = std::collections::BTreeMap::from([
            (
                "s-1".to_owned(),
                serde_json::json!({"id": "s-1", "name": "new", "state": "creating", "path": "/data/repos/app-9i7h05", "remote": "git@github.com:acme/app.git", "repo": "", "terminals": []}),
            ),
            (
                "s-2".to_owned(),
                serde_json::json!({"id": "s-2", "name": "old", "state": "active", "path": "/data/repos/app-abc123", "remote": "git@github.com:acme/app.git", "repo": "acme/app", "terminals": []}),
            ),
        ]);
        let facts = HashMap::new();
        let sessions = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions();
        let acme = Some(Repo { key: "acme/app".into(), name: "acme/app".into() });
        assert_eq!(sessions.iter().map(|s| s.repo.clone()).collect::<Vec<_>>(), [acme.clone(), acme], "not the clone folder's name, app-9i7h05");
    }

    #[test]
    fn rollup_takes_what_needs_the_person_most() {
        assert_eq!(rollup([Some("idle"), None, Some("working")]), Some("working"));
        assert_eq!(rollup([Some("done"), Some("blocked"), Some("working")]), Some("blocked"));
        assert_eq!(rollup([None, None]), None);
    }
}
