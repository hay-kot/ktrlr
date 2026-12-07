//! The app's shared world, the same for every layout: spaces, each with
//! tabs (named pieces of work), each tab holding its terminals and
//! how they're split. Plus which pane has focus and agent attention (done vs
//! seen) with Ktrlr's rollup. Pure data; the window drives it.

use crate::layout::{Axis, Content, Node};
use crate::status::AgentStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// A named piece of work in a space: its terminals and how they're split.
#[derive(Clone, Debug)]
pub struct Tab {
    pub id: String,
    pub name: String,
    /// The arrangement: a row/column tree of terminal blocks. Its id is the tab's.
    pub root: Node,
    pub focused: Option<String>,
    /// Panes focused before, most recent last: closing the focused pane goes back.
    pub before: Vec<String>,
    pub zoomed: Option<String>,
    /// Put away (ms since the epoch): out of the lists, still running. Comes
    /// back when it's shown or one of its agents needs the person.
    pub settled: Option<u64>,
    /// Something opened in it (drive.show) that this screen has not shown yet.
    /// Screen-only: never written to the core document.
    pub unseen: bool,
    /// Fields of its document entry this build doesn't read (a newer build's),
    /// written back as they were.
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// A place to work, plus the folder its new terminals start in.
#[derive(Clone, Debug)]
pub struct Space {
    pub id: String,
    /// The name someone gave it; empty: named after where its first
    /// terminal is (Ktrlr's way, `Model::space_name`).
    pub name: String,
    pub folder: String,
    /// The machine its terminals run on (`hc machine ls`); None: this one.
    pub machine: Option<String>,
    pub tabs: Vec<Tab>,
    /// The selected tab.
    pub active: Option<String>,
    /// Fields of its document entry this build doesn't read (a newer build's),
    /// written back as they were.
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// The local id of the space that holds plain terminals, ones no session owns.
/// Each machine has its own (`box/terminals`). It is made by the first plain
/// terminal and goes away with its last tab, like any space.
pub const TERMINALS_SPACE: &str = "terminals";

pub fn terminals_space(machine: Option<&str>) -> String {
    crate::mirror::qualify(TERMINALS_SPACE, machine)
}

/// The machine whose plain terminals space `id` is (`terminals_space`): Some(None)
/// for this computer's, None when `id` is no plain terminals space.
pub fn plain_terminals_machine(id: &str) -> Option<Option<&str>> {
    if id == TERMINALS_SPACE {
        return Some(None);
    }
    id.strip_suffix(TERMINALS_SPACE)
        .and_then(|m| m.strip_suffix('/'))
        .filter(|m| !m.is_empty() && !m.contains('/'))
        .map(Some)
}

const PAGE_SPACE_PREFIX: &str = "page:";

/// The space a page tab keeps its own view tabs in (a form opened from a page
/// with no session of its own). It is window view state: never a session,
/// never in a machine's document.
pub fn page_space(page_tab: &str) -> String {
    format!("{PAGE_SPACE_PREFIX}{page_tab}")
}

pub fn is_page_space(id: &str) -> bool {
    id.starts_with(PAGE_SPACE_PREFIX)
}

const INBOX_SPACE_PREFIX: &str = "inbox:";

const WORKFLOW_SPACE_PREFIX: &str = "workflow:";

/// The space an inbox's tab lives in, so it sits beside the sessions instead of inside whichever
/// one is active. `inbox` is the inbox id, which already names its machine. Window view state like
/// a page space: never a session, never in a machine's document.
pub fn inbox_space(inbox: &str) -> String {
    format!("{INBOX_SPACE_PREFIX}{inbox}")
}

pub fn is_inbox_space(id: &str) -> bool {
    id.starts_with(INBOX_SPACE_PREFIX)
}

/// The space a workflow's tab lives in, for the same reasons as `inbox_space`. `workflow` is
/// `<machine>/<id>`.
pub fn workflow_space(workflow: &str) -> String {
    format!("{WORKFLOW_SPACE_PREFIX}{workflow}")
}

pub fn is_workflow_space(id: &str) -> bool {
    id.starts_with(WORKFLOW_SPACE_PREFIX)
}

/// The view kind a window space exists to hold (`workflow`, `inbox`), named by its id's prefix.
pub fn window_space_kind(id: &str) -> Option<&'static str> {
    if is_inbox_space(id) {
        Some("inbox")
    } else if is_workflow_space(id) {
        Some("workflow")
    } else {
        None
    }
}

/// A space that exists only in this window and is no session.
pub fn is_window_space(id: &str) -> bool {
    is_page_space(id) || is_inbox_space(id) || is_workflow_space(id)
}

impl Space {
    pub fn is_window_space(&self) -> bool {
        is_window_space(&self.id)
    }

    /// Whether this is a machine's space for plain terminals, which is not a session.
    pub fn holds_plain_terminals(&self) -> bool {
        crate::mirror::local(&self.id, self.machine.as_deref()) == TERMINALS_SPACE
    }

    pub fn is_page_space(&self) -> bool {
        is_page_space(&self.id)
    }
}

/// A closed space, so opening it again doesn't ask for its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    pub name: String,
    pub folder: String,
}

/// What a daemon agent row (`needs_you`, `finished`, `stopped`) tells the person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Alert {
    /// Needs the person (blocked or error).
    Blocked,
    /// Finished.
    Done,
    /// Stopped while busy, without saying done: the agent program ended or crashed.
    Exited,
}

/// What core and the user's attention say about one terminal.
#[derive(Clone, Debug, Default)]
pub struct Agent {
    /// The program's 7501 word (working, idle, done, blocked, error), if it reports.
    pub word: Option<String>,
    /// The agent's name from its 7501 report (`app`), e.g. "claude-code".
    pub app: Option<String>,
    /// Whether the person has seen it since it last stopped working.
    pub seen: bool,
    /// Core's turn counter: goes up each time it stops working.
    pub turn: u64,
    /// The last turn a person looked at on any client (`ktrlr.seen`, docs/labels.md).
    /// None: no client shares it yet, so `seen` decides.
    pub seen_turn: Option<u64>,
    /// Bumped on every state change (for "most recent" ordering).
    pub seq: u64,
    /// When the state last changed, ms since the epoch (0: not since the app started).
    pub since: u64,
}

#[derive(Default)]
pub struct Model {
    pub spaces: Vec<Space>,
    /// The selected space.
    pub active: Option<String>,
    pub recent: Vec<Recent>,
    /// Each pane's live folder, for its display name.
    pub pane_folders: BTreeMap<String, String>,
    pub agents: HashMap<String, Agent>,
    seq: u64,
    /// Where each terminal works now: its repo (worktrees included) and branch.
    pub folder_info: HashMap<String, FolderInfo>,
}

/// Ktrlr's attention priority: blocked > done > working > idle > nothing (`status::AgentStatus::rank`).
pub fn priority(status: Option<&str>) -> u8 {
    crate::status::rank(status)
}

impl Tab {
    /// A tab with one terminal pane.
    pub fn new(id: &str, name: &str, pane_id: &str, address: &str) -> Tab {
        Tab::with_pane(id, name, pane(pane_id, address))
    }

    /// A tab with one pane (a terminal or a mod).
    pub fn with_pane(id: &str, name: &str, pane: Node) -> Tab {
        Tab {
            id: id.to_owned(),
            name: name.to_owned(),
            focused: Some(pane.id.clone()),
            before: Vec::new(),
            root: Node::container(id, Axis::Row, vec![pane]),
            zoomed: None,
            settled: None,
            unseen: false,
            rest: Default::default(),
        }
    }

    /// Focuses a pane and remembers the one it leaves. A zoomed tab shows the
    /// pane it focuses, never a hidden one.
    pub fn focus(&mut self, pane: &str) {
        if self.zoomed.is_some() {
            self.zoomed = Some(pane.to_owned());
        }
        if let Some(old) = self.focused.take().filter(|o| o != pane) {
            self.before.retain(|p| *p != old && p != pane);
            self.before.push(old);
            if self.before.len() > 32 {
                self.before.remove(0);
            }
        }
        self.focused = Some(pane.to_owned());
    }

