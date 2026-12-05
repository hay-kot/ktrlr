//! Coding sessions as the sidebar tree shows them: machine > repo > session >
//! terminal. The ktrl daemon's sessions come first (`DaemonSessions`); a space
//! that holds no daemon session still shows as one (`ModelSessions`), so plain
//! terminals keep their place in the tree.

pub mod notify;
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
    pub terminals: Vec<SessionTerminal>,
}

/// Where a daemon session keeps its color: a client prop, namespaced per
/// the daemon's props rule, so it travels with the session to every machine.
pub const COLOR_PROP: &str = "ktrlr.color";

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
    /// The title its program set.
    pub title: Option<String>,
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

impl SessionSource for DaemonSessions<'_> {
    fn sessions(&self) -> Vec<Session> {
        let m = self.model;
        self.items
            .values()
            .map(|item| {
                let text = |v: &serde_json::Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let id = text(&item["id"]).unwrap_or_default();
                let active = m.active.as_deref() == Some(id.as_str());
                let terminals: Vec<SessionTerminal> = item["terminals"]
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
                        Some(SessionTerminal {
                            focused: active && pane.is_some() && self.focused_pane == pane.as_deref(),
                            pane: pane.unwrap_or_else(|| address.clone()),
                            label: text(&t["name"]).unwrap_or_else(|| address.clone()),
                            address,
                            status,
                            agent,
                            icon,
                        })
                    })
                    .collect();
                let path = text(&item["path"]).unwrap_or_default();
                let common = terminals.iter().find_map(|t| m.folder_info.get(&t.address)).and_then(|f| f.repo.clone()).unwrap_or_else(|| format!("{}/.git", path.trim_end_matches('/')));
                let repo = match text(&item["repo"]) {
                    Some(slug) => Some(Repo { key: slug.clone(), name: slug }),
                    None => (text(&item["remote"]).is_some() || m.folder_info.values().any(|f| f.repo.as_deref() == Some(common.as_str())))
                        .then(|| Repo { name: repo_name(&common), key: common }),
                };
                let color = text(&item["props"][COLOR_PROP]);
                Session { id, machine: None, repo, name: text(&item["name"]).unwrap_or_default(), branch: text(&item["branch"]), active, color, terminals }
            })
            .collect()
    }
}

/// A daemon status word as the tree's `&'static str`.
fn static_status(word: Option<&str>) -> Option<&'static str> {
    match word? {
        "blocked" => Some("blocked"),
        "done" => Some("done"),
        "working" => Some("working"),
        "idle" => Some("idle"),
        _ => None,
    }
}

/// Sessions from the window's spaces.
pub struct ModelSessions<'a> {
    pub model: &'a Model,
    pub home: &'a str,
    /// What the window knows about each terminal, by address.
    pub facts: &'a HashMap<String, TerminalFacts>,
    /// The pane with the keyboard, when it is in a tab.
    pub focused_pane: Option<&'a str>,
}

