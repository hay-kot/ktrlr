//! The memories a Drive project's Memories page lists (`memory.list`) and the one it shows
//! (`memory.show`), as the page needs them. A project names a memory scope: a repository's
//! memories are the same on every machine, so the page lists them from all; a workspace's and the
//! shared project's belong to their machine (`global` is everything on that machine). The
//! personal project names no scope: it lists the person's own memories, every scope, every machine.

use crate::run_view::text_owned;
use serde_json::{Value, json};

use super::data::{Project, ProjectKind};

/// What `memory.list` asks for a project: its scope, and the one machine it is on when the scope belongs to a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryQuery {
    /// Empty when `mine` asks instead.
    pub scope: String,
    /// None asks every machine.
    pub machine: Option<String>,
    /// The user's own memories (`mine`), shared and private, in every scope.
    pub mine: bool,
}

impl MemoryQuery {
    pub fn of(project: &Project) -> MemoryQuery {
        match project.kind {
            ProjectKind::Repo => MemoryQuery { scope: format!("repo/{}", project.name), machine: None, mine: false },
            ProjectKind::Workspace => {
                let key = project.name.strip_prefix("workspaces/").unwrap_or(&project.name);
                MemoryQuery { scope: format!("workspace/{key}"), machine: Some(project.machine.clone()), mine: false }
            }
            ProjectKind::Shared => MemoryQuery { scope: "global".to_owned(), machine: Some(project.machine.clone()), mine: false },
            // Every machine's personal project lists the same memories: they follow the person, not the folder.
            ProjectKind::Personal => MemoryQuery { scope: String::new(), machine: None, mine: true },
        }
    }

    /// What the page names as the list's reach: the scope, or for the person's own list where it comes from.
    pub fn label(&self) -> String {
        if self.mine { "yours, every scope and machine".to_owned() } else { self.scope.clone() }
    }
}

/// One memory in the list: no body, which `memory.show` reads.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryRow {
    /// Machine-qualified: `local/mem-1a2b3c4d`, `box/mem-1a2b3c4d`.
    pub id: String,
    pub machine: String,
    pub scope: String,
    pub title: String,
    pub kind: String,
    pub author: String,
    pub score: i64,
    /// RFC 3339, UTC.
    pub updated_at: String,
    /// The row comes from the hub's cache of a machine that did not answer.
    pub stale: bool,
    /// active, retired, or a word a workflow uses.
    pub status: String,
    /// A person or an agent approved it (`memory.approve`).
    pub approved: bool,
    /// `agent` or `person`: what the filter's `author:` reads.
    pub author_kind: String,
    /// Kept out of other users' lists.
    pub private: bool,
    pub tags: Vec<String>,
    /// A quote it cites is gone from its repository's main folder on its machine.
    pub cites_stale: bool,
    /// RFC 3339, UTC: when a recall, search or show last returned it, else when it last changed.
    pub last_used: String,
}

/// How long an active memory may go with no recall, search or show before the page offers it for retiring.
pub const UNUSED_DAYS: i64 = 60;

