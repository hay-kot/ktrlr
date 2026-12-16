//! Reopening what a person closed (`tab.reopen`), and `tab.duplicate`, which rebuilds a live tab the same way: the window records a tab, a page tab or a stopped session as it
//! closes (`crate::closed_tabs`), and brings the newest back. A closed terminal is gone, so a reopened tab starts new
//! ones in their places: a session's through `session.open` by name, a plain one as a fresh shell in its folder.

use serde_json::{Value, json};

use super::start::Ask;
use super::{AppWindow, Program, Spawned};
use crate::closed_tabs::{self, Closed, ClosedTab, Respawn, SpaceRef};
use crate::layout::{Content, Node};
use crate::model::{self, Tab};
use gpui::*;

impl AppWindow {
    /// Records tab `id` before it closes, with how to start each of its terminals again. A window space's tab (a page's
    /// form, an inbox) is not recorded: its page tab is.
    pub(super) fn record_closed_tab(&mut self, id: &str) {
        let Some(space) = self.model.space_of(id).filter(|s| !s.is_window_space()) else { return };
        let Some(at) = space.tabs.iter().position(|t| t.id == id) else { return };
        let tab = &space.tabs[at];
        let entry = self.closed_tab(space, at, &tab.name, tab.root.clone());
        self.push_closed(Closed::Tab(entry));
    }

    /// Records one pane of a split as it closes, as a tab of its own: reopened, it comes back beside the tab it left.
    pub(super) fn record_closed_pane(&mut self, pane: &str) {
        let Some(space) = self.model.space_of(pane).filter(|s| !s.is_window_space()) else { return };
        let Some((at, node)) = space.tabs.iter().enumerate().find_map(|(i, t)| t.root.find(pane).map(|n| (i + 1, n.clone()))) else { return };
        let mut node = node;
        node.size = None;
        let root = Node::container("", crate::layout::Axis::Row, vec![node]);
        let entry = self.closed_tab(space, at, "", root);
        self.push_closed(Closed::Tab(entry));
    }

    /// Records every tab of a plain space as the space closes, so each comes back, the first one last closed.
    pub(super) fn record_closed_space(&mut self, id: &str) {
        let tabs: Vec<String> = self.model.space(id).filter(|s| !s.is_window_space()).map(|s| s.tabs.iter().rev().map(|t| t.id.clone()).collect()).unwrap_or_default();
        for tab in tabs {
            self.record_closed_tab(&tab);
        }
    }

    pub(super) fn record_closed_page(&mut self, tab: &crate::pages::PageTab, at: usize) {
        let key = super::tab_state_key(tab);
        // Only a tab of several keeps clicks of its own; a single kind's are its layout's and stay.
        let state = key.contains('@').then(|| std::fs::read_to_string(super::state_path(&key)).ok()).flatten();
        self.push_closed(Closed::Page { tab: tab.clone(), at, state });
    }

    pub(super) fn record_stopped_session(&mut self, id: &str) {
        self.push_closed(Closed::Session { id: id.to_owned() });
    }

    fn push_closed(&mut self, entry: Closed) {
        closed_tabs::push(&mut self.model.closed, entry);
        self.save_view();
    }

    fn closed_tab(&self, space: &model::Space, at: usize, name: &str, root: Node) -> ClosedTab {
        let session = self.session_item(&space.id).is_some();
        let terminals = model::addresses(&root)
            .into_iter()
            .map(|addr| {
                let again = if session { self.session_respawn(&space.id, &addr) } else { Respawn::Shell { folder: self.cwds.get(&addr).cloned().unwrap_or_else(|| space.folder.clone()) } };
                (addr, again)
            })
            .collect();
        let agents = if session { self.conversation_respawns(&space.id, &root) } else { Default::default() };
        ClosedTab {
            space: SpaceRef { id: space.id.clone(), name: space.name.clone(), folder: space.folder.clone(), machine: space.machine.clone(), session },
            at,
            name: name.to_owned(),
            root,
            terminals,
            agents,
        }
    }