impl SessionSource for ModelSessions<'_> {
    fn sessions(&self) -> Vec<Session> {
        let m = self.model;
        m.spaces
            .iter()
            .filter(|space| !space.holds_plain_terminals())
            .map(|space| {
                let active = m.active.as_deref() == Some(space.id.as_str());
                let mut terminals = Vec::new();
                for tab in &space.tabs {
                    for node in tab.root.terminals() {
                        let Some(address) = node.terminal().filter(|a| !a.is_empty()) else { continue };
                        let status = m.status(address);
                        // A settled tab is put away: it shows again when an agent in it needs the person.
                        if tab.settled.is_some() && status != Some("blocked") {
                            continue;
                        }
                        let facts = self.facts.get(address).cloned().unwrap_or_default();
                        let program = facts.program.as_ref();
                        let text = |k: &str| program.and_then(|p| p.get(k)).and_then(serde_json::Value::as_str).map(str::to_owned);
                        let agent = status.is_some() || program.and_then(|p| p.get("agent")).and_then(serde_json::Value::as_bool) == Some(true);
                        // An agent goes by its program ("claude"), a shell by what its program titled it.
                        let named = if agent { [text("key"), facts.title] } else { [facts.title, text("key")] };
                        // A tab named for its one terminal ("ui", "api") names that terminal too.
                        let tab_name = (!tab.name.is_empty() && tab.root.terminals().len() == 1).then(|| tab.name.clone());
                        let named = named.map(|n| n.filter(|n| n != address));
                        let label = [node.title.clone(), tab_name]
                            .into_iter()
                            .chain(named)
                            .flatten()
                            .map(|s| s.trim().to_owned())
                            .find(|s| !s.is_empty())
                            .unwrap_or_else(|| if agent { "agent" } else { "terminal" }.into());
                        let tint = program.and_then(|p| p.get("tint")).and_then(serde_json::Value::as_bool).unwrap_or(true);
                        terminals.push(SessionTerminal {
                            address: address.to_owned(),
                            pane: node.id.clone(),
                            label,
                            status,
                            focused: active && self.focused_pane == Some(node.id.as_str()),
                            agent,
                            icon: text("icon").filter(|_| agent).map(|icon| (icon, tint)),
                        });
                    }
                }
                let first = terminals.first().and_then(|t| m.folder_info.get(&t.address));
                Session {
                    id: space.id.clone(),
                    machine: space.machine.clone(),
                    repo: first.and_then(|f| {
                        let common = f.repo.as_deref()?;
                        Some(match f.origin.as_deref().and_then(origin_slug) {
                            Some(slug) => Repo { key: slug.clone(), name: slug },
                            None => Repo { key: common.to_owned(), name: repo_name(common) },
                        })
                    }),
                    name: m.space_name(space, self.home),
                    branch: first.and_then(|f| f.branch.clone()),
                    active,
                    color: None,
                    terminals,
                }
            })
            .collect()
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
    fn spaces_become_sessions_with_their_terminals_and_repo() {
        let mut m = Model::default();
        let mut tab = Tab::with_pane("tab1", "", Node::block("p1", Content::Terminal { terminal: "t1".into() }));
        tab.root = Node::container("tab1", Axis::Row, vec![
            Node::block("p1", Content::Terminal { terminal: "t1".into() }),
            Node::block("p2", Content::Terminal { terminal: "t2".into() }),
        ]);
        m.add_space("s1", "", "/src/ktrlr", tab);
        m.folder_info.insert("t1".into(), FolderInfo { top: "/src/ktrlr-wt".into(), branch: Some("feat/x".into()), repo: Some("/src/ktrlr/.git".into()), origin: Some("git@github.com:hay-kot/ktrlr.git".into()) });
        m.agents.insert("t1".into(), Agent { word: Some("blocked".into()), app: Some("claude".into()), seen: true, turn: 0, seen_turn: None, seq: 1, since: 0 });
        let claude = serde_json::json!({ "key": "claude", "icon": "icons/claude.svg", "tint": false, "agent": true });
        let facts = HashMap::from([
            ("t1".to_owned(), TerminalFacts { title: Some("✳ Fix the tree".into()), program: Some(claude) }),
            ("t2".to_owned(), TerminalFacts { title: Some("zsh".into()), program: None }),
        ]);
        let sessions = ModelSessions { model: &m, home: "/home/me", facts: &facts, focused_pane: Some("p2") }.sessions();
        let [s] = sessions.as_slice() else { panic!("{sessions:?}") };
        assert_eq!(s.repo, Some(Repo { key: "hay-kot/ktrlr".into(), name: "hay-kot/ktrlr".into() }));
        assert_eq!(s.terminals[0].icon, Some(("icons/claude.svg".into(), false)));
        assert!(s.terminals[0].agent && !s.terminals[1].agent && s.terminals[1].icon.is_none());
        assert_eq!(s.branch.as_deref(), Some("feat/x"));
        assert!(s.active);
        let labels: Vec<_> = s.terminals.iter().map(|t| (t.label.as_str(), t.status, t.focused)).collect();
        assert_eq!(labels, [("claude", Some("blocked"), false), ("zsh", None, true)]);
        assert_eq!(s.status(), Some("blocked"));
    }

    #[test]
    fn a_shell_goes_by_its_tab_name_never_its_address() {
        let mut m = Model::default();
        m.add_space("s1", "", "/w", Tab::with_pane("tab1", "ui", Node::block("p1", Content::Terminal { terminal: "t1".into() })));
        let other = Tab::with_pane("tab2", "", Node::block("p2", Content::Terminal { terminal: "t2".into() }));
        m.space_mut("s1").unwrap().tabs.push(other);
        let facts = HashMap::from([("t2".to_owned(), TerminalFacts { title: Some("t2".into()), program: Some(serde_json::json!({ "key": "zsh" })) })]);
        let sessions = ModelSessions { model: &m, home: "/home/me", facts: &facts, focused_pane: None }.sessions();
        let labels: Vec<_> = sessions[0].terminals.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["ui", "zsh"]);
    }

    #[test]
    fn daemon_sessions_use_the_window_status_and_panes() {
        let mut m = Model::default();
        m.add_space("s-1", "", "/r/app", Tab::with_pane("s-1:claude", "", Node::block("p1", Content::Terminal { terminal: "t1".into() })));
        m.folder_info.insert("t1".into(), FolderInfo { top: "/r/app".into(), branch: Some("main".into()), repo: Some("/r/app/.git".into()), origin: None });
        m.agents.insert("t1".into(), Agent { word: Some("idle".into()), app: Some("claude".into()), seen: true, turn: 2, seen_turn: Some(2), seq: 1, since: 0 });
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), serde_json::json!({"id": "s-1", "name": "fix menu", "state": "active", "remote": "git@github.com:a/app.git", "repo": "a/app", "path": "/r/app", "branch": "feat/x",
                "terminals": [{"name": "claude", "role": "agent", "address": "t1", "status": "done"}, {"name": "shell", "role": "shell", "address": "t2", "status": null}]})),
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
        let items = std::collections::BTreeMap::from([
            ("s-1".to_owned(), item("s-1", serde_json::json!({ COLOR_PROP: "ansi5" }))),
            ("s-2".to_owned(), item("s-2", serde_json::json!({}))),
        ]);
        let facts = HashMap::new();
        let colors: Vec<_> = DaemonSessions { items: &items, model: &m, facts: &facts, focused_pane: None }.sessions().into_iter().map(|s| s.color).collect();
        assert_eq!(colors, [Some("ansi5".to_owned()), None]);
    }

    #[test]
    fn rollup_takes_what_needs_the_person_most() {
        assert_eq!(rollup([Some("idle"), None, Some("working")]), Some("working"));
        assert_eq!(rollup([Some("done"), Some("blocked"), Some("working")]), Some("blocked"));
        assert_eq!(rollup([None, None]), None);
    }
}
