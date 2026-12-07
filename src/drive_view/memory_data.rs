//! The memories a Drive project's Memories page lists (`memory.list`) and the one it shows
//! (`memory.show`), as the page needs them. A project names a memory scope: a repository's
//! memories are the same on every machine, so the page lists them from all; a workspace's and the
//! shared project's belong to their machine (`global` is everything on that machine). The
//! personal project names no scope: it lists the person's own memories, every scope, every machine.

use serde_json::Value;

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
            ProjectKind::Repo => MemoryQuery {
                scope: format!("repo/{}", project.name),
                machine: None,
                mine: false,
            },
            ProjectKind::Workspace => {
                let key = project
                    .name
                    .strip_prefix("workspaces/")
                    .unwrap_or(&project.name);
                MemoryQuery {
                    scope: format!("workspace/{key}"),
                    machine: Some(project.machine.clone()),
                    mine: false,
                }
            }
            ProjectKind::Shared => MemoryQuery {
                scope: "global".to_owned(),
                machine: Some(project.machine.clone()),
                mine: false,
            },
            // Every machine's personal project lists the same memories: they follow the person, not the folder.
            ProjectKind::Personal => MemoryQuery {
                scope: String::new(),
                machine: None,
                mine: true,
            },
        }
    }

    /// What the page names as the list's reach: the scope, or for the person's own list where it comes from.
    pub fn label(&self) -> String {
        if self.mine {
            "yours, every scope and machine".to_owned()
        } else {
            self.scope.clone()
        }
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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryList {
    pub rows: Vec<MemoryRow>,
    /// Machines that gave no live rows, with why.
    pub unreachable: Vec<(String, String)>,
}

impl MemoryList {
    pub fn from_json(reply: &Value) -> MemoryList {
        let machines = reply["machines"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let stale = |machine: &str| {
            machines
                .iter()
                .any(|m| m["name"] == machine && m["stale"] == true)
        };
        let rows = reply["memories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let machine = text(m, "machine");
                Some(MemoryRow {
                    id: m["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
                    stale: stale(&machine),
                    machine,
                    scope: text(m, "scope"),
                    title: text(m, "title"),
                    kind: text(m, "kind"),
                    author: author(
                        m["author_kind"].as_str().unwrap_or_default(),
                        "",
                        m["user"].as_str().unwrap_or_default(),
                    ),
                    score: m["score"].as_i64().unwrap_or_default(),
                    updated_at: text(m, "updated_at"),
                })
            })
            .collect();
        let unreachable = machines
            .iter()
            .filter_map(|m| {
                Some((
                    m["name"].as_str()?.to_owned(),
                    m["error"].as_str().filter(|e| !e.is_empty())?.to_owned(),
                ))
            })
            .collect();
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
}

impl MemoryDetail {
    pub fn from_json(reply: &Value) -> Option<MemoryDetail> {
        let m = &reply["memory"];
        let a = &m["author"];
        let list = |key: &str| {
            m[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        Some(MemoryDetail {
            id: m["id"].as_str().filter(|s| !s.is_empty())?.to_owned(),
            machine: text(m, "machine"),
            scope: text(m, "scope"),
            title: text(m, "title"),
            kind: text(m, "kind"),
            status: text(m, "status"),
            author: author(
                a["kind"].as_str().unwrap_or_default(),
                a["agent"].as_str().unwrap_or_default(),
                a["user"].as_str().unwrap_or_default(),
            ),
            score: m["score"].as_i64().unwrap_or_default(),
            updated_at: text(m, "updated_at"),
            tags: list("tags"),
            paths: list("paths"),
            body: text(m, "body"),
        })
    }
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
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
        Project {
            id: format!("{machine}/drive/{name}"),
            machine: machine.into(),
            kind,
            name: name.into(),
            documents: 0,
            root: None,
        }
    }

    #[test]
    fn a_repository_lists_from_every_machine_and_a_machines_own_project_from_that_machine() {
        assert_eq!(
            MemoryQuery::of(&project("box", ProjectKind::Repo, "hay-kot/ktrlr")),
            MemoryQuery {
                scope: "repo/hay-kot/ktrlr".into(),
                machine: None,
                mine: false
            }
        );
        assert_eq!(
            MemoryQuery::of(&project(
                "box",
                ProjectKind::Workspace,
                "workspaces/homelab"
            )),
            MemoryQuery {
                scope: "workspace/homelab".into(),
                machine: Some("box".into()),
                mine: false
            }
        );
        assert_eq!(
            MemoryQuery::of(&project("local", ProjectKind::Shared, "shared")),
            MemoryQuery {
                scope: "global".into(),
                machine: Some("local".into()),
                mine: false
            }
        );
    }

    /// t-mnhmjz2t: the personal project lists the person's own memories from every machine, whichever machine's folder it is.
    #[test]
    fn a_personal_project_lists_the_users_own_memories_from_every_machine() {
        let mine = MemoryQuery {
            scope: String::new(),
            machine: None,
            mine: true,
        };
        assert_eq!(
            MemoryQuery::of(&project("box", ProjectKind::Personal, "personal")),
            mine
        );
        assert_eq!(
            MemoryQuery::of(&project("local", ProjectKind::Personal, "personal")),
            mine
        );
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
        assert_eq!(
            list.rows
                .iter()
                .map(|r| (r.title.as_str(), r.stale, r.author.as_str(), r.score))
                .collect::<Vec<_>>(),
            [
                ("Fresh", false, "sam", 2),
                ("Cached", true, "an agent for sam", -1)
            ]
        );
        assert_eq!(
            list.unreachable,
            [(
                "box".to_owned(),
                "ssh: connect to host box: timed out".to_owned()
            )]
        );
    }

    #[test]
    fn a_shown_memory_names_its_agent_and_keeps_its_body() {
        let reply = json!({ "memory": { "id": "local/mem-a", "machine": "local", "scope": "repo/o/r", "title": "T", "body": "**Use** `just`", "kind": "lesson", "status": "active", "tags": ["build"], "paths": ["src/**"], "author": { "kind": "agent", "agent": "claude", "user": "sam" }, "score": 1, "updated_at": "2026-12-06T10:00:00Z" }, "links": [], "feedback": [], "revisions": 1 });
        let detail = MemoryDetail::from_json(&reply).unwrap();
        assert_eq!(
            (
                detail.author.as_str(),
                detail.body.as_str(),
                detail.tags.as_slice(),
                detail.paths.as_slice()
            ),
            (
                "claude for sam",
                "**Use** `just`",
                &["build".to_owned()][..],
                &["src/**".to_owned()][..]
            )
        );
    }
}
