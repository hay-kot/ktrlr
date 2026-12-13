//! Starting a session from the phone, as the desktop's New session dialog does: a machine, then a repository (a code
//! session) or an agent workspace (a chat), a name, an agent and a first prompt, sent as one `session.create`.
//!
//! The choices come from the daemon (`repo.list`, `workspace.list`, `agent.detect`), always for one machine: a path or a
//! folder of another machine means nothing there. The phone never sets `clone` or a branch: the machine's repository rules
//! decide them, and its `agents.default` (or a rule) decides the agent unless the person picks one.

use crate::hub::Hub;
use crate::model::{HubError, Machine, Session};
use ktrlr_proto::slug::slugify;
use serde_json::{Value, json};

/// The hub's own machine in every op.
pub const HUB_MACHINE: &str = "local";
/// The daemon's limit (`crates/sessions/src/name.rs`), checked here so the form says so before the call.
const NAME_MAX: usize = 60;

/// The agents ktrlr knows how to start, as the desktop's programs table ships them: the daemon says which are installed.
const PROGRAMS: &str = include_str!("../../../defaults/programs.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NewSessionMode {
    /// A checkout of a repository with an agent and a shell.
    Code,
    /// A chat in an agent workspace: no repository.
    Chat,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct MachineChoice {
    pub name: String,
    pub label: String,
    /// Why a session cannot start there now (its link is down). None: it can.
    pub unavailable: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RepoChoice {
    pub machine: String,
    /// owner/repo, or the folder name of a repository with no remote.
    pub label: String,
    /// The git remote; empty for a folder with no origin, which starts by its path.
    pub remote: String,
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct WorkspaceChoice {
    /// `<machine>/workspace/<key>`: what `session.create` takes.
    pub id: String,
    pub machine: String,
    pub name: String,
    pub path: String,
    /// Why it cannot start a chat (a broken manifest). None: it can.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AgentChoice {
    /// The command line `session.create` takes as `agent`.
    pub command: String,
    pub name: String,
}

/// What one machine offers a new session. A list that could not be read is empty with its error set; the others still show.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct NewSessionChoices {
    pub machine: String,
    /// Most recently used first, as `repo.list` orders them.
    pub repos: Vec<RepoChoice>,
    pub repos_error: Option<String>,
    pub workspaces: Vec<WorkspaceChoice>,
    pub workspaces_error: Option<String>,
    /// The agents installed on the machine, most picked first.
    pub agents: Vec<AgentChoice>,
    pub agents_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NewSessionForm {
    pub machine: String,
    pub mode: NewSessionMode,
    pub repo: Option<RepoChoice>,
    pub workspace: Option<WorkspaceChoice>,
    /// What the person typed; empty takes the default name.
    pub name: String,
    pub prompt: String,
    /// An agent command, or None for the machine's default agent.
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum NewSessionCheck {
    /// It can be sent, under this name.
    Ready {
        name: String,
    },
    /// Not ready, and nothing to say yet: no repository or workspace, or no name.
    Incomplete,
    Problem {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CreatedSession {
    pub id: String,
    /// The create's run, which holds the reason when the session ends failed.
    pub run_id: Option<String>,
}

/// The machines a session can start on: the hub first, then each linked machine by name. A machine whose link is down stays
/// listed with why, so the person sees it rather than wonders where it went.
#[uniffi::export]
pub fn new_session_machines(machines: Vec<Machine>) -> Vec<MachineChoice> {
    let mut others: Vec<&Machine> = machines.iter().filter(|m| m.name != HUB_MACHINE && !m.name.is_empty()).collect();
    others.sort_by(|a, b| a.name.cmp(&b.name));
    let hub = MachineChoice { name: HUB_MACHINE.into(), label: machine_label(HUB_MACHINE).into(), unavailable: None };
    std::iter::once(hub).chain(others.into_iter().map(|m| MachineChoice { name: m.name.clone(), label: m.name.clone(), unavailable: unavailable(m) })).collect()
}

fn unavailable(machine: &Machine) -> Option<String> {
    if machine.link == "connected" {
        return None;
    }
    let state = if machine.link.is_empty() { "not connected".to_owned() } else { machine.link.replace('_', " ") };
    Some(match machine.error.as_deref().filter(|e| !e.is_empty()) {
        Some(error) => format!("{state}: {error}"),
        None => state,
    })
}

/// How the phone names a machine: the hub is the one it connects to.
#[uniffi::export]
pub fn machine_label(machine: &str) -> String {
    if machine == HUB_MACHINE { "Hub".into() } else { machine.into() }
}

/// The machine the form opens on: the one used last when it can still take a session, else the hub.
#[uniffi::export]
pub fn new_session_default_machine(choices: Vec<MachineChoice>, last_used: Option<String>) -> String {
    last_used.filter(|last| choices.iter().any(|c| c.name == *last && c.unavailable.is_none())).unwrap_or_else(|| HUB_MACHINE.into())
}

/// A remote or a path the person typed that no listed repository is, as a choice: `session.create` clones a remote and takes an
/// absolute path as a folder of the machine. None for text that is neither.
#[uniffi::export]
pub fn new_session_typed_repo(machine: String, text: String) -> Option<RepoChoice> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) || !text.contains(['/', ':']) {
        return None;
    }
    let is_path = text.starts_with('/') || text.starts_with('~');
    Some(RepoChoice { machine, label: text.to_owned(), remote: if is_path { String::new() } else { text.to_owned() }, path: is_path.then(|| text.to_owned()) })
}

/// The workspace a chat starts in: the first one that works.
#[uniffi::export]
pub fn new_session_default_workspace(workspaces: Vec<WorkspaceChoice>) -> Option<WorkspaceChoice> {
    workspaces.into_iter().find(|w| w.problem.is_none())
}

/// The name the session gets: what the person typed, else the prompt's first line as a slug, else the repository's or
/// workspace's name.
#[uniffi::export]
pub fn new_session_name(form: &NewSessionForm) -> String {
    let typed = form.name.trim();
    if !typed.is_empty() {
        return typed.to_owned();
    }
    let base = match form.mode {
        NewSessionMode::Code => form.repo.as_ref().map(repo_base_name).unwrap_or_default(),
        NewSessionMode::Chat => form.workspace.as_ref().map(|w| w.name.clone()).unwrap_or_default(),
    };
    name_from(&base, &form.prompt)
}

fn name_from(base: &str, prompt: &str) -> String {
    let first_line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let from_prompt = slugify(first_line);
    let name = if from_prompt.is_empty() { slugify(base) } else { from_prompt };
    name.chars().take(NAME_MAX).collect::<String>().trim_end_matches('-').to_owned()
}

fn repo_base_name(repo: &RepoChoice) -> String {
    let source = if repo.remote.is_empty() { repo.path.as_deref().unwrap_or(&repo.label) } else { &repo.remote };
    source.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default().trim_end_matches(".git").to_owned()
}

/// Whether the form can be sent. `sessions` are the hub's listed sessions: a name is taken on its own machine only.
#[uniffi::export]
pub fn check_new_session(form: &NewSessionForm, sessions: Vec<Session>) -> NewSessionCheck {
    match form.mode {
        NewSessionMode::Code if form.repo.is_none() => return NewSessionCheck::Incomplete,
        NewSessionMode::Chat => match &form.workspace {
            None => return NewSessionCheck::Incomplete,
            Some(workspace) if workspace.problem.is_some() => {
                return NewSessionCheck::Problem { message: format!("{} cannot start a chat: {}", workspace.name, workspace.problem.as_deref().unwrap_or_default()) };
            }
            Some(_) => {}
        },
        NewSessionMode::Code => {}
    }
    let name = new_session_name(form);
    if name.is_empty() {
        return NewSessionCheck::Incomplete;
    }
    if let Some(message) = name_problem(&name) {
        return NewSessionCheck::Problem { message };
    }
    let slug = slugify(&name);
    if sessions.iter().any(|s| s.machine == form.machine && slugify(&s.name) == slug) {
        return NewSessionCheck::Problem { message: format!("A session named \"{name}\" is already on {}. Pick another name.", machine_label(&form.machine)) };
    }
    NewSessionCheck::Ready { name }
}

fn name_problem(name: &str) -> Option<String> {
    let length = name.chars().count();
    if length > NAME_MAX {
        return Some(format!("The name is {length} characters; the most is {NAME_MAX}."));
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '/' | '-');
    (!name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(allowed)).then(|| "Use letters, digits, spaces and - _ : . / only, starting with a letter or digit.".into())
}

/// The `session.create` params of a form that checks ready: a repository with no remote starts by its path, a chat by its
/// workspace, which takes no agent.
pub fn create_params(form: &NewSessionForm, name: &str) -> Value {
    let mut params = json!({"name": name, "machine": form.machine});
    match form.mode {
        NewSessionMode::Code => {
            if let Some(repo) = &form.repo {
                if repo.remote.is_empty() {
                    params["path"] = json!(repo.path);
                } else {
                    params["remote"] = json!(repo.remote);
                }
            }
            if let Some(agent) = form.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                params["agent"] = json!(agent);
            }
        }
        NewSessionMode::Chat => {
            if let Some(workspace) = &form.workspace {
                params["workspace"] = json!(workspace.id);
            }
        }
    }
    let prompt = form.prompt.trim();
    if !prompt.is_empty() {
        params["prompt"] = json!(prompt);
    }
    params
}

/// The rows of `repo.list` on `machine`. A row of another machine, or one that names none, is dropped: its path is not this machine's.
pub fn decode_repos(reply: &Value, machine: &str) -> Vec<RepoChoice> {
    rows(reply, "repos")
        .filter(|r| r["machine"].as_str() == Some(machine))
        .map(|r| {
            let text = |key: &str| r[key].as_str().unwrap_or_default().to_owned();
            let path = r["path"].as_str().filter(|p| !p.is_empty()).map(str::to_owned);
            let remote = text("remote");
            let name = text("name");
            let label = if name.is_empty() { path.clone().or_else(|| Some(remote.clone())).unwrap_or_default() } else { name };
            RepoChoice { machine: machine.to_owned(), label, remote, path }
        })
        .filter(|r| !r.remote.is_empty() || r.path.is_some())
        .collect()
}

pub fn decode_workspaces(reply: &Value, machine: &str) -> Vec<WorkspaceChoice> {
    rows(reply, "workspaces")
        .filter(|w| w["machine"].as_str() == Some(machine))
        .filter_map(|w| {
            let text = |key: &str| w[key].as_str().unwrap_or_default().to_owned();
            let problems: Vec<&str> = w["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            Some(WorkspaceChoice {
                id: w["id"].as_str().filter(|i| !i.is_empty())?.to_owned(),
                machine: machine.to_owned(),
                name: text("name"),
                path: text("path"),
                problem: (!problems.is_empty()).then(|| problems.join("; ")),
            })
        })
        .collect()
}

/// The error a merged list reports for `machine`, when that machine gave no rows.
fn machine_error(reply: &Value, machine: &str, listed: usize) -> Option<String> {
    let error = rows(reply, "machines").find(|m| m["name"].as_str() == Some(machine)).and_then(|m| m["error"].as_str()).filter(|e| !e.is_empty());
    error.filter(|_| listed == 0).map(str::to_owned)
}

fn rows<'a>(reply: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    reply[key].as_array().into_iter().flatten()
}

/// An agent the programs table can start: its key, its name and its command line.
#[derive(Clone, Debug, PartialEq)]
pub struct KnownAgent {
    pub key: String,
    pub name: String,
    pub run: Vec<String>,
}

/// The startable agents of the shipped programs table, in the table's order (the agents people pick most come first there).
pub fn known_agents() -> Vec<KnownAgent> {
    known_agents_in(PROGRAMS)
}

fn known_agents_in(table: &str) -> Vec<KnownAgent> {
    #[derive(serde::Deserialize)]
    struct Table {
        #[serde(default)]
        programs: Ordered,
    }
    #[derive(Default)]
    struct Ordered(Vec<(String, Value)>);
    impl<'de> serde::Deserialize<'de> for Ordered {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Visit;
            impl<'de> serde::de::Visitor<'de> for Visit {
                type Value = Ordered;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a map of programs")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                    let mut entries = Vec::new();
                    while let Some(entry) = map.next_entry::<String, Value>()? {
                        entries.push(entry);
                    }
                    Ok(Ordered(entries))
                }
            }
            deserializer.deserialize_map(Visit)
        }
    }
    let Ok(table) = serde_json::from_str::<Table>(table) else { return Vec::new() };
    table
        .programs
        .0
        .into_iter()
        .filter_map(|(key, entry)| {
            let run: Vec<String> = entry["run"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            (!run.is_empty()).then(|| KnownAgent { name: entry["name"].as_str().unwrap_or(&key).to_owned(), key, run })
        })
        .collect()
}