    /// The focused pane, else the first one.
    pub fn focused_pane(&self) -> Option<String> {
        self.focused
            .clone()
            .filter(|p| self.root.find(p).is_some())
            .or_else(|| self.root.panes().first().map(|n| n.id.clone()))
    }

    /// What's drawn: only the zoomed pane when one is zoomed.
    pub fn shown(&self) -> &Node {
        self.zoomed
            .as_deref()
            .and_then(|z| self.root.find(z))
            .unwrap_or(&self.root)
    }
}

impl Space {
    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|c| c.id == id)
    }

    /// The selected tab, else the first.
    pub fn active_tab(&self) -> Option<&Tab> {
        self.active
            .as_deref()
            .and_then(|a| self.tab(a))
            .or(self.tabs.first())
    }

    fn select(&mut self, ctx: &str) {
        if self.tab(ctx).is_some() {
            self.active = Some(ctx.to_owned());
        }
    }
}

impl Model {
    pub fn fresh_id(&mut self, prefix: &str) -> String {
        use std::hash::{BuildHasher, Hasher};
        let random = || {
            std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish()
        };
        format!("{prefix}{:016x}{:016x}", random(), random())
    }

    pub fn fresh_id_on(&mut self, prefix: &str, machine: Option<&str>) -> String {
        crate::mirror::qualify(&self.fresh_id(prefix), machine)
    }

    /// Machine blocks have one order on every screen; order inside each stays shared.
    pub fn order_spaces(&mut self) {
        self.spaces.sort_by(|a, b| a.machine.cmp(&b.machine));
    }

    pub fn move_space(&mut self, id: &str, index: usize) -> bool {
        self.order_spaces();
        let Some(from) = self.spaces.iter().position(|s| s.id == id) else {
            return false;
        };
        let machine = self.spaces[from].machine.clone();
        let first = self
            .spaces
            .iter()
            .position(|s| s.machine == machine)
            .unwrap();
        let last = self
            .spaces
            .iter()
            .rposition(|s| s.machine == machine)
            .unwrap();
        let to = index.saturating_sub(1).clamp(first, last);
        let space = self.spaces.remove(from);
        self.spaces.insert(to, space);
        true
    }

    /// Moves a tab within its space (1 = first). Only a tab id: not `space_of`, which also
    /// finds the space of a pane or container, and those have no place in `tabs`.
    pub fn move_tab(&mut self, id: &str, index: usize) -> bool {
        let Some((p, from)) = self
            .spaces
            .iter_mut()
            .find_map(|p| p.tabs.iter().position(|c| c.id == id).map(|from| (p, from)))
        else {
            return false;
        };
        let tab = p.tabs.remove(from);
        let to = index.saturating_sub(1).min(p.tabs.len());
        p.tabs.insert(to, tab);
        true
    }

