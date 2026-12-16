//! What `tab.reopen` brings back: the tabs, page tabs and sessions a person closed, newest first. Screen view state,
//! saved in view.json with the rest of `mirror::View`, so it survives a restart.
//!
//! A closed terminal is gone (`tab.close` kills it), so an entry keeps what starts a new one in its place: a session's
//! terminal by its name, a plain shell by its folder. Every entry keeps its space's id and machine, so a remote
//! session's tab reopens on its machine.

use crate::layout::Node;
use crate::pages::PageTab;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How many closed things the history keeps, as browsers keep a short list.
pub const KEEP: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Closed {
    /// A top-bar page tab, at its index in the bar, with its layout clicks (`layouts/.state/<key>.json`) when it had its own.
    Page {
        tab: PageTab,
        at: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<String>,
    },
    /// A tab of a space (a session, a chat or plain terminals), at its index among the space's tabs.
    Tab(ClosedTab),
    /// A session or chat that was stopped: `session.start` brings it back, its agent resuming where it can.
    Session { id: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedTab {
    pub space: SpaceRef,
    pub at: usize,
    pub name: String,
    /// The split tree as it was, terminal addresses and all; `terminals` says how to start each one again.
    pub root: Node,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terminals: BTreeMap<String, Respawn>,
    /// How to start each agent whose conversation pane the tab holds, by the agent's name: a conversation pane has no terminal to key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, Respawn>,
}

/// The space a closed tab goes back to, with what makes it again when it closed with the tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpaceRef {
    pub id: String,
    pub name: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// A daemon session's or chat's space: it reopens only while the session is there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session: bool,
}

/// How to start a closed terminal again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "start", rename_all = "snake_case")]
pub enum Respawn {
    /// One of a daemon session's terminals, by what `session.open` takes: `agent`, `shell`, or a launch terminal's name.
    /// `resume` is the agent's conversation id, when it had one.
    Session {
        terminal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<String>,
        /// The agent program an agent starts as (`pi`): the daemon reopens that program's closed agent of the session, so a session with
        /// several agents brings back the one that closed. None: the session's default agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// A plain terminal: a fresh shell in the folder it was in. An agent started there is not run again: its first
    /// message would go out a second time.
    Shell { folder: String },
}

impl Respawn {
    /// What starts a session terminal again: its role, its name in the session, and for an agent its conversation id and program. A
    /// shell's name (`shell`, `shell-2`) asks for a new shell; any other name is a launch terminal's.
    pub fn of_session_terminal(role: Option<&str>, name: Option<&str>, resume: Option<&str>, agent: Option<&str>) -> Respawn {
        let terminal = match (role, name) {
            (Some("agent"), _) => "agent".to_owned(),
            (_, Some(name)) if !is_shell_name(name) => name.to_owned(),
            _ => "shell".to_owned(),
        };
        let resume = resume.filter(|_| terminal == "agent").filter(|id| !id.is_empty()).map(str::to_owned);
        let agent = agent.filter(|_| terminal == "agent").filter(|program| !program.is_empty()).map(str::to_owned);
        Respawn::Session { terminal, resume, agent }
    }

    /// The same start with no conversation to continue, for a copy of a tab whose agent still runs: two agents on one
    /// conversation would write over each other's transcript.
    pub fn fresh(self) -> Respawn {
        match self {
            Respawn::Session { terminal, agent, .. } => Respawn::Session { terminal, resume: None, agent },
            shell => shell,
        }
    }
}

/// `shell` and the names `session.open` makes unique from it (`shell-2`).
fn is_shell_name(name: &str) -> bool {
    name == "shell" || name.strip_prefix("shell-").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Puts `entry` at the front, keeping `KEEP`.
pub fn push(list: &mut Vec<Closed>, entry: Closed) {
    list.insert(0, entry);
    list.truncate(KEEP);
}

/// Gives every node of a reopened tree a new id, so it never meets the closed one's in a document that still has it
/// (another screen, a slow sync). The root takes `root_id`: a tab's root id is the tab's.
pub fn renumber(root: &mut Node, root_id: &str, fresh: &mut impl FnMut(&Node) -> String) {
    fn walk(node: &mut Node, fresh: &mut impl FnMut(&Node) -> String) {
        node.id = fresh(node);
        if let Some(children) = node.children_mut() {
            for child in children {
                walk(child, fresh);
            }
        }
    }
    walk(root, fresh);
    root.id = root_id.to_owned();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Axis, Content};

    fn term(id: &str, addr: &str) -> Node {
        Node::block(id, Content::Terminal { terminal: addr.into() })
    }

    #[test]
    fn the_newest_comes_first_and_the_list_keeps_twenty() {
        let mut list = Vec::new();
        for i in 0..25 {
            push(&mut list, Closed::Session { id: format!("s-{i}") });
        }
        assert_eq!(list.len(), KEEP);
        assert_eq!(list[0], Closed::Session { id: "s-24".into() });
        assert_eq!(list[KEEP - 1], Closed::Session { id: "s-5".into() });
    }

    #[test]
    fn a_session_terminal_starts_again_by_its_role_and_name() {
        let again = |role, name, resume, agent| Respawn::of_session_terminal(role, name, resume, agent);
        let session = |terminal: &str, resume: Option<&str>, agent: Option<&str>| Respawn::Session { terminal: terminal.into(), resume: resume.map(Into::into), agent: agent.map(Into::into) };
        assert_eq!(again(Some("agent"), Some("claude"), Some("c-1"), Some("claude")), session("agent", Some("c-1"), Some("claude")));
        assert_eq!(again(Some("agent"), Some("pi-2"), Some(""), Some("pi")), session("agent", None, Some("pi")));
        assert_eq!(again(Some("shell"), Some("shell-3"), None, None), session("shell", None, None));
        assert_eq!(again(Some("shell"), Some("server"), Some("x"), Some("pi")), session("server", None, None), "only an agent resumes and names a program");
        assert_eq!(again(None, None, None, None), session("shell", None, None));
        assert_eq!(again(Some("agent"), Some("claude"), Some("c-1"), Some("claude")).fresh(), session("agent", None, Some("claude")), "a copy starts its own conversation");
        let shell = Respawn::Shell { folder: "/w".into() };
        assert_eq!(shell.clone().fresh(), shell);
        assert!(!is_shell_name("shell-"));
        assert!(!is_shell_name("shellfish"));
    }

    #[test]
    fn a_reopened_tree_gets_new_ids_and_the_tab_id_at_its_root() {
        let mut root = Node::container("tb-old", Axis::Row, vec![term("p1", "t1"), Node::container("s1", Axis::Column, vec![term("p2", "t2"), term("p3", "t3")])]);
        let mut n = 0;
        renumber(&mut root, "tb-new", &mut |_| {
            n += 1;
            format!("n{n}")
        });
        assert_eq!(root.id, "tb-new");
        let ids: Vec<&str> = root.walk().iter().map(|n| n.id.as_str()).collect();
        assert!(ids.iter().all(|id| !["tb-old", "p1", "s1", "p2", "p3"].contains(id)), "{ids:?}");
        assert_eq!(crate::model::addresses(&root), ["t1", "t2", "t3"], "the tree keeps its shape and order");
    }

    #[test]
    fn entries_round_trip_through_json() {
        let tab = Closed::Tab(ClosedTab {
            space: SpaceRef { id: "box/s-1".into(), name: "app".into(), folder: "/r/app".into(), machine: Some("box".into()), session: true },
            at: 2,
            name: "review".into(),
            root: Node::container("tb", Axis::Row, vec![term("p1", "box/t1")]),
            terminals: BTreeMap::from([("box/t1".to_owned(), Respawn::Session { terminal: "agent".into(), resume: Some("c-9".into()), agent: Some("pi".into()) })]),
            agents: BTreeMap::from([("claude".to_owned(), Respawn::Session { terminal: "agent".into(), resume: None, agent: Some("claude".into()) })]),
        });
        let page = Closed::Page { tab: PageTab { id: "tasks-2".into(), kind: "tasks".into(), ..PageTab::default() }, at: 1, state: Some("{}".into()) };
        let list = vec![tab, page, Closed::Session { id: "box/c-1".into() }];
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Closed>>(&text).unwrap(), list);
    }
}