    /// How a session's terminal starts again: its role and name from the daemon's row, else from its core labels. An agent starts again
    /// as its own program and on its own conversation, so a session with several agents brings back the one that closed.
    fn session_respawn(&self, session: &str, addr: &str) -> Respawn {
        let item = crate::sessions::agents::item(session);
        let row = item.as_ref().and_then(|item| item["terminals"].as_array()?.iter().find(|t| t["address"] == addr).cloned());
        let label = |key: &str| self.live.get(addr).and_then(|r| r["labels"].get(key)).and_then(Value::as_str).map(str::to_owned);
        let role = row.as_ref().and_then(|r| r["role"].as_str().map(str::to_owned)).or_else(|| label("ktrlr.role"));
        let name = row.as_ref().and_then(|r| r["name"].as_str().map(str::to_owned)).or_else(|| label("ktrlr.terminal"));
        let agent = item.as_ref().and_then(|item| crate::sessions::agents::named(item, name.as_deref()?).cloned());
        let program = agent.as_ref().and_then(|a| a["driver"].as_str().or(a["name"].as_str())).map(str::to_owned);
        let resume = agent.as_ref().and_then(|a| a["conversation"].as_str().map(str::to_owned)).or_else(|| label("ktrlr.agent_session"));
        Respawn::of_session_terminal(role.as_deref(), name.as_deref(), resume.as_deref(), program.as_deref())
    }

    /// How each agent whose conversation pane `root` holds starts again, by the agent's name.
    fn conversation_respawns(&self, session: &str, root: &Node) -> std::collections::BTreeMap<String, Respawn> {
        let item = crate::sessions::agents::item(session);
        root.panes()
            .into_iter()
            .filter_map(|n| match n.content() {
                Some(Content::View { view, props }) if view == crate::conversation_view::VIEW => crate::sessions::agents::of_pane(props),
                _ => None,
            })
            .filter_map(|agent| {
                let record = crate::sessions::agents::named(item.as_ref()?, agent)?;
                let program = record["driver"].as_str().unwrap_or(agent);
                Some((agent.to_owned(), Respawn::of_session_terminal(Some("agent"), Some(agent), record["conversation"].as_str(), Some(program))))
            })
            .collect()
    }

    /// `tab.reopen`: brings back the newest closed thing. An entry that can't come back (its session is gone, its page
    /// kind is off) is dropped and the next one is tried, as a browser skips a tab it can't restore.
    pub(super) fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let mut last_error = None;
        while !self.model.closed.is_empty() {
            let entry = self.model.closed.remove(0);
            self.save_view();
            match self.reopen(entry, window, cx) {
                Ok(answer) => return Ok(answer),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.unwrap_or_else(|| "nothing was closed".into()))
    }

    fn reopen(&mut self, entry: Closed, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        match entry {
            Closed::Page { tab, at, state } => self.reopen_page(tab, at, state, window, cx),
            Closed::Tab(tab) => {
                let answer = self.reopen_tab(tab, true, window, cx)?;
                self.sync_pane_views(window, cx);
                Ok(answer)
            }
            Closed::Session { id } => {
                let stopped = crate::daemon::with_sessions(|d| d.items.get(&id).map(|s| s["state"] == "stopped"));
                match stopped {
                    None => Err(format!("session {id} is gone")),
                    Some(false) => Err(format!("session {id} runs already")),
                    Some(true) => {
                        let reply = self.run_as("session.start", json!({ "id": id }), false, window, cx);
                        match reply.get("error").and_then(Value::as_str) {
                            Some(e) => Err(e.to_owned()),
                            None => Ok(json!({ "session": id })),
                        }
                    }
                }
            }
        }
    }