    /// Moves a tab `by` places, skipping settled tabs as `tab.next` does, wrapping at
    /// either end.
    pub fn shift_tab(&mut self, id: &str, by: i64) -> bool {
        let Some(p) = self
            .spaces
            .iter()
            .find(|p| p.tabs.iter().any(|c| c.id == id))
        else {
            return false;
        };
        let shown: Vec<_> = p
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, c)| c.settled.is_none() || c.id == id)
            .map(|(i, _)| i)
            .collect();
        let from = shown.iter().position(|&i| p.tabs[i].id == id).unwrap();
        let n = shown.len() as i64;
        let to = shown[(from as i64 + by.rem_euclid(n)).rem_euclid(n) as usize];
        self.move_tab(id, to + 1)
    }

    pub fn active_index(&self) -> Option<usize> {
        let id = self.active.as_deref()?;
        self.spaces
            .iter()
            .position(|p| p.id == id)
            .or((!self.spaces.is_empty()).then_some(0))
    }

    pub fn active_space(&self) -> Option<&Space> {
        self.active_index().map(|i| &self.spaces[i])
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.active_space()?.active_tab()
    }

    pub fn space(&self, id: &str) -> Option<&Space> {
        self.spaces.iter().find(|p| p.id == id)
    }

    pub fn space_mut(&mut self, id: &str) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|p| p.id == id)
    }

    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.spaces.iter().flat_map(|p| p.tabs.iter())
    }

    pub fn tabs_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.spaces.iter_mut().flat_map(|p| p.tabs.iter_mut())
    }

    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs().find(|c| c.id == id)
    }

    pub fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.spaces
            .iter_mut()
            .flat_map(|p| p.tabs.iter_mut())
            .find(|c| c.id == id)
    }

    /// The space holding a tab or a node inside one.
    pub fn space_of(&self, node: &str) -> Option<&Space> {
        self.spaces.iter().find(|p| {
            p.tabs
                .iter()
                .any(|c| c.id == node || c.root.find(node).is_some())
        })
    }

    /// The tab holding a node (pane, container).
    pub fn tab_of(&self, node: &str) -> Option<&Tab> {
        self.tabs().find(|c| c.root.find(node).is_some())
    }

    fn tab_of_mut(&mut self, node: &str) -> Option<&mut Tab> {
        self.spaces
            .iter_mut()
            .flat_map(|p| p.tabs.iter_mut())
            .find(|c| c.root.find(node).is_some())
    }

    /// Adds a space at the end and selects it.
    /// What a space is called: its name, else its first terminal's checkout
    /// (a worktree's own folder; outside git its folder), as Ktrlr names workspaces.
    pub fn space_name(&self, p: &Space, home: &str) -> String {
        if !p.name.is_empty() {
            return p.name.clone();
        }
        let first = p.tabs.iter().flat_map(|c| c.root.terminals()).next();
        let folder = first
            .and_then(|n| {
                n.terminal()
                    .and_then(|a| self.folder_info.get(a))
                    .map(|f| f.top.clone())
                    .or_else(|| self.pane_folders.get(&n.id).cloned())
            })
            .unwrap_or_else(|| p.folder.clone());
        folder_name(&folder, home)
    }

    /// What a tab is called: its name, else its place in its space (1, 2, ...).
    pub fn tab_name(p: &Space, c: &Tab) -> String {
        if !c.name.is_empty() {
            return c.name.clone();
        }
        (p.tabs.iter().position(|x| x.id == c.id).unwrap_or(0) + 1).to_string()
    }

    pub fn add_space(&mut self, id: &str, name: &str, folder: &str, ctx: Tab) {
        self.insert_space(id, name, folder, ctx, true);
    }

    /// Adds a space without showing it; with no space shown yet, it is shown.
    pub fn add_space_unshown(&mut self, id: &str, name: &str, folder: &str, ctx: Tab) {
        self.insert_space(id, name, folder, ctx, false);
    }

    /// Adds a tab to a space, or makes the plain terminals space with it when that
    /// space is the target and does not exist yet. False: no such space.
    pub fn place_tab(&mut self, space: &str, ctx: Tab, folder: &str, focus: bool) -> bool {
        if self.space(space).is_none() {
            let machine = plain_terminals_machine(space);
            let name = if machine.is_some() {
                "Terminals"
            } else if is_page_space(space) {
                "Page"
            } else if is_inbox_space(space) {
                "Inbox"
            } else if is_workflow_space(space) {
                "Workflow"
            } else {
                return false;
            };
            self.insert_space(space, name, folder, ctx, focus);
            if let (Some(Some(m)), Some(p)) = (machine, self.space_mut(space)) {
                p.machine = Some(m.to_owned());
            }
            return true;
        }
        if focus {
            self.add_tab(space, ctx);
            self.active = Some(space.to_owned());
            true
        } else {
            self.add_tab_unselected(space, ctx)
        }
    }

    fn insert_space(&mut self, id: &str, name: &str, folder: &str, ctx: Tab, show: bool) {
        let show = show || self.active_index().is_none();
        let active = Some(ctx.id.clone());
        self.spaces.push(Space {
            id: id.to_owned(),
            name: name.to_owned(),
            folder: folder.to_owned(),
            machine: None,
            tabs: vec![ctx],
            active,
            rest: Default::default(),
        });
        self.recent.retain(|r| r.name != name);
        if show {
            self.active = Some(id.to_owned());
        }
    }

    /// Adds a tab after the space's selected one and selects it (not the space).
    pub fn add_tab(&mut self, space: &str, ctx: Tab) -> bool {
        self.insert_tab(space, ctx, true)
    }

    /// Adds a tab at the end of the space, so several keep their order; its selected tab stays.
    pub fn add_tab_unselected(&mut self, space: &str, ctx: Tab) -> bool {
        self.insert_tab(space, ctx, false)
    }

    fn insert_tab(&mut self, space: &str, ctx: Tab, select: bool) -> bool {
        let Some(p) = self.space_mut(space) else {
            return false;
        };
        if !select {
            p.tabs.push(ctx);
            return true;
        }
        let at = p
            .active
            .as_deref()
            .and_then(|a| p.tabs.iter().position(|c| c.id == a))
            .map_or(p.tabs.len(), |i| i + 1);
        p.active = Some(ctx.id.clone());
        p.tabs.insert(at, ctx);
        true
    }

    /// Splits `target` (a pane) with a new terminal pane and focuses it.
    pub fn split(&mut self, target: &str, axis: Axis, new_pane: &str, address: &str) -> bool {
        self.split_with(target, axis, pane(new_pane, address))
    }

    /// Splits a pane with any block: a terminal, or a mod (a viewer beside the shell).
    pub fn split_with(&mut self, target: &str, axis: Axis, block: Node) -> bool {
        let machine = self.space_of(target).and_then(|s| s.machine.clone());
        let container = self.fresh_id_on("s", machine.as_deref());
        let new_pane = block.id.clone();
        let Some(c) = self.tab_of_mut(target) else {
            return false;
        };
        if !c.root.split(target, axis, block, container) {
            return false;
        }
        c.zoomed = None;
        c.focus(&new_pane);
        true
    }

    /// Rearranges existing panes in one tab without changing their terminal addresses.
    /// No edge swaps their places; an edge places the source beside the target.
    pub fn move_pane(
        &mut self,
        source: &str,
        target: &str,
        edge: Option<crate::layout::Edge>,
    ) -> bool {
        if source == target {
            return false;
        }
        let Some(tab) = self.tab_of(source) else {
            return false;
        };
        if !tab.root.find(source).is_some_and(Node::is_pane)
            || !tab.root.find(target).is_some_and(Node::is_pane)
        {
            return false;
        }
        let mut root = tab.root.clone();
        if let Some(edge) = edge {
            use crate::layout::Edge;
            let mut pane = root.remove(source).unwrap();
            pane.size = None;
            let axis = if matches!(edge, Edge::Left | Edge::Right) {
                Axis::Row
            } else {
                Axis::Column
            };
            let machine = self.space_of(source).and_then(|s| s.machine.clone());
            let container = self.fresh_id_on("s", machine.as_deref());
            if !root.split(target, axis, pane, container) {
                return false;
            }
            if matches!(edge, Edge::Left | Edge::Top) {
                root.swap(source, target);
            }
        } else if !root.swap(source, target) {
            return false;
        }
        let tab = self.tab_of_mut(source).unwrap();
        tab.root = root;
        tab.focus(source);
        true
    }

    /// Moves tab `id`'s whole split tree beside `target` (a pane of another
    /// tab in the same space), on `edge`, and closes the emptied tab. The
    /// terminals keep running: only the tree moves. Shows the target's tab
    /// with the joined tab's focused pane.
    pub fn join_tab(
        &mut self,
        id: &str,
        target: &str,
        edge: crate::layout::Edge,
    ) -> Result<(), String> {
        use crate::layout::Edge;
        let source = self.tab(id).ok_or_else(|| format!("no tab {id:?}"))?;
        let into = self
            .tab_of(target)
            .filter(|t| t.root.find(target).is_some_and(Node::is_pane))
            .ok_or_else(|| format!("no pane {target:?}"))?;
        if into.id == id {
            return Err("tab.join target is a pane of the tab itself".into());
        }
        let space = self.space_of(id).map(|s| s.id.clone());
        if space != self.space_of(target).map(|s| s.id.clone()) {
            return Err("tab.join moves a tab within its session".into());
        }
        let (into, focus) = (into.id.clone(), source.focused_pane());
        let mut tree = source.root.clone();
        tree.size = None;
        let moved = tree.id.clone();
        let axis = if matches!(edge, Edge::Left | Edge::Right) {
            Axis::Row
        } else {
            Axis::Column
        };
        let container = self.fresh_id_on(
            "s",
            space
                .as_deref()
                .and_then(|s| self.space(s))
                .and_then(|s| s.machine.clone())
                .as_deref(),
        );
        let t = self.tab_mut(&into).unwrap();
        if !t.root.split(target, axis, tree, container) {
            return Err(format!("cannot split {target:?}"));
        }
        if matches!(edge, Edge::Left | Edge::Top) {
            t.root.swap(&moved, target);
        }
        t.zoomed = None;
        if let Some(focus) = &focus {
            t.focus(focus);
        }
        let p = self
            .spaces
            .iter_mut()
            .find(|p| p.tab(id).is_some())
            .unwrap();
        p.tabs.retain(|t| t.id != id);
        p.active = Some(into);
        Ok(())
    }

    /// Takes a pane out of its split into a tab of its own, placed right after
    /// its old tab and shown. Returns the new tab's id.
    pub fn detach_pane(&mut self, pane: &str) -> Result<String, String> {
        let from = self
            .tab_of(pane)
            .filter(|t| t.root.find(pane).is_some_and(Node::is_pane))
            .ok_or_else(|| format!("no pane {pane:?}"))?;
        if from.root.panes().len() < 2 {
            return Err("the pane is its tab's only pane already".into());
        }
        let from = from.id.clone();
        let machine = self.space_of(&from).and_then(|s| s.machine.clone());
        let id = self.fresh_id_on("tb", machine.as_deref());
        let mut node = {
            let t = self.tab_mut(&from).unwrap();
            let node = t.root.remove(pane).expect("pane in its tab");
            if t.zoomed.as_deref() == Some(pane) || t.root.panes().len() < 2 {
                t.zoomed = None;
            }
            let here: Vec<String> = t.root.panes().iter().map(|n| n.id.clone()).collect();
            t.before.retain(|p| here.contains(p));
            t.focused = t.before.pop().or_else(|| here.first().cloned());
            node
        };
        node.size = None;
        let p = self
            .spaces
            .iter_mut()
            .find(|p| p.tab(&from).is_some())
            .unwrap();
        let at = p.tabs.iter().position(|t| t.id == from).unwrap() + 1;
        p.tabs.insert(at, Tab::with_pane(&id, "", node));
        p.active = Some(id.clone());
        Ok(id)
    }

    pub fn swap_panes(&mut self, pane: &str, target: &str) -> Result<(), String> {
        let is_pane = |m: &Model, id: &str| {
            m.tab_of(id)
                .and_then(|c| c.root.find(id))
                .is_some_and(Node::is_pane)
        };
        if !is_pane(self, pane) {
            return Err(format!("no pane {pane:?}"));
        }
        if !is_pane(self, target) {
            return Err(format!("no target pane {target:?}"));
        }
        if pane == target {
            return Err("pane.swap target is the pane itself".into());
        }
        let Some(c) = self.tab_of_mut(pane) else {
            return Err(format!("no pane {pane:?}"));
        };
        if c.root.find(target).is_none() {
            return Err(format!("pane.swap target {target:?} is in another tab"));
        }
        c.root.swap(pane, target);
        Ok(())
    }

    /// Removes a pane. Returns what else closed: the tab, and the space if it was its last.
    pub fn remove_pane(&mut self, pane_id: &str) -> (bool, bool) {
        let Some(c) = self.tab_of_mut(pane_id) else {
            return (false, false);
        };
        c.root.remove(pane_id);
        // One pane left is all there is to show: the zoom ends with the split.
        if c.zoomed.as_deref() == Some(pane_id) || c.root.panes().len() < 2 {
            c.zoomed = None;
        }
        if !c.root.panes().is_empty() {
            c.before.retain(|p| p != pane_id);
            if c.focused.as_deref() == Some(pane_id) {
                // Back to the pane focused before it that's still here, else the first.
                let here: Vec<String> = c.root.panes().iter().map(|n| n.id.clone()).collect();
                c.before.retain(|p| here.contains(p));
                c.focused = c.before.pop().or_else(|| here.first().cloned());
            }
            return (false, false);
        }
        let id = c.id.clone();
        let (_, space_closed) = self.remove_tab(&id);
        (true, space_closed)
    }

    /// Removes a tab. Returns its terminal addresses and whether its space closed.
    pub fn remove_tab(&mut self, ctx: &str) -> (Vec<String>, bool) {
        let Some(pi) = self.spaces.iter().position(|p| p.tab(ctx).is_some()) else {
            return (vec![], false);
        };
        let p = &mut self.spaces[pi];
        let ci = p.tabs.iter().position(|c| c.id == ctx).unwrap();
        let removed = p.tabs.remove(ci);
        if p.active.as_deref() == Some(ctx) {
            // The tab that slides into the slot, or the last one.
            p.active = p.tabs.get(ci).or(p.tabs.last()).map(|c| c.id.clone());
        }
        let closed = p.tabs.is_empty();
        if closed {
            let id = p.id.clone();
            self.remove_space(&id);
        }
        (addresses(&removed.root), closed)
    }

    /// Removes a space (remembered in `recent`). Returns its terminal addresses.
    pub fn remove_space(&mut self, id: &str) -> Vec<String> {
        let Some(pi) = self.spaces.iter().position(|p| p.id == id) else {
            return vec![];
        };
        let was_active = self.active_index() == Some(pi);
        let p = self.spaces.remove(pi);
        if !p.is_window_space() {
            self.recent.retain(|r| r.name != p.name);
            self.recent.insert(
                0,
                Recent {
                    name: p.name.clone(),
                    folder: p.folder.clone(),
                },
            );
            self.recent.truncate(20);
        }
        // A page space's neighbors belong to other pages: its page shows none then.
        if was_active {
            self.active = if p.is_page_space() {
                None
            } else {
                self.spaces
                    .get(pi)
                    .or(self.spaces.last())
                    .map(|p| p.id.clone())
            };
        }
        p.tabs.iter().flat_map(|c| addresses(&c.root)).collect()
    }

    /// The focused pane of the selected space's selected tab.
    pub fn focused_pane(&self) -> Option<String> {
        self.active_tab()?.focused_pane()
    }

    /// Selects a tab and its space. Shown again, a settled tab is back.
    pub fn select_tab(&mut self, ctx: &str) -> bool {
        let Some(p) = self.spaces.iter_mut().find(|p| p.tab(ctx).is_some()) else {
            return false;
        };
        p.select(ctx);
        self.active = Some(p.id.clone());
        self.unsettle(ctx);
        true
    }

    /// Puts a tab away. The shown one hands over to the next unsettled
    /// tab of its space, if there is one.
    pub fn settle(&mut self, ctx: &str, now: u64) -> bool {
        let Some(c) = self.tab_mut(ctx) else {
            return false;
        };
        c.settled = Some(now);
        let Some(p) = self.spaces.iter_mut().find(|p| p.tab(ctx).is_some()) else {
            return true;
        };
        if p.active_tab().is_some_and(|c| c.id == ctx) {
            let i = p.tabs.iter().position(|c| c.id == ctx).unwrap_or(0);
            let n = p.tabs.len();
            if let Some(next) = (1..n)
                .map(|k| &p.tabs[(i + k) % n])
                .find(|c| c.settled.is_none())
            {
                p.active = Some(next.id.clone());
            }
        }
        true
    }

    pub fn unsettle(&mut self, ctx: &str) -> bool {
        self.tab_mut(ctx)
            .is_some_and(|c| c.settled.take().is_some())
    }

    /// Zooms a pane, or unzooms it when it's the zoomed one. A tab with one
    /// pane doesn't zoom. Zooming focuses the pane: a zoomed tab never hides
    /// the pane that has the keyboard. Returns whether the pane is now zoomed.
    pub fn toggle_zoom(&mut self, pane_id: &str) -> bool {
        let Some(c) = self.tab_of_mut(pane_id) else {
            return false;
        };
        if c.root.panes().len() < 2 {
            return false;
        }
        if c.zoomed.as_deref() == Some(pane_id) {
            c.zoomed = None;
            return false;
        }
        c.zoomed = Some(pane_id.to_owned());
        c.focus(pane_id);
        true
    }

    /// Focuses a pane anywhere: selects its space and tab.
    pub fn focus_pane(&mut self, pane_id: &str) -> bool {
        let Some(c) = self.tab_of_mut(pane_id) else {
            return false;
        };
        c.focus(pane_id);
        let ctx = c.id.clone();
        self.select_tab(&ctx)
    }

    /// The address shown in a pane block.
    pub fn address_of(&self, pane_id: &str) -> Option<String> {
        self.tabs()
            .find_map(|c| c.root.find(pane_id))
            .and_then(|n| n.terminal())
            .map(str::to_owned)
    }

    pub fn pane_of(&self, address: &str) -> Option<String> {
        self.tabs()
            .flat_map(|c| c.root.terminals())
            .find(|n| n.terminal() == Some(address))
            .map(|n| n.id.clone())
    }

    /// Every terminal in every tab, in space → tab → pane order.
    pub fn all_addresses(&self) -> Vec<String> {
        self.tabs().flat_map(|c| addresses(&c.root)).collect()
    }

    /// Applies a status word from core (Ktrlr's seen rules).
    pub fn set_word(
        &mut self,
        address: &str,
        word: Option<String>,
        app: Option<String>,
        looking: bool,
    ) -> bool {
        let a = self
            .agents
            .entry(address.to_owned())
            .or_insert_with(|| Agent {
                seen: true,
                ..Default::default()
            });
        a.app = app.or(a.app.take());
        if a.word == word {
            return false;
        }
        let busy = |word: Option<&str>| {
            matches!(
                word.and_then(AgentStatus::parse),
                Some(AgentStatus::Working | AgentStatus::Blocked)
            )
        };
        let was_busy = busy(a.word.as_deref());
        match word.as_deref() {
            w if busy(w) => a.seen = true,
            // A finish you didn't watch is "done" until you look at it.
            Some(_) if was_busy => a.seen = looking,
            _ => {}
        }
        a.word = word;
        self.seq += 1;
        a.seq = self.seq;
        a.since = now_ms();
        true
    }

    /// Marks what the person is looking at as seen.
    pub fn mark_seen(&mut self, addresses: &[String]) -> bool {
        let mut changed = false;
        for addr in addresses {
            if let Some(a) = self.agents.get_mut(addr)
                && !a.seen
            {
                a.seen = true;
                changed = true;
            }
        }
        changed
    }

    /// Clears `unseen` on these tabs. True when one changed.
    pub fn mark_tabs_seen(&mut self, tabs: &[String]) -> bool {
        let mut changed = false;
        for c in self.spaces.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
            if c.unseen && tabs.contains(&c.id) {
                c.unseen = false;
                changed = true;
            }
        }
        changed
    }

    /// Core's turn and the shared seen turn for an agent; true when either changed.
    pub fn set_turn(&mut self, address: &str, turn: u64, seen_turn: Option<u64>) -> bool {
        let Some(a) = self.agents.get_mut(address) else {
            return false;
        };
        let changed = (a.turn, a.seen_turn) != (turn, seen_turn);
        (a.turn, a.seen_turn) = (turn, seen_turn);
        changed
    }

    /// What the UI shows: working, blocked, done (finished, unseen), idle, or None (not an agent).
    pub fn status(&self, address: &str) -> Option<&'static str> {
        let a = self.agents.get(address)?;
        let word = a.word.as_deref()?;
        Some(match AgentStatus::parse(word) {
            Some(busy @ (AgentStatus::Working | AgentStatus::Blocked)) => busy.as_str(),
            _ if a.seen_turn.map_or(!a.seen, |s| a.turn > s) => AgentStatus::Done.as_str(),
            _ => AgentStatus::Idle.as_str(),
        })
    }

    /// When something in a tab last changed state, ms (None: nothing since the app started).
    pub fn changed_at(&self, c: &Tab) -> Option<u64> {
        addresses(&c.root)
            .iter()
            .filter_map(|a| self.agents.get(a))
            .map(|a| a.since)
            .filter(|t| *t > 0)
            .max()
    }

    /// Since when an agent in a tab has been working, ms (the earliest, if several).
    pub fn working_since(&self, c: &Tab) -> Option<u64> {
        addresses(&c.root)
            .iter()
            .filter_map(|a| self.agents.get(a))
            .filter(|a| a.word.as_deref() == Some("working") && a.since > 0)
            .map(|a| a.since)
            .min()
    }

    /// The most urgent status among some terminals.
    pub fn rollup<'a>(
        &self,
        addresses: impl IntoIterator<Item = &'a String>,
    ) -> Option<&'static str> {
        addresses
            .into_iter()
            .filter_map(|a| self.status(a))
            .max_by_key(|s| priority(Some(s)))
    }
}