/// The known agents whose program `agent.detect` found, in the table's order.
pub fn decode_agents(reply: &Value, known: &[KnownAgent]) -> Vec<AgentChoice> {
    let found: Vec<&str> = rows(reply, "agents").filter(|a| a["found"].as_str().is_some_and(|f| !f.is_empty())).filter_map(|a| a["command"].as_str()).collect();
    known.iter().filter(|a| found.contains(&a.run[0].as_str())).map(|a| AgentChoice { command: a.run.join(" "), name: a.name.clone() }).collect()
}

/// The agent a session on `machine` gets when the person picks none, as `rules.resolve` names it.
fn decode_resolved_agent(reply: &Value) -> Option<String> {
    reply["agent"]["name"].as_str().filter(|n| !n.is_empty()).map(str::to_owned)
}

fn not_connected() -> HubError {
    HubError::unavailable("the hub is not connected")
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Reads what `machine` offers a new session. A list that fails comes back empty with its error, so the rest still shows.
    /// Fails with `unavailable` only while the hub is not connected.
    pub async fn new_session_choices(&self, machine: String) -> Result<NewSessionChoices, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let known = known_agents();
        let mut commands: Vec<&str> = known.iter().map(|a| a.run[0].as_str()).collect();
        commands.dedup();
        let (repos, workspaces, agents) = tokio::join!(
            client.call("repo.list", json!({"machine": machine})),
            client.call("workspace.list", json!({"machine": machine})),
            client.call("agent.detect", json!({"machine": machine, "commands": commands})),
        );
        let mut choices = NewSessionChoices { machine: machine.clone(), ..NewSessionChoices::default() };
        match repos {
            Ok(reply) => {
                choices.repos = decode_repos(&reply, &machine);
                choices.repos_error = machine_error(&reply, &machine, choices.repos.len());
            }
            Err(error) => choices.repos_error = Some(error.message),
        }
        match workspaces {
            Ok(reply) => {
                choices.workspaces = decode_workspaces(&reply, &machine);
                choices.workspaces_error = machine_error(&reply, &machine, choices.workspaces.len());
            }
            Err(error) => choices.workspaces_error = Some(error.message),
        }
        match agents {
            Ok(reply) => choices.agents = decode_agents(&reply, &known),
            Err(error) => choices.agents_error = Some(error.message),
        }
        Ok(choices)
    }

    /// The agent the machine's rules give a session of `repo` when the person picks none: a rule's, else `agents.default`, else
    /// the daemon's own. None when the machine does not say.
    pub async fn new_session_default_agent(&self, machine: String, repo: Option<RepoChoice>) -> Option<String> {
        let client = self.inner().client()?;
        let mut params = json!({"machine": machine});
        if let Some(repo) = repo {
            if repo.remote.is_empty() {
                params["path"] = json!(repo.path);
            } else {
                params["remote"] = json!(repo.remote);
            }
        }
        client.call("rules.resolve", params).await.ok().as_ref().and_then(decode_resolved_agent)
    }

    /// Sends the form as `session.create`. The daemon answers at once with the session still creating; its events bring it to
    /// active or failed. Fails with `invalid` for a form that does not check ready against the hub's sessions, `unavailable`
    /// while the hub is not connected, and with the daemon's kind otherwise.
    pub async fn create_session(&self, form: NewSessionForm) -> Result<CreatedSession, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let name = match check_new_session(&form, self.snapshot().sessions) {
            NewSessionCheck::Ready { name } => name,
            NewSessionCheck::Incomplete => return Err(HubError::Failed { kind: "invalid".into(), message: "Pick a repository and a name first.".into() }),
            NewSessionCheck::Problem { message } => return Err(HubError::Failed { kind: "invalid".into(), message }),
        };
        let reply = client.call("session.create", create_params(&form, &name)).await?;
        let id = reply["id"].as_str().filter(|i| !i.is_empty()).ok_or_else(|| HubError::Failed { kind: "internal".into(), message: "the hub made the session but sent no id".into() })?;
        Ok(CreatedSession { id: id.to_owned(), run_id: reply["run_id"].as_str().map(str::to_owned) })
    }

    /// Why a create failed, in the words of its run. None when the run gives no reason.
    pub async fn create_failure(&self, run_id: String) -> Result<Option<String>, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let (run, logs) = tokio::join!(client.call("run.show", json!({"run": run_id})), client.call("run.logs", json!({"run": run_id})));
        Ok(failure_reason(&run?, logs.ok().as_ref()))
    }
}