impl MemoryRow {
    /// Active, and no call returned it (nor did it change) in `UNUSED_DAYS` before `now` (Unix seconds).
    pub fn unused(&self, now: i64) -> bool {
        let Some(last) = crate::ui::time::unix_seconds(&self.last_used) else { return false };
        self.status == "active" && now - last > UNUSED_DAYS * 86_400
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryList {
    pub rows: Vec<MemoryRow>,
    /// Machines that gave no live rows, with why.
    pub unreachable: Vec<(String, String)>,
}

impl MemoryList {
    pub fn from_json(reply: &Value) -> MemoryList {
        let machines = reply["machines"].as_array().map(Vec::as_slice).unwrap_or_default();
        let stale = |machine: &str| machines.iter().any(|m| m["name"] == machine && m["stale"] == true);
        let rows = reply["memories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let machine = text_owned(m, "machine");
                Some(MemoryRow {
                    id: m["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
                    stale: stale(&machine),
                    machine,
                    scope: text_owned(m, "scope"),
                    title: text_owned(m, "title"),
                    kind: text_owned(m, "kind"),
                    author: author(m["author_kind"].as_str().unwrap_or_default(), "", m["user"].as_str().unwrap_or_default()),
                    score: m["score"].as_i64().unwrap_or_default(),
                    updated_at: text_owned(m, "updated_at"),
                    status: text_owned(m, "status"),
                    approved: m["approved"].as_bool().unwrap_or(false),
                    author_kind: if m["author_kind"] == "agent" { "agent" } else { "person" }.to_owned(),
                    private: m["visibility"] == "private",
                    tags: m["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect(),
                    cites_stale: m["stale"] == true,
                    last_used: m["last_recalled_at"].as_str().map_or_else(|| text_owned(m, "updated_at"), str::to_owned),
                })
            })
            .collect();
        let unreachable = machines.iter().filter_map(|m| Some((m["name"].as_str()?.to_owned(), m["error"].as_str().filter(|e| !e.is_empty())?.to_owned()))).collect();
        MemoryList { rows, unreachable }
    }
}

/// One memory whole, as `memory.show` answers it.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryDetail {
    pub id: String,
    pub machine: String,
    pub scope: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub author: String,
    pub score: i64,
    pub updated_at: String,
    pub tags: Vec<String>,
    pub paths: Vec<String>,
    /// Markdown.
    pub body: String,
    /// Who approved it: a person's name or an agent's session, or empty for an approval with no name.
    pub approved_by: Option<String>,
    /// An agent gave the approval. Approvals from before the daemon recorded the kind are a person's.
    pub approved_by_agent: bool,
    /// Why it retired, while it is.
    pub retired_reason: Option<String>,
    /// Oldest first.
    pub feedback: Vec<FeedbackRow>,
    /// How many revisions `memory.revisions` lists.
    pub revisions: usize,
    /// The lines it rests on, as `PATH:QUOTE`.
    pub cites: Vec<String>,
    /// A quote it cites is gone from its repository's main folder on its machine.
    pub stale: bool,
    /// How many recalls, searches and shows returned it on its machine.
    pub recalled_count: u64,
    /// RFC 3339, UTC: when one last did.
    pub last_recalled_at: Option<String>,
}

/// One call that returned a memory (`memory.uses`), newest first.
#[derive(Clone, Debug, PartialEq)]
pub struct UseRow {
    /// recall, search or show.
    pub op: String,
    /// Machine-qualified (`local/s-1a2b`, `box/s-1a2b`); empty for a caller that was no session.
    pub session: String,
    /// The session's repository, or a chat's workspace.
    pub place: String,
    /// RFC 3339, UTC.
    pub at: String,
    /// The verdicts of the feedback that names this use: `used` when the memory helped.
    pub acted: Vec<String>,
}

/// How many uses the page reads: the newest, not the whole history.
pub const USES_SHOWN: usize = 20;

impl UseRow {
    pub fn list_from_json(reply: &Value) -> Vec<UseRow> {
        reply["uses"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|u| UseRow {
                op: text_owned(u, "op"),
                session: text_owned(u, "session"),
                place: Some(text_owned(u, "repo")).filter(|r| !r.is_empty()).unwrap_or_else(|| text_owned(u, "workspace")),
                at: text_owned(u, "created_at"),
                acted: u["acted"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            })
            .collect()
    }

    /// The space a session link selects: the app names this machine's sessions bare.
    pub fn space(&self) -> Option<String> {
        (!self.session.is_empty()).then(|| self.session.strip_prefix("local/").unwrap_or(&self.session).to_owned())
    }
}

/// One change to a memory (`memory.revisions`): who made it, when, and the fields it changed. `memory.edit
/// {revert_to: rev}` undoes it and every later one.
#[derive(Clone, Debug, PartialEq)]
pub struct RevisionRow {
    pub rev: u64,
    pub by: String,
    /// RFC 3339, UTC.
    pub at: String,
    /// What it changed, in words, sorted: "body", "tags", "title".
    pub changed: Vec<String>,
    /// The title before it, when it changed the title.
    pub old_title: Option<String>,
}

impl RevisionRow {
    /// Newest first, the order the page lists them in.
    pub fn list_from_json(reply: &Value) -> Vec<RevisionRow> {
        let mut rows: Vec<RevisionRow> = reply["revisions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let before = r["before"].as_object()?;
                let mut changed: Vec<String> = before.keys().map(|k| field_word(k).to_owned()).collect();
                changed.sort();
                changed.dedup();
                Some(RevisionRow {
                    rev: r["rev"].as_u64()?,
                    by: text_owned(r, "by"),
                    at: text_owned(r, "created_at"),
                    changed,
                    old_title: before.get("title").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect();
        rows.sort_by(|a, b| b.rev.cmp(&a.rev));
        rows
    }
}

/// A revision's field, as a person says it.
fn field_word(key: &str) -> &str {
    match key {
        "links_added" | "links_removed" => "links",
        "retired" => "status",
        "props" => "properties",
        other => other,
    }
}

/// One verdict on a memory (`memory.feedback`), as `memory.show` lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct FeedbackRow {
    /// accurate, wrong, outdated, or a word of the giver's own.
    pub verdict: String,
    pub note: String,
    /// Who gave it, in words: the person, or "an agent for sam".
    pub by: String,
    /// RFC 3339, UTC.
    pub at: String,
}

/// What a verdict does to the score, as the store counts it: accurate adds 1, wrong takes 2, outdated takes 1.
pub fn verdict_weight(verdict: &str) -> i64 {
    match verdict {
        "accurate" => 1,
        "wrong" => -2,
        "outdated" => -1,
        _ => 0,
    }
}

impl MemoryDetail {
    pub fn approved(&self) -> bool {
        self.approved_by.is_some()
    }

    /// "approved by sam" for a person, "approved by agent s-1" for an agent, "approved" with no name.
    pub fn approval_text(&self) -> Option<String> {
        let by = self.approved_by.as_deref()?;
        Some(match (by.is_empty(), self.approved_by_agent) {
            (true, _) => "approved".to_owned(),
            (false, true) => format!("approved by agent {by}"),
            (false, false) => format!("approved by {by}"),
        })
    }

    /// Path globs only fit a repository's memories: they are relative to its root.
    pub fn takes_paths(&self) -> bool {
        self.scope.starts_with("repo/")
    }
}

impl MemoryDetail {
    pub fn from_json(reply: &Value) -> Option<MemoryDetail> {
        let m = &reply["memory"];
        let a = &m["author"];
        let list = |key: &str| m[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        Some(MemoryDetail {
            id: m["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            machine: text_owned(m, "machine"),
            scope: text_owned(m, "scope"),
            title: text_owned(m, "title"),
            kind: text_owned(m, "kind"),
            status: text_owned(m, "status"),
            author: author(a["kind"].as_str().unwrap_or_default(), a["agent"].as_str().unwrap_or_default(), a["user"].as_str().unwrap_or_default()),
            score: m["score"].as_i64().unwrap_or_default(),
            updated_at: text_owned(m, "updated_at"),
            tags: list("tags"),
            paths: list("paths"),
            body: text_owned(m, "body"),
            approved_by: m["approved"].is_object().then(|| text_owned(&m["approved"], "by")),
            approved_by_agent: m["approved"]["kind"] == "agent",
            retired_reason: m["retired"]["reason"].as_str().map(str::to_owned),
            feedback: reply["feedback"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| FeedbackRow {
                    verdict: text_owned(f, "verdict"),
                    note: text_owned(f, "note"),
                    by: author(f["by_kind"].as_str().unwrap_or_default(), "", f["by"].as_str().unwrap_or_default()),
                    at: text_owned(f, "created_at"),
                })
                .collect(),
            revisions: reply["revisions"].as_u64().unwrap_or_default() as usize,
            cites: m["cites"].as_array().into_iter().flatten().map(|c| format!("{}:{}", text_owned(c, "path"), text_owned(c, "quote"))).collect(),
            stale: reply["stale"] == true,
            recalled_count: reply["recalled_count"].as_u64().unwrap_or_default(),
            last_recalled_at: reply["last_recalled_at"].as_str().map(str::to_owned),
        })
    }
}

/// Where a new memory can go: one per Drive project, each a scope on the machine the project is on. Drive lists what
/// exists, so the picker offers only real places: a repository, a workspace, the machine's `global` (its shared
/// project) and the person's own `user` scope (their personal project).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeChoice {
    pub scope: String,
    pub machine: String,
    /// The project's words: `acme/app`, `Workspace homelab`, `Yours`, `Everything on box`.
    pub label: String,
}

impl ScopeChoice {
    pub fn of(project: &Project) -> ScopeChoice {
        let (scope, label) = match project.kind {
            ProjectKind::Repo => (format!("repo/{}", project.name), project.name.clone()),
            ProjectKind::Workspace => {
                let key = project.name.strip_prefix("workspaces/").unwrap_or(&project.name);
                (format!("workspace/{key}"), format!("Workspace {key}"))
            }
            ProjectKind::Shared => ("global".to_owned(), format!("Everything on {}", project.machine)),
            ProjectKind::Personal => ("user".to_owned(), "Yours, about you".to_owned()),
        };
        ScopeChoice { scope, machine: project.machine.clone(), label }
    }

    /// The Select's value: a scope is only unique with its machine.
    pub fn key(&self) -> String {
        format!("{}\t{}", self.machine, self.scope)
    }

    pub fn takes_paths(&self) -> bool {
        self.scope.starts_with("repo/")
    }

    /// Only the person's own memories can be private: other scopes are for everyone who works there.
    pub fn takes_visibility(&self) -> bool {
        self.scope == "user"
    }
}

/// A choice per project, in Drive's order.
pub fn scope_choices(projects: &[Project]) -> Vec<ScopeChoice> {
    super::data::grouped(projects).into_iter().map(ScopeChoice::of).collect()
}

/// Where a shown memory can go. A move changes its scope on its own machine (`memory.edit {scope}`); a copy makes
/// a new memory with the same scope on another machine (`memory.copy {to}`), with a link back to the original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relocation {
    Move(ScopeChoice),
    Copy(String),
}

impl Relocation {
    /// The Select's value.
    pub fn key(&self) -> String {
        match self {
            Relocation::Move(place) => format!("move\t{}", place.key()),
            Relocation::Copy(machine) => format!("copy\t{machine}"),
        }
    }

    /// The op and its params. A move out of a repository drops the paths, which only fit one.
    pub fn params(&self, memory: &MemoryDetail) -> (&'static str, Value) {
        match self {
            Relocation::Move(place) => {
                let mut params = json!({ "id": memory.id, "scope": place.scope });
                if !memory.paths.is_empty() && !place.takes_paths() {
                    params["clear_paths"] = json!(true);
                }
                ("memory.edit", params)
            }
            Relocation::Copy(machine) => ("memory.copy", json!({ "id": memory.id, "to": machine })),
        }
    }
}

/// The moves (every other place on the memory's machine) then the copies (every other machine with a Drive project).
pub fn relocations(memory: &MemoryDetail, places: &[ScopeChoice]) -> Vec<Relocation> {
    let here = |place: &ScopeChoice| place.scope == memory.scope || (place.scope == "user" && memory.scope.starts_with("user/"));
    let moves = places.iter().filter(|p| p.machine == memory.machine && !here(p)).cloned().map(Relocation::Move);
    let mut machines: Vec<String> = places.iter().map(|p| p.machine.clone()).filter(|m| *m != memory.machine).collect();
    machines.sort();
    machines.dedup();
    moves.chain(machines.into_iter().map(Relocation::Copy)).collect()
}

/// What the memory form holds when the person saves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryDraft {
    pub title: String,
    pub kind: String,
    pub tags: Vec<String>,
    /// As typed: globs split by spaces, commas or lines.
    pub paths: String,
    /// As typed: one `PATH:QUOTE` a line.
    pub cites: String,
    pub body: String,
    /// A new memory's place: None while editing one, whose scope stays.
    pub place: Option<ScopeChoice>,
    pub private: bool,
}

impl MemoryDraft {
    pub fn of(memory: &MemoryDetail) -> MemoryDraft {
        MemoryDraft {
            title: memory.title.clone(),
            kind: memory.kind.clone(),
            tags: memory.tags.clone(),
            paths: memory.paths.join(" "),
            cites: memory.cites.join("\n"),
            body: memory.body.clone(),
            place: None,
            private: false,
        }
    }

    /// An empty form for a new memory in `place`.
    pub fn new_in(place: ScopeChoice) -> MemoryDraft {
        MemoryDraft { kind: "lesson".to_owned(), place: Some(place), ..MemoryDraft::default() }
    }
}

fn title_and_kind(draft: &MemoryDraft) -> Result<(&str, &str), String> {
    let title = draft.title.trim();
    let kind = draft.kind.trim();
    if title.is_empty() {
        return Err("A memory needs a title".to_owned());
    }
    if kind.is_empty() {
        return Err("A memory needs a kind: lesson, convention, hazard, fact or a word of your own".to_owned());
    }
    Ok((title, kind))
}

/// The `memory.add` a new memory's save makes. Err says what the form must fix first; the daemon checks the rest.
pub fn add_params(draft: &MemoryDraft) -> Result<Value, String> {
    let (title, kind) = title_and_kind(draft)?;
    let Some(place) = &draft.place else { return Err("Pick where the memory applies".to_owned()) };
    let mut params = json!({ "title": title, "kind": kind, "scope": place.scope, "machine": place.machine });
    if !draft.body.trim().is_empty() {
        params["body"] = json!(draft.body);
    }
    let paths = split_paths(&draft.paths);
    if !paths.is_empty() {
        if !place.takes_paths() {
            return Err(format!("Only a repository's memories have paths, and {} is not one", place.label));
        }
        params["paths"] = json!(paths);
    }
    let cites = split_cites(&draft.cites)?;
    if !cites.is_empty() {
        if !place.takes_paths() {
            return Err(format!("Only a repository's memories cite lines, and {} is not one", place.label));
        }
        params["cites"] = json!(cites);
    }
    if !draft.tags.is_empty() {
        params["tags"] = json!(draft.tags);
    }
    if draft.private && place.takes_visibility() {
        params["visibility"] = json!("private");
    }
    Ok(params)
}

/// The cites field's lines as `{path, quote}`, in order. A quote keeps its own colons and spaces: only the first colon
/// splits. Err names a line that is not `PATH:QUOTE`.
pub fn split_cites(text: &str) -> Result<Vec<Value>, String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| match line.split_once(':') {
            Some((path, quote)) if !path.trim().is_empty() && !quote.is_empty() => Ok(json!({ "path": path.trim(), "quote": quote })),
            _ => Err(format!("Each cite is PATH:QUOTE on its own line, and this one is not: {}", line.trim())),
        })
        .collect()
}

/// The globs of the paths field, in order, each once.
pub fn split_paths(text: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for glob in text.split(|c: char| c.is_whitespace() || c == ',').filter(|g| !g.is_empty()) {
        if !paths.iter().any(|p| p == glob) {
            paths.push(glob.to_owned());
        }
    }
    paths
}

/// The `memory.edit` a save makes, with only what changed: None when nothing did. Err says what the form must fix
/// first; the daemon checks the rest (lengths, secrets) and its refusal shows in the form.
pub fn edit_params(was: &MemoryDetail, draft: &MemoryDraft) -> Result<Option<Value>, String> {
    let (title, kind) = title_and_kind(draft)?;
    let mut params = serde_json::Map::new();
    if title != was.title {
        params.insert("title".into(), json!(title));
    }
    if kind != was.kind {
        params.insert("kind".into(), json!(kind));
    }
    if draft.body != was.body {
        params.insert("body".into(), json!(draft.body));
    }
    let paths = split_paths(&draft.paths);
    if paths != was.paths {
        if !paths.is_empty() && !was.takes_paths() {
            return Err(format!("Only a repository's memories have paths, and this one is {}", was.scope));
        }
        if paths.is_empty() {
            params.insert("clear_paths".into(), json!(true));
        } else {
            params.insert("paths".into(), json!(paths));
        }
    }
    let cites = split_cites(&draft.cites)?;
    if cites != split_cites(&was.cites.join("\n"))? {
        if cites.is_empty() {
            params.insert("clear_cites".into(), json!(true));
        } else if !was.takes_paths() {
            return Err(format!("Only a repository's memories cite lines, and this one is {}", was.scope));
        } else {
            params.insert("cites".into(), json!(cites));
        }
    }
    let change = crate::session_tags::diff(&was.tags, &draft.tags);
    if !change.add.is_empty() {
        params.insert("add_tag".into(), json!(change.add));
    }
    if !change.remove.is_empty() {
        params.insert("remove_tag".into(), json!(change.remove));
    }
    if params.is_empty() {
        return Ok(None);
    }
    params.insert("id".into(), json!(was.id));
    Ok(Some(Value::Object(params)))
}

/// Who wrote a memory, in words: the person, or the agent and the person it works for.
fn author(kind: &str, agent: &str, user: &str) -> String {
    match (kind, agent.is_empty(), user.is_empty()) {
        ("agent", true, true) => "an agent".to_owned(),
        ("agent", true, false) => format!("an agent for {user}"),
        ("agent", false, true) => agent.to_owned(),
        ("agent", false, false) => format!("{agent} for {user}"),
        (_, _, true) => "a person".to_owned(),
        _ => user.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn project(machine: &str, kind: ProjectKind, name: &str) -> Project {
        Project { id: format!("{machine}/drive/{name}"), machine: machine.into(), kind, name: name.into(), documents: 0, root: None }
    }

    #[test]
    fn a_repository_lists_from_every_machine_and_a_machines_own_project_from_that_machine() {
        assert_eq!(MemoryQuery::of(&project("box", ProjectKind::Repo, "hay-kot/ktrlr")), MemoryQuery { scope: "repo/hay-kot/ktrlr".into(), machine: None, mine: false });
        assert_eq!(MemoryQuery::of(&project("box", ProjectKind::Workspace, "workspaces/homelab")), MemoryQuery { scope: "workspace/homelab".into(), machine: Some("box".into()), mine: false });
        assert_eq!(MemoryQuery::of(&project("local", ProjectKind::Shared, "shared")), MemoryQuery { scope: "global".into(), machine: Some("local".into()), mine: false });
    }

    /// t-mnhmjz2t: the personal project lists the person's own memories from every machine, whichever machine's folder it is.
    #[test]
    fn a_personal_project_lists_the_users_own_memories_from_every_machine() {
        let mine = MemoryQuery { scope: String::new(), machine: None, mine: true };
        assert_eq!(MemoryQuery::of(&project("box", ProjectKind::Personal, "personal")), mine);
        assert_eq!(MemoryQuery::of(&project("local", ProjectKind::Personal, "personal")), mine);
        assert_eq!(mine.label(), "yours, every scope and machine");
    }

    #[test]
    fn rows_of_a_machine_that_did_not_answer_are_stale_and_its_error_is_kept() {
        let reply = json!({
            "memories": [
                { "id": "local/mem-a", "machine": "local", "scope": "repo/o/r", "title": "Fresh", "kind": "lesson", "author_kind": "human", "user": "sam", "score": 2, "updated_at": "2026-12-06T10:00:00Z" },
                { "id": "box/mem-b", "machine": "box", "scope": "repo/o/r", "title": "Cached", "kind": "hazard", "author_kind": "agent", "user": "sam", "score": -1, "updated_at": "2026-12-05T10:00:00Z" },
            ],
            "machines": [
                { "name": "local", "state": "connected" },
                { "name": "box", "state": "offline", "stale": true, "as_of": "2026-12-05T11:00:00Z", "error": "ssh: connect to host box: timed out" },
            ],
        });
        let list = MemoryList::from_json(&reply);
        assert_eq!(list.rows.iter().map(|r| (r.title.as_str(), r.stale, r.author.as_str(), r.score)).collect::<Vec<_>>(), [("Fresh", false, "sam", 2), ("Cached", true, "an agent for sam", -1)]);
        assert_eq!(list.unreachable, [("box".to_owned(), "ssh: connect to host box: timed out".to_owned())]);
    }

    #[test]
    fn a_shown_memory_names_its_agent_and_keeps_its_body() {
        let reply = json!({ "memory": { "id": "local/mem-a", "machine": "local", "scope": "repo/o/r", "title": "T", "body": "**Use** `just`", "kind": "lesson", "status": "active", "tags": ["build"], "paths": ["src/**"], "author": { "kind": "agent", "agent": "claude", "user": "sam" }, "score": 1, "updated_at": "2026-12-06T10:00:00Z" }, "links": [], "feedback": [], "revisions": 1 });
        let detail = MemoryDetail::from_json(&reply).unwrap();
        assert_eq!(
            (detail.author.as_str(), detail.body.as_str(), detail.tags.as_slice(), detail.paths.as_slice()),
            ("claude for sam", "**Use** `just`", &["build".to_owned()][..], &["src/**".to_owned()][..])
        );
    }

    fn detail(scope: &str) -> MemoryDetail {
        let reply = json!({ "memory": { "id": "box/mem-a", "machine": "box", "scope": scope, "title": "T", "body": "B", "kind": "lesson", "status": "active", "tags": ["build", "ci"], "paths": ["src/**"], "author": { "kind": "human", "user": "sam" }, "score": 0, "updated_at": "2026-12-06T10:00:00Z", "approved": { "at": "2026-12-06T11:00:00Z", "by": "sam" } } });
        MemoryDetail::from_json(&reply).unwrap()
    }

    #[test]
    fn an_edit_sends_only_what_changed_and_tags_as_adds_and_removes() {
        let was = detail("repo/o/r");
        assert_eq!(was.approved_by.as_deref(), Some("sam"), "the approval comes with the memory");
        assert_eq!(was.approval_text().as_deref(), Some("approved by sam"));
        let by_agent = MemoryDetail { approved_by: Some("s-1".into()), approved_by_agent: true, ..was.clone() };
        assert_eq!(by_agent.approval_text().as_deref(), Some("approved by agent s-1"));
        assert_eq!(MemoryDetail { approved_by: Some(String::new()), ..was.clone() }.approval_text().as_deref(), Some("approved"));
        assert_eq!(edit_params(&was, &MemoryDraft::of(&was)), Ok(None), "an untouched form writes nothing");
        let draft = MemoryDraft { title: " New ".into(), tags: vec!["Build".into(), "docs".into()], paths: "src/** , docs/*.md src/**".into(), ..MemoryDraft::of(&was) };
        assert_eq!(edit_params(&was, &draft), Ok(Some(json!({ "id": "box/mem-a", "title": "New", "paths": ["src/**", "docs/*.md"], "add_tag": ["docs"], "remove_tag": ["ci"] }))));
        let cleared = MemoryDraft { paths: "  ".into(), ..MemoryDraft::of(&was) };
        assert_eq!(edit_params(&was, &cleared), Ok(Some(json!({ "id": "box/mem-a", "clear_paths": true }))));
    }

    #[test]
    fn an_edit_needs_a_title_and_a_kind_and_paths_only_fit_a_repository() {
        let was = detail("repo/o/r");
        assert!(edit_params(&was, &MemoryDraft { title: " ".into(), ..MemoryDraft::of(&was) }).is_err());
        assert!(edit_params(&was, &MemoryDraft { kind: "".into(), ..MemoryDraft::of(&was) }).is_err());
        let global = MemoryDetail { paths: vec![], ..detail("global") };
        assert_eq!(edit_params(&global, &MemoryDraft { paths: "src/**".into(), ..MemoryDraft::of(&global) }), Err("Only a repository's memories have paths, and this one is global".to_owned()));
    }

    #[test]
    fn every_drive_project_is_a_place_for_a_new_memory_on_its_machine() {
        let projects = [
            project("box", ProjectKind::Repo, "acme/app"),
            project("local", ProjectKind::Workspace, "workspaces/homelab"),
            project("box", ProjectKind::Shared, "shared"),
            project("local", ProjectKind::Personal, "personal"),
        ];
        let choices = scope_choices(&projects);
        let places: Vec<(&str, &str)> = choices.iter().map(|c| (c.scope.as_str(), c.machine.as_str())).collect();
        for want in [("repo/acme/app", "box"), ("workspace/homelab", "local"), ("global", "box"), ("user", "local")] {
            assert!(places.contains(&want), "{want:?} in {places:?}");
        }
        let repo = choices.iter().find(|c| c.scope == "repo/acme/app").unwrap();
        assert!(repo.takes_paths() && !repo.takes_visibility());
        assert_ne!(repo.key(), ScopeChoice { machine: "local".into(), ..repo.clone() }.key(), "the same repository on two machines is two places");
    }

    #[test]
    fn a_new_memory_adds_on_its_places_machine_with_only_what_was_filled_in() {
        let repo = ScopeChoice::of(&project("box", ProjectKind::Repo, "acme/app"));
        let draft = MemoryDraft { title: " Build through just ".into(), paths: "src/**, src/**".into(), tags: vec!["build".into()], ..MemoryDraft::new_in(repo.clone()) };
        assert_eq!(add_params(&draft), Ok(json!({ "title": "Build through just", "kind": "lesson", "scope": "repo/acme/app", "machine": "box", "paths": ["src/**"], "tags": ["build"] })));
        let private_repo = MemoryDraft { title: "T".into(), private: true, ..MemoryDraft::new_in(repo) };
        assert!(add_params(&private_repo).unwrap().get("visibility").is_none(), "only the person's own memories can be private");

        let mine = ScopeChoice::of(&project("local", ProjectKind::Personal, "personal"));
        let draft = MemoryDraft { title: "Prefers hyphens".into(), body: "Never em-dashes.".into(), private: true, ..MemoryDraft::new_in(mine.clone()) };
        assert_eq!(add_params(&draft), Ok(json!({ "title": "Prefers hyphens", "kind": "lesson", "scope": "user", "machine": "local", "body": "Never em-dashes.", "visibility": "private" })));
        assert!(add_params(&MemoryDraft { title: "T".into(), paths: "src/**".into(), ..MemoryDraft::new_in(mine.clone()) }).is_err(), "paths only fit a repository");
        assert!(add_params(&MemoryDraft::new_in(mine)).is_err(), "a title first");
    }

    #[test]
    fn a_shown_memory_keeps_its_feedback_oldest_first() {
        let reply = json!({ "memory": { "id": "mem-a", "title": "T", "score": -1 }, "feedback": [
            { "id": "f1", "verdict": "accurate", "by_kind": "agent", "by": "sam", "created_at": "2026-12-06T10:00:00Z" },
            { "id": "f2", "verdict": "wrong", "note": "just moved", "by_kind": "human", "by": "sam", "created_at": "2026-12-07T10:00:00Z" },
        ] });
        let detail = MemoryDetail::from_json(&reply).unwrap();
        assert_eq!(detail.feedback.iter().map(|f| (f.verdict.as_str(), f.note.as_str(), f.by.as_str())).collect::<Vec<_>>(), [("accurate", "", "an agent for sam"), ("wrong", "just moved", "sam")]);
        assert_eq!(detail.feedback.iter().map(|f| verdict_weight(&f.verdict)).sum::<i64>(), detail.score);
    }

    #[test]
    fn revisions_list_newest_first_with_what_each_changed() {
        let reply = json!({ "revisions": [
            { "rev": 1, "by": "claude", "before": { "title": "Old", "body": "B" }, "created_at": "2026-12-06T10:00:00Z" },
            { "rev": 2, "by": "sam", "before": { "status": "active", "retired": null, "links_added": ["l1"], "links_removed": [] }, "created_at": "2026-12-07T10:00:00Z" },
        ] });
        let rows = RevisionRow::list_from_json(&reply);
        assert_eq!(
            rows.iter().map(|r| (r.rev, r.by.as_str(), r.changed.clone(), r.old_title.clone())).collect::<Vec<_>>(),
            [(2, "sam", vec!["links".to_owned(), "status".to_owned()], None), (1, "claude", vec!["body".to_owned(), "title".to_owned()], Some("Old".to_owned())),]
        );
    }

    #[test]
    fn a_memory_moves_to_another_scope_on_its_machine_and_copies_to_other_machines() {
        let projects = [
            project("local", ProjectKind::Repo, "acme/app"),
            project("local", ProjectKind::Repo, "acme/web"),
            project("local", ProjectKind::Personal, "personal"),
            project("box", ProjectKind::Repo, "acme/app"),
            project("box", ProjectKind::Shared, "shared"),
        ];
        let places = scope_choices(&projects);
        let memory = MemoryDetail { machine: "local".into(), ..detail("repo/acme/app") };
        let options = relocations(&memory, &places);
        let keys: Vec<String> = options
            .iter()
            .map(|o| match o {
                Relocation::Move(p) => format!("move {}", p.scope),
                Relocation::Copy(m) => format!("copy {m}"),
            })
            .collect();
        assert_eq!(keys, ["move repo/acme/web", "move user", "copy box"], "no move to where it is, and no move to another machine");

        let to_user = options.iter().find(|o| matches!(o, Relocation::Move(p) if p.scope == "user")).unwrap();
        assert_eq!(to_user.params(&memory), ("memory.edit", json!({ "id": "box/mem-a", "scope": "user", "clear_paths": true })), "paths only fit a repository");
        let to_web = options.iter().find(|o| matches!(o, Relocation::Move(p) if p.scope == "repo/acme/web")).unwrap();
        assert_eq!(to_web.params(&memory).1, json!({ "id": "box/mem-a", "scope": "repo/acme/web" }));
        assert_eq!(Relocation::Copy("box".into()).params(&memory), ("memory.copy", json!({ "id": "box/mem-a", "to": "box" })));

        let mine = MemoryDetail { machine: "local".into(), ..detail("user/sam") };
        assert!(!relocations(&mine, &places).iter().any(|o| matches!(o, Relocation::Move(p) if p.scope == "user")), "a memory of yours is already in your scope");
    }

    #[test]
    fn a_stale_memory_shows_its_cites_and_an_edit_replaces_or_clears_them() {
        let reply = json!({ "memory": { "id": "mem-a", "scope": "repo/o/r", "title": "T", "kind": "lesson", "cites": [{ "path": "build.md", "quote": "run: just" }] }, "stale": true });
        let was = MemoryDetail::from_json(&reply).unwrap();
        assert!(was.stale);
        assert_eq!(was.cites, ["build.md:run: just"]);
        assert_eq!(edit_params(&was, &MemoryDraft::of(&was)), Ok(None), "an untouched cite writes nothing");
        let fixed = MemoryDraft { cites: "build.md:run make\n\n".into(), ..MemoryDraft::of(&was) };
        assert_eq!(edit_params(&was, &fixed), Ok(Some(json!({ "id": "mem-a", "cites": [{ "path": "build.md", "quote": "run make" }] }))));
        assert_eq!(edit_params(&was, &MemoryDraft { cites: " ".into(), ..MemoryDraft::of(&was) }), Ok(Some(json!({ "id": "mem-a", "clear_cites": true }))));
        assert!(edit_params(&was, &MemoryDraft { cites: "no colon here".into(), ..MemoryDraft::of(&was) }).is_err());
        let row = MemoryList::from_json(&json!({ "memories": [{ "id": "mem-a", "stale": true }, { "id": "mem-b", "stale": null }] }));
        assert_eq!(row.rows.iter().map(|r| r.cites_stale).collect::<Vec<_>>(), [true, false]);
    }
}