pub fn pane(id: &str, address: &str) -> Node {
    Node::block(
        id,
        Content::Terminal {
            terminal: address.to_owned(),
        },
    )
}

/// A folder as a name: its last part, `~` for the home folder (`/` and `\` both).
pub fn folder_name(path: &str, home: &str) -> String {
    let full = path;
    let path = path.trim_end_matches(['/', '\\']);
    let home = home.trim_end_matches(['/', '\\']);
    let same = if cfg!(windows) {
        path.eq_ignore_ascii_case(home)
    } else {
        path == home
    };
    if full.is_empty() || same {
        return "~".into();
    }
    if path.is_empty() {
        return full[..1].to_owned();
    }
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// Terminal addresses in a subtree, in tree order.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn addresses(node: &Node) -> Vec<String> {
    node.terminals()
        .iter()
        .filter_map(|n| n.terminal().map(str::to_owned))
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderInfo {
    /// The checkout's top folder (a worktree's own), else the folder itself.
    pub top: String,
    pub branch: Option<String>,
    /// Git's common dir: the same for a repo and its worktrees. None outside git.
    pub repo: Option<String>,
    /// The `origin` remote's URL.
    pub origin: Option<String>,
}

/// A space as mods see it. `name` is what to call it; `named`: someone gave it
/// (else it's Ktrlr's automatic name, which a mod may show its own way).
pub fn space_json(m: &Model, p: &Space, index: usize, branch: Option<&str>, home: &str) -> Value {
    let active = p.active_tab().map(|c| c.id.clone());
    let tabs: Vec<Value> = p
        .tabs
        .iter()
        .enumerate()
        .map(|(i, c)| {
            json!({
                "id": c.id,
                "index": i + 1,
                "name": Model::tab_name(p, c),
                "named": crate::terminal_name::is_given(&c.name),
                "active": Some(&c.id) == active.as_ref(),
                "status": m.rollup(&addresses(&c.root)),
                "panes": c.root.panes().len(),
                "zoomed": c.zoomed.is_some(),
                "settled": c.settled.is_some(),
                "settled_at": c.settled,
                "unseen": c.unseen,
                "changed_at": m.changed_at(c),
                "working_since": m.working_since(c),
            })
        })
        .collect();
    let all: Vec<String> = p.tabs.iter().flat_map(|c| addresses(&c.root)).collect();
    json!({
        "id": p.id,
        "index": index + 1,
        "name": m.space_name(p, home),
        "named": !p.name.is_empty(),
        "folder": p.folder,
        "machine": p.machine,
        "plain": p.holds_plain_terminals() || p.is_window_space(),
        "branch": branch,
        "active": m.active.as_deref() == Some(&p.id),
        "status": m.rollup(&all),
        "tabs": tabs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_name_as_in_ktrlr_on_every_system() {
        assert_eq!(folder_name("/home/can", "/home/can"), "~");
        assert_eq!(folder_name("/home/can/", "/home/can"), "~");
        assert_eq!(
            folder_name("/Users/can/Projects/ktrlr", "/Users/can"),
            "ktrlr"
        );
        assert_eq!(folder_name("/", "/home/can"), "/");
        assert_eq!(folder_name("", "/home/can"), "~");
        assert_eq!(folder_name(r"C:\Users\can\src\api", r"C:\Users\can"), "api");
        assert_eq!(
            folder_name(r"\\?\C:\Users\can\src\api\", r"C:\Users\can"),
            "api"
        );
        assert_eq!(folder_name("C:/Users/can/src/web", r"C:\Users\can"), "web");
    }

    #[test]
    fn unnamed_spaces_follow_their_first_terminal_and_tabs_count() {
        let mut m = Model::default();
        m.add_space("p1", "", "/home/me", Tab::new("c1", "", "x1", "t1"));
        m.add_tab("p1", Tab::new("c2", "review", "x2", "t2"));
        m.add_tab("p1", Tab::new("c3", "", "x3", "t3"));
        let p = m.space("p1").unwrap().clone();
        assert_eq!(m.space_name(&p, "/home/me"), "~");
        m.pane_folders.insert("x1".into(), "/src/notes".into());
        assert_eq!(m.space_name(&p, "/home/me"), "notes");
        m.folder_info.insert(
            "t1".into(),
            FolderInfo {
                top: "/src/ktrlr".into(),
                branch: Some("main".into()),
                repo: None,
                origin: None,
            },
        );
        assert_eq!(m.space_name(&p, "/home/me"), "ktrlr");
        let names: Vec<String> = p.tabs.iter().map(|c| Model::tab_name(&p, c)).collect();
        assert_eq!(
            names.iter().map(String::as_str).collect::<Vec<_>>(),
            ["1", "review", "3"]
        );
        m.space_mut("p1").unwrap().name = "api".into();
        assert_eq!(m.space_name(m.space("p1").unwrap(), "/home/me"), "api");
    }

    /// hc-e0jy8fg4: the default tab name is not a name, so the tab bars name the tab by its terminal.
    #[test]
    fn a_tab_named_shell_by_default_is_not_named() {
        let mut m = Model::default();
        m.add_space("p1", "", "/home/me", Tab::new("c1", "shell", "x1", "t1"));
        m.add_tab("p1", Tab::new("c2", "logs", "x2", "t2"));
        let p = m.space("p1").unwrap().clone();
        let named: Vec<_> = space_json(&m, &p, 0, None, "/home/me")["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["named"].clone())
            .collect();
        assert_eq!(named, [serde_json::json!(false), serde_json::json!(true)]);
    }

    #[test]
    fn closing_a_page_spaces_last_tab_leaves_its_page_empty() {
        let mut m = Model::default();
        m.add_space("s-1", "app", "/r/app", Tab::new("a", "", "pa", "t1"));
        let page = page_space("chats-1");
        assert!(m.place_tab(&page, Tab::new("form", "", "pf", "t2"), "/", true));
        assert_eq!(m.active.as_deref(), Some(page.as_str()));
        let (_, closed) = m.remove_tab("form");
        assert!(closed);
        assert_eq!(m.active, None, "Code's session does not move into the page");
        assert!(
            m.recent.iter().all(|r| r.name != "Page"),
            "a page space is not a closed session"
        );
    }

    #[test]
    fn place_tab_makes_only_the_plain_terminals_space() {
        let mut m = Model::default();
        assert!(
            !m.place_tab("p1", Tab::new("c0", "", "x0", "t0"), "/home/me", true),
            "an unknown session space is not made"
        );
        assert!(m.place_tab(
            TERMINALS_SPACE,
            Tab::new("c1", "", "x1", "t1"),
            "/home/me",
            true
        ));
        assert!(m.place_tab(
            TERMINALS_SPACE,
            Tab::new("c2", "", "x2", "t2"),
            "/home/me",
            false
        ));
        let space = m.space(TERMINALS_SPACE).unwrap();
        assert!(space.holds_plain_terminals());
        assert_eq!(
            (m.spaces.len(), space.tabs.len(), space.active.as_deref()),
            (1, 2, Some("c1"))
        );
        let mut remote = space.clone();
        (remote.id, remote.machine) = (terminals_space(Some("box")), Some("box".into()));
        assert!(remote.holds_plain_terminals());
    }

    #[test]
    fn tab_move_refuses_panes_and_containers_and_leaves_the_tabs_alone() {
        let mut m = Model::default();
        m.add_space("s1", "api", "/src", Tab::new("c1", "", "x1", "t1"));
        m.split("x1", crate::layout::Axis::Column, "x2", "t2");
        m.add_tab("s1", Tab::new("c2", "", "x3", "t3"));
        // The column split wraps x1 and x2 in a container of their own, inside the tab's root.
        let inner = &m.tab("c1").unwrap().root.children()[0];
        assert!(!inner.is_pane() && inner.id != "c1");
        let container = inner.id.clone();
        let tabs = |m: &Model| {
            m.space("s1")
                .unwrap()
                .tabs
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        for id in ["x1", "x3", container.as_str(), "s1", "nope"] {
            assert!(!m.move_tab(id, 2), "{id}");
            assert_eq!(tabs(&m), ["c1", "c2"], "{id}");
        }
        assert!(m.move_tab("c2", 1));
        assert_eq!(tabs(&m), ["c2", "c1"]);
        assert!(m.move_tab("c2", 9));
        assert_eq!(tabs(&m), ["c1", "c2"]);
    }

    #[test]
    fn shift_tab_steps_over_the_shown_tabs_and_wraps() {
        let mut m = Model::default();
        m.add_space("s1", "api", "/src", Tab::new("c1", "", "x1", "t1"));
        for (c, x) in [("c2", "x2"), ("c3", "x3"), ("c4", "x4")] {
            m.add_tab("s1", Tab::new(c, "", x, "t"));
        }
        let tabs = |m: &Model| {
            m.space("s1")
                .unwrap()
                .tabs
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        assert!(m.shift_tab("c2", 1));
        assert_eq!(tabs(&m), ["c1", "c3", "c2", "c4"]);
        assert!(m.shift_tab("c2", -1));
        assert_eq!(tabs(&m), ["c1", "c2", "c3", "c4"]);
        // Past either end: to the other end.
        assert!(m.shift_tab("c4", 1));
        assert_eq!(tabs(&m), ["c4", "c1", "c2", "c3"]);
        assert!(m.shift_tab("c4", -1));
        assert_eq!(tabs(&m), ["c1", "c2", "c3", "c4"]);
        // A settled tab isn't shown, so a step goes past it.
        m.space_mut("s1").unwrap().tabs[2].settled = Some(1);
        assert!(m.shift_tab("c2", 1));
        assert_eq!(tabs(&m), ["c1", "c3", "c4", "c2"]);
        assert!(m.shift_tab("c2", 0));
        assert_eq!(tabs(&m), ["c1", "c3", "c4", "c2"]);
        // Past the end with the settled one before it: to the front.
        assert!(m.shift_tab("c2", 1));
        assert_eq!(tabs(&m), ["c2", "c1", "c3", "c4"]);
        // The settled tab itself moves among the shown ones.
        assert!(m.shift_tab("c3", -1));
        assert_eq!(tabs(&m), ["c2", "c3", "c1", "c4"]);
        // More places than tabs wraps round; i64's ends don't overflow.
        assert!(m.shift_tab("c4", 7));
        assert_eq!(tabs(&m), ["c4", "c2", "c3", "c1"]);
        assert!(m.shift_tab("c4", i64::MAX));
        assert!(m.shift_tab("c4", i64::MIN));
        assert!(!m.shift_tab("x1", 1));
        assert!(!m.shift_tab("nope", 1));
    }

    fn model_with_one() -> Model {
        let mut m = Model::default();
        m.add_space(
            "p1",
            "api",
            "/src/api",
            Tab::new("c1", "fix login", "x1", "t1"),
        );
        m
    }

    #[test]
    fn unshown_spaces_and_unselected_tabs_keep_what_is_shown() {
        let mut m = Model::default();
        m.add_space_unshown("p1", "", "/a", Tab::new("c1", "", "x1", "t1"));
        assert_eq!(
            m.active.as_deref(),
            Some("p1"),
            "with nothing shown, the new space is"
        );
        m.add_space_unshown("p2", "", "/b", Tab::new("c2", "", "x2", "t2"));
        assert_eq!(m.active.as_deref(), Some("p1"));
        assert_eq!(
            m.space("p2").unwrap().active.as_deref(),
            Some("c2"),
            "shown later, it opens on its tab"
        );
        assert!(m.add_tab_unselected("p1", Tab::new("c3", "", "x3", "t3")));
        assert!(m.add_tab_unselected("p2", Tab::new("c4", "", "x4", "t4")));
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c1"));
        assert_eq!(m.space("p2").unwrap().active.as_deref(), Some("c2"));
        assert!(m.add_tab_unselected("p1", Tab::new("c5", "", "x5", "t5")));
        let order: Vec<&str> = m
            .space("p1")
            .unwrap()
            .tabs
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            order,
            ["c1", "c3", "c5"],
            "at the end, in the order they came"
        );
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c1"));

        let mut stale = Model {
            active: Some("gone".into()),
            ..Model::default()
        };
        stale.add_space_unshown("p9", "", "/c", Tab::new("c9", "", "x9", "t9"));
        assert_eq!(
            stale.active.as_deref(),
            Some("p9"),
            "a stale id shows nothing, so the new space is shown"
        );
    }

    #[test]
    fn mark_tabs_seen_clears_only_the_given_tabs() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "docs", "x2", "t2"));
        for id in ["c1", "c2"] {
            m.tab_mut(id).unwrap().unseen = true;
        }
        assert!(m.mark_tabs_seen(&["c1".into()]));
        assert!(!m.tab("c1").unwrap().unseen);
        assert!(m.tab("c2").unwrap().unseen);
        assert!(
            !m.mark_tabs_seen(&["c1".into(), "gone".into()]),
            "nothing left to clear"
        );
    }

    #[test]
    fn settling_the_shown_tab_hands_over_and_showing_it_brings_it_back() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "docs", "x2", "t2"));
        m.select_tab("c1");
        assert!(m.settle("c1", 5));
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c2"));
        assert_eq!(m.tab("c1").unwrap().settled, Some(5));
        // The last unsettled one stays shown, settled.
        assert!(m.settle("c2", 6));
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c2"));
        m.select_tab("c1");
        assert_eq!(m.tab("c1").unwrap().settled, None);
    }

    #[test]
    fn closing_the_last_pane_closes_tab_then_space_and_remembers_it() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "docs", "x2", "t2"));
        m.add_space(
            "p2",
            "web",
            "/src/web",
            Tab::new("c3", "deploy", "x3", "t3"),
        );
        assert_eq!(m.active.as_deref(), Some("p2"));
        assert_eq!(m.remove_pane("x3"), (true, true));
        assert_eq!(m.active.as_deref(), Some("p1"));
        assert_eq!(
            m.recent,
            [Recent {
                name: "web".into(),
                folder: "/src/web".into()
            }]
        );
        // A tab closes with its last pane; the space stays while it has another.
        assert_eq!(m.remove_pane("x2"), (true, false));
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c1"));
        // Opening it again takes it off the recent list.
        m.add_space("p4", "web", "/src/web", Tab::new("c4", "x", "x4", "t4"));
        assert!(m.recent.is_empty());
    }

    #[test]
    fn a_mod_is_a_pane_beside_terminals() {
        let mut m = model_with_one();
        let viewer = Node::block(
            "x2",
            Content::Mod {
                name: "markdown".into(),
                props: json!({ "file": "README.md" }),
            },
        );
        assert!(m.split_with("x1", Axis::Row, viewer));
        let c = m.tab("c1").unwrap();
        assert_eq!(c.root.panes().len(), 2);
        assert_eq!(c.focused.as_deref(), Some("x2"));
        // It has no terminal: nothing to restart or kill, and the tab survives
        // its terminal pane closing.
        assert_eq!(m.address_of("x2"), None);
        assert_eq!(m.remove_pane("x1"), (false, false));
        assert_eq!(m.tab("c1").unwrap().root.panes().len(), 1);
    }

    #[test]
    fn pane_moves_preserve_terminals_and_focus_for_swap_and_every_edge() {
        use crate::layout::Edge;
        for edge in [
            None,
            Some(Edge::Left),
            Some(Edge::Right),
            Some(Edge::Top),
            Some(Edge::Bottom),
        ] {
            let mut m = model_with_one();
            m.split("x1", Axis::Row, "x2", "t2");
            m.split("x2", Axis::Column, "x3", "t3");
            assert!(m.move_pane("x1", "x3", edge));
            assert_eq!(m.focused_pane().as_deref(), Some("x1"));
            for (pane, address) in [("x1", "t1"), ("x2", "t2"), ("x3", "t3")] {
                assert_eq!(m.address_of(pane).as_deref(), Some(address));
            }
            let root = &m.active_tab().unwrap().root;
            assert_eq!(root.panes().len(), 3);
            if let Some(edge) = edge {
                let parent = root.parent_of("x1").unwrap();
                let expected_axis = if matches!(edge, Edge::Left | Edge::Right) {
                    Axis::Row
                } else {
                    Axis::Column
                };
                assert_eq!(parent.axis(), Some(expected_axis));
                let ids: Vec<_> = parent.children().iter().map(|n| n.id.as_str()).collect();
                let source = ids.iter().position(|id| *id == "x1").unwrap();
                let target = ids.iter().position(|id| *id == "x3").unwrap();
                assert_eq!(source < target, matches!(edge, Edge::Left | Edge::Top));
                assert_eq!(source.abs_diff(target), 1);
            }
        }
    }

    #[test]
    fn cross_axis_pane_moves_split_equally_not_with_the_old_slot_size() {
        use crate::layout::{Edge, Size};
        for old_size in [
            Some(Size::Weight { weight: 0.5 }),
            Some(Size::Px { px: 200. }),
        ] {
            let mut m = model_with_one();
            m.split("x1", Axis::Row, "x2", "t2");
            m.tab_of_mut("x2")
                .unwrap()
                .root
                .find_mut("x2")
                .unwrap()
                .size = old_size;
            assert!(m.move_pane("x2", "x1", Some(Edge::Bottom)));
            let parent = m.active_tab().unwrap().root.parent_of("x2").unwrap();
            assert_eq!(parent.children()[0].size, None);
            assert_eq!(parent.children()[1].size, None);
        }
    }

    #[test]
    fn invalid_pane_moves_leave_the_model_alone() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "docs", "x2", "t2"));
        let before = format!("{:?}", m.spaces);
        for (source, target) in [
            ("x1", "x1"),
            ("x1", "missing"),
            ("missing", "x1"),
            ("x1", "x2"),
            ("c1", "x1"),
        ] {
            assert!(!m.move_pane(source, target, None));
            assert_eq!(format!("{:?}", m.spaces), before);
        }
    }

    #[test]
    fn new_tabs_go_after_the_selected_one() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "b", "x2", "t2"));
        m.select_tab("c1");
        m.add_tab("p1", Tab::new("c3", "c", "x3", "t3"));
        let order: Vec<&str> = m.spaces[0].tabs.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, ["c1", "c3", "c2"]);
        assert_eq!(m.active_tab().map(|c| c.id.as_str()), Some("c3"));
    }

    fn three_panes_and_another_tab() -> Model {
        let mut m = model_with_one();
        m.split("x1", Axis::Row, "x2", "t2");
        m.split("x2", Axis::Row, "x3", "t3");
        m.add_tab("p1", Tab::new("c2", "docs", "x4", "t4"));
        m.select_tab("c1");
        m.focus_pane("x1");
        m
    }

    fn pane_order(m: &Model, tab: &str) -> Vec<String> {
        m.tab(tab)
            .unwrap()
            .root
            .panes()
            .iter()
            .map(|n| n.id.clone())
            .collect()
    }

    #[test]
    fn joining_a_tab_moves_its_whole_tree_beside_a_pane_and_closes_it() {
        let mut m = three_panes_and_another_tab();
        m.split("x4", Axis::Column, "x5", "t5");
        m.focus_pane("x5");
        m.select_tab("c1");
        m.join_tab("c2", "x2", crate::layout::Edge::Left).unwrap();
        assert!(m.tab("c2").is_none(), "the emptied tab closes");
        assert_eq!(
            pane_order(&m, "c1"),
            ["x1", "x4", "x5", "x2", "x3"],
            "the tree lands left of x2, kept whole"
        );
        assert_eq!(
            m.address_of("x5").as_deref(),
            Some("t5"),
            "terminals keep running: only the tree moved"
        );
        assert_eq!(m.active_tab().unwrap().id, "c1");
        assert_eq!(
            m.focused_pane().as_deref(),
            Some("x5"),
            "the joined tab's focused pane keeps focus"
        );
        assert!(
            m.join_tab("c1", "x1", crate::layout::Edge::Right).is_err(),
            "not into itself"
        );
        assert!(
            m.join_tab("nope", "x1", crate::layout::Edge::Right)
                .is_err()
        );
    }

    #[test]
    fn detaching_a_pane_makes_a_tab_after_its_old_one() {
        let mut m = three_panes_and_another_tab();
        let tab = m.detach_pane("x2").unwrap();
        let p = m.space("p1").unwrap();
        assert_eq!(
            p.tabs.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["c1", tab.as_str(), "c2"]
        );
        assert_eq!(pane_order(&m, "c1"), ["x1", "x3"]);
        assert_eq!(pane_order(&m, &tab), ["x2"]);
        assert_eq!(m.active_tab().unwrap().id, tab);
        assert_eq!(m.address_of("x2").as_deref(), Some("t2"));
        assert!(
            m.detach_pane("x2").is_err(),
            "a tab's only pane is a tab already"
        );
        // And back: join undoes it.
        m.join_tab(&tab, "x1", crate::layout::Edge::Right).unwrap();
        assert_eq!(pane_order(&m, "c1"), ["x1", "x2", "x3"]);
    }

    #[test]
    fn swapping_panes_by_id_trades_places_and_keeps_focus_on_the_same_id() {
        let mut m = three_panes_and_another_tab();
        assert_eq!(m.swap_panes("x1", "x3"), Ok(()));
        assert_eq!(pane_order(&m, "c1"), ["x3", "x2", "x1"]);
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
        assert_eq!(m.address_of("x1").as_deref(), Some("t1"));
        assert_eq!(m.swap_panes("x2", "x3"), Ok(()));
        assert_eq!(pane_order(&m, "c1"), ["x2", "x3", "x1"]);
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
    }

    #[test]
    fn swapping_panes_by_id_refuses_each_bad_pair_without_changes() {
        let mut m = three_panes_and_another_tab();
        let cases = [
            ("nope", "x2", "no pane \"nope\""),
            ("x1", "nope", "no target pane \"nope\""),
            ("x1", "x1", "pane.swap target is the pane itself"),
            ("x1", "x4", "pane.swap target \"x4\" is in another tab"),
        ];
        for (pane, target, error) in cases {
            assert_eq!(
                m.swap_panes(pane, target),
                Err(error.to_owned()),
                "{pane} {target}"
            );
            assert_eq!(pane_order(&m, "c1"), ["x1", "x2", "x3"], "{pane} {target}");
            assert_eq!(pane_order(&m, "c2"), ["x4"], "{pane} {target}");
            assert_eq!(m.focused_pane().as_deref(), Some("x1"), "{pane} {target}");
        }
    }

    #[test]
    fn swapping_refuses_a_container_as_pane_or_target() {
        let mut m = three_panes_and_another_tab();
        let container = m.tab("c1").unwrap().root.id.clone();
        assert_eq!(
            m.swap_panes(&container, "x1"),
            Err(format!("no pane {container:?}"))
        );
        assert_eq!(
            m.swap_panes("x1", &container),
            Err(format!("no target pane {container:?}"))
        );
        assert_eq!(pane_order(&m, "c1"), ["x1", "x2", "x3"]);
    }

    #[test]
    fn splits_focus_the_new_pane_and_closing_it_moves_focus() {
        let mut m = model_with_one();
        assert!(m.split("x1", Axis::Row, "x9", "t9"));
        assert_eq!(m.focused_pane().as_deref(), Some("x9"));
        assert_eq!(m.remove_pane("x9"), (false, false));
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
        // The arrangement keeps the tab's id with one pane left.
        assert_eq!(m.active_tab().unwrap().root.id, "c1");
    }

    #[test]
    fn closing_the_focused_pane_goes_back_to_the_one_before() {
        let mut m = model_with_one();
        m.split("x1", Axis::Row, "x2", "t2");
        m.split("x2", Axis::Row, "x3", "t3");
        // From x2 to x3; closing x3 lands on x2, not on the first pane.
        m.remove_pane("x3");
        assert_eq!(m.focused_pane().as_deref(), Some("x2"));
        // Clicked around: x1, then x2; close x2 and it's x1.
        m.split("x2", Axis::Row, "x4", "t4");
        m.focus_pane("x1");
        m.focus_pane("x4");
        m.remove_pane("x4");
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
        // The one before is gone too: the next one back that's still there.
        m.split("x2", Axis::Row, "x5", "t5");
        m.focus_pane("x2");
        m.remove_pane("x5");
        m.remove_pane("x2");
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
    }

    #[test]
    fn finishes_you_did_not_watch_are_done_until_seen() {
        let mut m = model_with_one();
        m.set_word("t1", Some("working".into()), Some("claude".into()), false);
        assert_eq!(m.status("t1"), Some("working"));
        m.set_word("t1", Some("idle".into()), None, false);
        assert_eq!(m.status("t1"), Some("done"));
        assert_eq!(m.rollup(&m.all_addresses()), Some("done"));
        m.mark_seen(&["t1".into()]);
        assert_eq!(m.status("t1"), Some("idle"));
        // Watching it finish: straight to idle.
        m.set_word("t1", Some("working".into()), None, true);
        m.set_word("t1", Some("done".into()), None, true);
        assert_eq!(m.status("t1"), Some("idle"));
        m.set_word("t1", Some("blocked".into()), None, true);
        assert_eq!(m.rollup(&m.all_addresses()), Some("blocked"));
    }

    #[test]
    fn a_shared_seen_turn_decides_over_this_screen() {
        let mut m = model_with_one();
        m.set_word("t1", Some("working".into()), None, true);
        m.set_word("t1", Some("idle".into()), None, true);
        assert_eq!(m.status("t1"), Some("idle"));
        // Another client hasn't seen turn 3 (marked unread): done, though we watched.
        assert!(m.set_turn("t1", 3, Some(2)));
        assert_eq!(m.status("t1"), Some("done"));
        assert!(!m.set_turn("t1", 3, Some(2)));
        // Seen elsewhere: idle, though we didn't watch.
        m.set_word("t1", Some("working".into()), None, false);
        m.set_word("t1", Some("idle".into()), None, false);
        m.set_turn("t1", 4, Some(4));
        assert_eq!(m.status("t1"), Some("idle"));
        // Needing you or working beats seen.
        m.set_word("t1", Some("blocked".into()), None, false);
        assert_eq!(m.status("t1"), Some("blocked"));
        // No label: this screen's own rule.
        m.set_word("t1", Some("idle".into()), None, false);
        m.set_turn("t1", 5, None);
        assert_eq!(m.status("t1"), Some("done"));
    }

    #[test]
    fn focusing_another_pane_in_a_zoomed_tab_moves_the_zoom() {
        let mut m = model_with_one();
        assert!(m.split("x1", Axis::Row, "x2", "t2"));
        m.tab_mut("c1").unwrap().zoomed = Some("x2".into());
        assert!(m.focus_pane("x1"));
        assert_eq!(m.tab("c1").unwrap().zoomed.as_deref(), Some("x1"));
        // A tab nobody zoomed stays unzoomed when focus moves.
        m.tab_mut("c1").unwrap().zoomed = None;
        assert!(m.focus_pane("x2"));
        assert_eq!(m.tab("c1").unwrap().zoomed, None);
    }

    #[test]
    fn zooming_a_pane_focuses_it() {
        let mut m = model_with_one();
        // A tab with one pane doesn't zoom.
        assert!(!m.toggle_zoom("x1"));
        assert!(m.split("x1", Axis::Row, "x2", "t2"));
        assert!(m.focus_pane("x2"));
        // Zooming the other pane (its header's button) shows it and gives it the keyboard.
        assert!(m.toggle_zoom("x1"));
        assert_eq!(m.tab("c1").unwrap().zoomed.as_deref(), Some("x1"));
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
        assert_eq!(m.tab("c1").unwrap().before, ["x2"]);
        // Unzooming leaves focus where it is.
        assert!(!m.toggle_zoom("x1"));
        assert_eq!(m.tab("c1").unwrap().zoomed, None);
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
    }

    #[test]
    fn a_tab_left_with_one_pane_is_not_zoomed() {
        let mut m = model_with_one();
        m.split("x1", Axis::Row, "x2", "t2");
        m.split("x2", Axis::Row, "x3", "t3");
        // A hidden pane closes (its program exits): two are left, x1 stays zoomed.
        assert!(m.toggle_zoom("x1"));
        m.remove_pane("x3");
        assert_eq!(m.tab("c1").unwrap().zoomed.as_deref(), Some("x1"));
        // The last hidden pane closes: x1 is the tab's only pane, with nothing to unzoom to.
        m.remove_pane("x2");
        assert_eq!(m.tab("c1").unwrap().zoomed, None);
    }

    #[test]
    fn focus_follows_panes_across_tabs_and_spaces() {
        let mut m = model_with_one();
        m.add_tab("p1", Tab::new("c2", "b", "x2", "t2"));
        assert_eq!(m.focused_pane().as_deref(), Some("x2"));
        m.add_space("p2", "web", "/w", Tab::new("c3", "c", "x3", "t3"));
        assert!(m.focus_pane("x1"));
        assert_eq!(m.active.as_deref(), Some("p1"));
        assert_eq!(m.focused_pane().as_deref(), Some("x1"));
        assert_eq!(
            m.active_tab()
                .map(|c| addresses(c.shown()))
                .unwrap_or_default(),
            ["t1"]
        );
    }
}