    fn reopen_page(&mut self, tab: crate::pages::PageTab, at: usize, state: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let kinds = crate::pages::kinds();
        let mut tabs = crate::pages::load(&kinds);
        self.remember_space(&mut tabs);
        let kind = tab.kind.clone();
        let id = tabs.reopen(tab, at, &kinds).ok_or_else(|| format!("the {kind} page is off"))?;
        if let (Some(state), Some(key)) = (state, tabs.get(&id).map(super::tab_state_key).filter(|k| k.contains('@'))) {
            let path = super::state_path(&key);
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, state);
        }
        crate::pages::save(&tabs);
        self.switch_layout(Some(&kind), window, cx);
        Ok(json!({ "page": id }))
    }

    /// Rebuilds a closed tab in its space, at its old place, with new terminals where the old ones were. A terminal that
    /// won't start leaves its pane out; a tab with no pane left fails with the first reason, or with `else_next` the next
    /// closed thing comes back instead.
    fn reopen_tab(&mut self, closed: ClosedTab, else_next: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let ClosedTab { space, at, name, root, terminals, agents } = closed;
        let on = space.machine.clone();
        self.require_document(on.as_deref())?;
        let session = self.session_item(&space.id);
        if session.is_none() && self.model.space(&space.id).is_none() && model::is_window_space(&space.id) {
            return Err("its page is closed".into());
        }
        if space.session && session.is_none() {
            return Err(format!("session {} is gone", space.id));
        }
        let mut root = root;
        let tab_id = self.model.fresh_id_on("tb", on.as_deref());
        closed_tabs::renumber(&mut root, &tab_id, &mut |n| crate::mirror::qualify(&self.model.fresh_id(if n.is_pane() { "p" } else { "s" }), on.as_deref()));
        let leaves: Vec<(String, String)> = root.terminals().iter().filter_map(|n| Some((n.id.clone(), n.terminal()?.to_owned()))).collect();
        // A conversation pane starts its agent again when the agent is closed: closing its pane ended it, and the daemon reopens its closed
        // record. An agent that runs, or that its stopped session keeps, shows in the pane as it is.
        let conversations: Vec<(String, String)> = root
            .panes()
            .into_iter()
            .filter_map(|n| match n.content() {
                Some(Content::View { view, props }) if view == crate::conversation_view::VIEW => Some((n.id.clone(), crate::sessions::agents::of_pane(props)?.to_owned())),
                _ => None,
            })
            .filter(|(_, agent)| {
                session.is_some() && crate::sessions::agents::item(&space.id).is_some_and(|item| crate::sessions::agents::named(&item, agent).is_some_and(|a| !crate::sessions::agents::is_open(a)))
            })
            .collect();
        // A tab closed before its conversation panes named their agent has no entry for the name they got since: the agent's program
        // reopens it, as a closed agent of that program comes back on its own conversation.
        let by_program = |agent: &str| {
            let item = crate::sessions::agents::item(&space.id)?;
            let program = crate::sessions::agents::named(&item, agent)?["driver"].as_str()?.to_owned();
            Some(Respawn::Session { terminal: "agent".into(), resume: None, agent: Some(program) })
        };
        let respawns = leaves
            .into_iter()
            .map(|(pane, old)| (pane, terminals.get(&old).cloned()))
            .chain(conversations.into_iter().map(|(pane, agent)| (pane, agents.get(&agent).cloned().or_else(|| by_program(&agent)))))
            .collect::<Vec<_>>();
        if respawns.is_empty() {
            return self.place_reopened(space, tab_id, at, name, root, Vec::new(), Vec::new());
        }
        let (mut panes, mut asks) = (Vec::new(), Vec::new());
        for (pane, again) in respawns {
            asks.push(match again {
                Some(Respawn::Session { terminal, resume, agent }) if session.is_some() => self.ask_session_again(&terminal, agent.as_deref(), resume.as_deref(), &space.id, &tab_id, on.as_deref()),
                Some(Respawn::Shell { folder }) => self.ask_terminal(Program::shell(), folder, true, &space.id, &tab_id, on.as_deref(), None, window)?,
                _ => self.ask_terminal(Program::shell(), space.folder.clone(), true, &space.id, &tab_id, on.as_deref(), None, window)?,
            });
            panes.push(pane);
        }
        Ok(self.start_terminals(&tab_id.clone(), asks, true, window, cx, move |this, started, window, cx| match this.place_reopened(space, tab_id, at, name, root, panes, started) {
            Err(_) if else_next && !this.model.closed.is_empty() => this.reopen_closed(window, cx),
            r => r,
        }))
    }

    /// Puts a reopened tab back with what started in its `panes`.
    #[allow(clippy::too_many_arguments)]
    fn place_reopened(&mut self, space: SpaceRef, tab_id: String, at: usize, name: String, mut root: Node, panes: Vec<String>, started: Vec<Result<Spawned, String>>) -> Result<Value, String> {
        let session = self.session_item(&space.id);
        let mut first_error = None;
        for (pane, started) in panes.into_iter().zip(started) {
            let content = match started {
                Ok(Spawned::Terminal(addr, _)) => Content::Terminal { terminal: addr },
                Ok(Spawned::Conversation { agent, .. }) => self.conversation_content(&space.id, &agent),
                Err(e) => {
                    first_error.get_or_insert(e);
                    root.remove(&pane);
                    continue;
                }
            };
            if let Some(node) = root.find_mut(&pane) {
                node.set_content(content);
            }
        }
        let Some(focused) = root.panes().first().map(|n| n.id.clone()) else {
            return Err(first_error.unwrap_or_else(|| "the tab had nothing to open".into()));
        };
        let tab = Tab { id: tab_id.clone(), name, root, focused: Some(focused), before: Vec::new(), zoomed: None, settled: None, unseen: false, rest: Default::default() };
        let folder = space.folder.clone();
        match (self.model.space(&space.id).is_some(), session) {
            (true, _) => {
                self.model.place_tab(&space.id, tab, &folder, true);
            }
            (false, Some(session_name)) => self.model.add_space(&space.id, &session_name, &folder, tab),
            (false, None) if model::plain_terminals_machine(&space.id).is_some() => {
                self.model.place_tab(&space.id, tab, &folder, true);
            }
            (false, None) => {
                self.model.add_space(&space.id, &space.name, &folder, tab);
                if let Some(p) = self.model.space_mut(&space.id) {
                    p.machine = space.machine.clone();
                }
                self.model.order_spaces();
            }
        }
        self.model.move_tab(&tab_id, at + 1);
        self.model.select_tab(&tab_id);
        Ok(json!({ "space": space.id, "tab": tab_id }))
    }

    /// `tab.duplicate`: a copy of a live tab right after it, rebuilt as a reopened tab is, so its terminals start new.
    pub(super) fn duplicate_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let space = self.model.space_of(id).filter(|s| !s.is_window_space()).ok_or_else(|| format!("no tab {id:?} to duplicate"))?;
        let at = space.tabs.iter().position(|t| t.id == id).ok_or_else(|| format!("no tab {id:?}"))?;
        let tab = &space.tabs[at];
        let mut copy = self.closed_tab(space, at + 1, &tab.name, tab.root.clone());
        copy.terminals = std::mem::take(&mut copy.terminals).into_iter().map(|(addr, again)| (addr, again.fresh())).collect();
        self.reopen_tab(copy, false, window, cx)
    }

    /// A session's terminal again, by name; a launch terminal the session no longer has starts as a shell. `agent` is the program of an
    /// agent to start and `resume` its conversation to continue; the daemon starts a new one when it cannot.
    fn ask_session_again(&self, terminal: &str, agent: Option<&str>, resume: Option<&str>, session: &str, tab: &str, on: Option<&str>) -> Ask {
        let program = |name: &str| Program {
            argv: None,
            env: Default::default(),
            name: name.to_owned(),
            role: if name == "agent" { "agent" } else { "shell" },
            agent: agent.filter(|_| name == "agent").map(str::to_owned),
            prompted: false,
        };
        let mut ask = self.ask_in_session(program(terminal), session, tab, on, None, resume);
        if !matches!(terminal, "agent" | "shell")
            && let Ask::Session { otherwise, .. } = &mut ask
            && let Ask::Session { params, .. } = self.ask_in_session(program("shell"), session, tab, on, None, None)
        {
            *otherwise = Some(params);
        }
        ask
    }
}