/// How many lines of a failed step the form shows.
const REASON_LINES: usize = 4;

/// The last lines the failed step wrote to stderr, else the run's own summary. The summary alone is the last line of the
/// output, which for a failed clone is git's closing advice and not the error.
fn failure_reason(run: &Value, logs: Option<&Value>) -> Option<String> {
    let stderr: Vec<(u64, &str)> = logs
        .into_iter()
        .flat_map(|logs| rows(logs, "lines"))
        .filter(|line| line["stream"] == "stderr")
        .filter_map(|line| Some((line["step"].as_u64().unwrap_or(0), line["text"].as_str().map(str::trim).filter(|t| !t.is_empty())?)))
        .collect();
    let last_step = stderr.iter().map(|(step, _)| *step).max();
    let said: Vec<&str> = stderr.iter().filter(|(step, _)| Some(*step) == last_step).map(|(_, text)| *text).collect();
    if !said.is_empty() {
        return Some(said[said.len().saturating_sub(REASON_LINES)..].join("\n"));
    }
    run["run"]["error"].as_str().map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(label: &str, remote: &str, path: Option<&str>) -> RepoChoice {
        RepoChoice { machine: "local".into(), label: label.into(), remote: remote.into(), path: path.map(str::to_owned) }
    }

    fn workspace(name: &str, problem: Option<&str>) -> WorkspaceChoice {
        WorkspaceChoice { id: format!("local/workspace/{name}"), machine: "local".into(), name: name.into(), path: "/ws".into(), problem: problem.map(str::to_owned) }
    }

    fn form(mode: NewSessionMode) -> NewSessionForm {
        NewSessionForm { machine: "local".into(), mode, repo: None, workspace: None, name: String::new(), prompt: String::new(), agent: None }
    }

    fn code(repo: RepoChoice) -> NewSessionForm {
        NewSessionForm { repo: Some(repo), ..form(NewSessionMode::Code) }
    }

    fn session(machine: &str, name: &str) -> Session {
        Session { id: format!("{machine}/s-1"), name: name.into(), machine: machine.into(), ..Session::default() }
    }

    fn machine(name: &str, link: &str, error: Option<&str>) -> Machine {
        Machine { name: name.into(), link: link.into(), error: error.map(str::to_owned), ..Machine::default() }
    }

    #[test]
    fn the_hub_comes_first_and_a_machine_that_is_down_says_why() {
        let choices = new_session_machines(vec![machine("nuc", "offline", Some("timed out")), machine("local", "connected", None), machine("box", "connected", None), machine("pi", "host_key", None)]);
        let shown: Vec<(&str, &str, Option<&str>)> = choices.iter().map(|c| (c.name.as_str(), c.label.as_str(), c.unavailable.as_deref())).collect();
        assert_eq!(shown, [("local", "Hub", None), ("box", "box", None), ("nuc", "nuc", Some("offline: timed out")), ("pi", "pi", Some("host key"))]);
        assert_eq!(new_session_machines(vec![])[0].name, "local", "the hub is there before machine.list names it");
    }

    #[test]
    fn the_form_opens_on_the_last_machine_only_while_it_can_take_a_session() {
        let choices = new_session_machines(vec![machine("box", "connected", None), machine("nuc", "offline", None)]);
        let cases = [(None, "local"), (Some("box"), "box"), (Some("nuc"), "local"), (Some("gone"), "local"), (Some("local"), "local")];
        for (last, want) in cases {
            assert_eq!(new_session_default_machine(choices.clone(), last.map(str::to_owned)), want, "{last:?}");
        }
    }

    #[test]
    fn typed_text_is_a_repository_only_when_it_reads_as_a_remote_or_a_path() {
        let typed = |text: &str| new_session_typed_repo("box".into(), text.into()).map(|r| (r.remote, r.path));
        assert_eq!(typed(" git@github.com:acme/api.git "), Some(("git@github.com:acme/api.git".into(), None)));
        assert_eq!(typed("https://example.com/acme/api"), Some(("https://example.com/acme/api".into(), None)));
        assert_eq!(typed("acme/api"), Some(("acme/api".into(), None)));
        assert_eq!(typed("/srv/code/api"), Some((String::new(), Some("/srv/code/api".into()))));
        for not_one in ["", "api", "two words/x", "fix the bug"] {
            assert_eq!(typed(not_one), None, "{not_one:?}");
        }
    }

    #[test]
    fn the_default_workspace_is_the_first_that_works() {
        assert_eq!(new_session_default_workspace(vec![workspace("broken", Some("bad manifest")), workspace("home", None)]).map(|w| w.name), Some("home".into()));
        assert_eq!(new_session_default_workspace(vec![workspace("broken", Some("bad"))]), None);
    }

    #[test]
    fn the_name_is_what_was_typed_else_the_prompt_else_the_repo_or_workspace() {
        let api = repo("acme/api", "git@github.com:acme/api.git", None);
        let folder = repo("notes", "", Some("/code/notes/"));
        let long = "word-".repeat(12);
        let cases: Vec<(NewSessionForm, &str)> = vec![
            (code(api.clone()), "api"),
            (code(folder), "notes"),
            (NewSessionForm { name: "  My name ".into(), ..code(api.clone()) }, "My name"),
            (NewSessionForm { prompt: "\n  Fix the Menu bar!\nmore".into(), ..code(api.clone()) }, "fix-the-menu-bar"),
            (NewSessionForm { prompt: "word ".repeat(30), ..code(api.clone()) }, &long[..59]),
            (NewSessionForm { workspace: Some(workspace("Home Lab", None)), ..form(NewSessionMode::Chat) }, "home-lab"),
            (NewSessionForm { workspace: Some(workspace("Home Lab", None)), repo: Some(api), ..form(NewSessionMode::Chat) }, "home-lab"),
            (form(NewSessionMode::Code), ""),
        ];
        for (form, want) in cases {
            assert_eq!(new_session_name(&form), want, "{form:?}");
        }
    }

    #[test]
    fn check_says_what_blocks_sending() {
        let api = repo("acme/api", "git@github.com:acme/api.git", None);
        let sessions = vec![session("local", "Api"), session("box", "web")];
        let problem = |check: NewSessionCheck, words: &str| matches!(&check, NewSessionCheck::Problem { message } if message.contains(words));
        assert_eq!(check_new_session(&form(NewSessionMode::Code), vec![]), NewSessionCheck::Incomplete);
        assert_eq!(check_new_session(&form(NewSessionMode::Chat), vec![]), NewSessionCheck::Incomplete);
        assert_eq!(check_new_session(&NewSessionForm { name: "web".into(), ..code(api.clone()) }, sessions.clone()), NewSessionCheck::Ready { name: "web".into() });
        assert!(problem(check_new_session(&code(api.clone()), sessions.clone()), "already on Hub"), "a slug match on the same machine is taken");
        assert!(problem(check_new_session(&NewSessionForm { name: "-bad".into(), ..code(api.clone()) }, vec![]), "letters, digits"));
        assert!(problem(check_new_session(&NewSessionForm { name: "café".into(), ..code(api.clone()) }, vec![]), "letters, digits"));
        assert!(problem(check_new_session(&NewSessionForm { name: "a".repeat(61), ..code(api.clone()) }, vec![]), "61 characters"));
        let broken = NewSessionForm { workspace: Some(workspace("lab", Some("bad manifest"))), ..form(NewSessionMode::Chat) };
        assert!(problem(check_new_session(&broken, vec![]), "bad manifest"));
        let on_box = NewSessionForm { machine: "box".into(), name: "Api".into(), ..code(api) };
        assert_eq!(check_new_session(&on_box, sessions), NewSessionCheck::Ready { name: "Api".into() }, "a name is taken on its own machine only");
    }

    #[test]
    fn create_params_leave_clone_branch_and_the_default_agent_to_the_machine() {
        let api = repo("acme/api", "git@github.com:acme/api.git", Some("/code/api"));
        let cases: Vec<(NewSessionForm, Value)> = vec![
            (code(api.clone()), json!({"name": "api", "machine": "local", "remote": "git@github.com:acme/api.git"})),
            (
                NewSessionForm { agent: Some("codex --no-daemon".into()), prompt: "  do it \n".into(), ..code(api.clone()) },
                json!({"name": "api", "machine": "local", "remote": "git@github.com:acme/api.git", "agent": "codex --no-daemon", "prompt": "do it"}),
            ),
            (NewSessionForm { agent: Some("  ".into()), ..code(repo("notes", "", Some("/code/notes"))) }, json!({"name": "api", "machine": "local", "path": "/code/notes"})),
            (
                NewSessionForm { machine: "box".into(), workspace: Some(workspace("lab", None)), agent: Some("claude".into()), prompt: "hi".into(), ..form(NewSessionMode::Chat) },
                json!({"name": "api", "machine": "box", "workspace": "local/workspace/lab", "prompt": "hi"}),
            ),
        ];
        for (form, want) in cases {
            assert_eq!(create_params(&form, "api"), want, "{form:?}");
        }
    }

    #[test]
    fn repos_and_workspaces_of_another_machine_are_dropped() {
        let reply = json!({"repos": [
            {"machine": "box", "name": "acme/api", "remote": "git@github.com:acme/api.git", "path": "/srv/api", "source": "session"},
            {"machine": "local", "name": "acme/api", "remote": "git@github.com:acme/api.git", "source": "config"},
            {"name": "nameless", "remote": "x", "source": "config"},
            {"machine": "box", "name": "", "remote": "", "path": "/srv/notes", "source": "workspace"},
            {"machine": "box", "name": "empty", "remote": "", "source": "workspace"}
        ], "machines": [{"name": "box", "state": "connected"}]});
        assert_eq!(
            decode_repos(&reply, "box"),
            [
                RepoChoice { machine: "box".into(), label: "acme/api".into(), remote: "git@github.com:acme/api.git".into(), path: Some("/srv/api".into()) },
                RepoChoice { machine: "box".into(), label: "/srv/notes".into(), remote: String::new(), path: Some("/srv/notes".into()) },
            ]
        );
        let reply = json!({"workspaces": [
            {"id": "box/workspace/lab", "machine": "box", "name": "Lab", "path": "/w/lab"},
            {"id": "box/workspace/bad", "machine": "box", "name": "Bad", "path": "/w/bad", "problems": ["no manifest", "no agent"]},
            {"id": "local/workspace/home", "machine": "local", "name": "Home", "path": "/w/home"}
        ]});
        let shown: Vec<(String, Option<String>)> = decode_workspaces(&reply, "box").into_iter().map(|w| (w.id, w.problem)).collect();
        assert_eq!(shown, [("box/workspace/lab".to_owned(), None), ("box/workspace/bad".to_owned(), Some("no manifest; no agent".to_owned()))]);
    }

    #[test]
    fn a_machine_that_gave_no_rows_says_why() {
        let reply = json!({"repos": [], "machines": [{"name": "box", "state": "offline", "error": "ssh: timed out"}]});
        assert_eq!(machine_error(&reply, "box", 0), Some("ssh: timed out".into()));
        assert_eq!(machine_error(&reply, "box", 2), None, "cached rows still show");
        assert_eq!(machine_error(&reply, "local", 0), None);
    }

    #[test]
    fn agents_are_the_installed_ones_in_the_tables_order() {
        let table = r#"{"programs": {"zed": {"name": "Zed", "run": ["zed"]}, "codex": {"name": "Codex", "run": ["codex", "--no-daemon"]}, "muse": {"name": "Muse"}, "claude": {"run": ["claude"]}}}"#;
        let known = known_agents_in(table);
        assert_eq!(known.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(), ["zed", "codex", "claude"], "file order, and an entry with no run is no agent");
        let reply = json!({"agents": [{"command": "claude", "found": "/bin/claude"}, {"command": "zed", "found": null}, {"command": "codex", "found": "/bin/codex"}]});
        assert_eq!(decode_agents(&reply, &known), [AgentChoice { command: "codex --no-daemon".into(), name: "Codex".into() }, AgentChoice { command: "claude".into(), name: "claude".into() }]);
    }

    #[test]
    fn the_shipped_table_lists_agents() {
        assert!(known_agents().len() > 3, "defaults/programs.json has the startable agents");
    }

    #[test]
    fn a_failed_create_says_what_its_last_step_wrote_else_the_runs_summary() {
        let run = json!({"run": {"id": "r-1", "status": "failed", "error": "and the repository exists."}, "steps": []});
        let line = |step: u64, stream: &str, text: &str| json!({"step": step, "stream": stream, "text": text});
        let logs = json!({"lines": [
            line(0, "stderr", "an earlier step's warning"),
            line(1, "system", "$ git clone -- x y"),
            line(1, "stderr", "Cloning into 'y'..."),
            line(1, "stderr", "fatal: 'x' does not appear to be a git repository"),
            line(1, "stderr", "fatal: Could not read from remote repository."),
            line(1, "stderr", ""),
            line(1, "stderr", "Please make sure you have the correct access rights"),
            line(1, "stderr", "and the repository exists."),
            line(1, "system", "exited with code 128"),
        ], "finished": true});
        let want = "fatal: 'x' does not appear to be a git repository\nfatal: Could not read from remote repository.\nPlease make sure you have the correct access rights\nand the repository exists.";
        assert_eq!(failure_reason(&run, Some(&logs)).as_deref(), Some(want));
        assert_eq!(failure_reason(&run, None).as_deref(), Some("and the repository exists."), "no logs: the summary");
        assert_eq!(failure_reason(&run, Some(&json!({"lines": [line(0, "system", "exited with code 1")]}))).as_deref(), Some("and the repository exists."));
        assert_eq!(failure_reason(&json!({"run": {"status": "failed"}}), None), None);
    }

    #[test]
    fn the_resolved_agent_is_its_name() {
        assert_eq!(decode_resolved_agent(&json!({"agent": {"name": "fast", "command": "claude --x", "source": "default", "profile": true}})), Some("fast".into()));
        assert_eq!(decode_resolved_agent(&json!({})), None);
    }
}
