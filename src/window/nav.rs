//! `nav.go`: the one route from a "go to" (palette, notifications, chips, links) to the page tab, space, tab and pane
//! that show the target. `crate::nav` picks the page tab; this side gathers its facts and applies the route.

use gpui::{Context, Window};
use serde_json::{Value, json};

use super::{AppWindow, layout_has_pane_area};
use crate::model;
use crate::sessions::filter::{Filter, Kind};
use crate::sessions::tree::{Action, NodeId};

/// What `nav.go` was asked for, resolved to the space that holds it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    /// A session or chat, by id; it may have no space in the window.
    Session(String),
    /// A terminal by address: its pane when the window has one, else its session.
    Terminal(String),
    /// An agent of a session, by name: its pane when the window has one (its terminal's, or its conversation's), else its conversation
    /// opens in a tab, else the session.
    Agent {
        session: String,
        agent: String,
    },
    Tab(String),
    Pane(String),
}

impl Target {
    pub(super) fn from_args(a: &Value) -> Result<Target, String> {
        let arg = |k: &str| a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let given: Vec<Target> =
            [arg("session").map(|id| Target::Session(crate::daemon::own_id(&id))), arg("terminal").map(Target::Terminal), arg("tab").map(Target::Tab), arg("pane").map(Target::Pane)]
                .into_iter()
                .flatten()
                .collect();
        match <[Target; 1]>::try_from(given) {
            Ok([t]) => Ok(t),
            Err(_) => Err("nav.go takes one of session, terminal, tab or pane".into()),
        }
    }
}

impl AppWindow {
    /// `nav.go`'s target. A terminal given with its session goes to the session once the terminal is gone: a toast or a
    /// bell row outlives the agent it is about (an ended chat, a stopped session).
    pub(super) fn nav_target(&self, a: &Value) -> Result<Target, String> {
        let arg = |k: &str| a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        if let (Some(terminal), Some(_)) = (arg("terminal"), arg("session")) {
            let wanted = Target::Terminal(terminal.to_owned());
            if self.target_space(&wanted) != (None, None) {
                return Ok(wanted);
            }
            let mut rest = a.clone();
            rest.as_object_mut().map(|o| o.remove("terminal"));
            return self.nav_target(&rest);
        }
        if let Some(agent) = arg("agent") {
            let session = arg("session").map(crate::daemon::own_id).ok_or("nav.go takes agent with its session")?;
            if arg("terminal").is_some() || arg("tab").is_some() || arg("pane").is_some() {
                return Err("nav.go takes agent only with its session".into());
            }
            let runs = crate::sessions::agents::item(&session).is_some_and(|item| crate::sessions::agents::named(&item, agent).is_some_and(crate::sessions::agents::is_running));
            return Ok(if runs { Target::Agent { session, agent: agent.to_owned() } } else { Target::Session(session) });
        }
        Target::from_args(a)
    }

    /// The pane that shows agent `agent` of `session`: its conversation pane, else its terminal's.
    fn agent_pane(&self, session: &str, agent: &str) -> Option<String> {
        let space = self.model.space(session)?;
        let conversation =
            space.tabs.iter().flat_map(|t| t.root.panes()).find(
                |n| matches!(n.content(), Some(crate::layout::Content::View { view, props }) if view == crate::conversation_view::VIEW && crate::sessions::agents::of_pane(props) == Some(agent)),
            );
        let terminal = || {
            let item = crate::sessions::agents::item(session)?;
            self.model.pane_of(crate::sessions::agents::named(&item, agent)?["terminal"].as_str()?)
        };
        conversation.map(|n| n.id.clone()).or_else(terminal)
    }

    /// The space a target lives in, if the window has one, and the daemon session it belongs to, if any.
    fn target_space(&self, target: &Target) -> (Option<String>, Option<String>) {
        let space = match target {
            Target::Session(id) => self.model.space(id).map(|s| s.id.clone()),
            Target::Terminal(addr) => self.model.pane_of(addr).and_then(|p| self.model.space_of(&p)).map(|s| s.id.clone()),
            Target::Agent { session, .. } => self.model.space(session).map(|s| s.id.clone()),
            Target::Tab(id) | Target::Pane(id) => self.model.space_of(id).map(|s| s.id.clone()),
        };
        let session = match target {
            Target::Session(id) | Target::Agent { session: id, .. } => Some(id.clone()),
            Target::Terminal(addr) => space.clone().filter(|s| self.session_item(s).is_some()).or_else(|| {
                crate::daemon::with_sessions(|d| d.items.iter().find(|(_, s)| s["terminals"].as_array().is_some_and(|ts| ts.iter().any(|x| x["address"] == addr.as_str()))).map(|(id, _)| id.clone()))
            }),
            _ => space.clone().filter(|s| self.session_item(s).is_some()),
        };
        (space, session)
    }

    /// Whether a Code tab's filter lists what is in `space` (a session's, or plain terminals') or the session `session`.
    fn filter_lists(&self, filter: &Filter, space: Option<&str>, session: Option<&str>) -> bool {
        if let Some(id) = session {
            let Some(s) = self.sessions().iter().find(|s| s.id == id).cloned() else { return filter.shows(Kind::Session) };
            let inherited = if s.chat {
                crate::daemon::with_workspaces(|w| w.items.values().find(|v| v["id"].as_str() == s.workspace.as_deref()).map(|v| crate::session_tags::tags_of(&v["tags"]))).unwrap_or_default()
            } else {
                vec![]
            };
            return filter.matches_with(&s, &inherited);
        }
        match space.and_then(|id| self.model.space(id)) {
            Some(p) if p.is_window_space() => true,
            Some(p) => filter.shows(Kind::Terminal) && filter.shows_machine(p.machine.as_deref()),
            None => true,
        }
    }

    /// Whether the page tab `tab` may keep showing `space`: its layout can show it and its filter lists it.
    pub(super) fn page_lists(&self, tab: &crate::pages::PageTab, space: &str) -> bool {
        if !self.page_shows(tab, space) {
            return false;
        }
        // Before the daemon lists its sessions a remembered one can't be checked: keep it.
        if !crate::daemon::with_sessions(|d| d.loaded) {
            return true;
        }
        if model::is_page_space(space) || tab.kind == crate::tasks_view::PAGE {
            return true;
        }
        let session = self.session_item(space).is_some().then_some(space);
        self.filter_lists(&Filter::parse(tab.query.as_deref().unwrap_or_default()), Some(space), session)
    }

    /// `nav.go`: shows the target in the page tab `crate::nav` picks, then its space, tab and pane, with the keyboard on it.
    pub(super) fn nav_go(&mut self, target: Target, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        // A terminal the shown layout draws as a block of its own is not in a page tab's pane area: focus it in place.
        if let Target::Terminal(addr) = &target
            && self.shown_chrome().visible_blocks().iter().any(|n| n.terminal() == Some(addr.as_str()))
        {
            self.dispatch("pane.focus", &json!({ "terminal": addr }), person, window, cx);
            return Ok(json!({ "terminal": addr }));
        }
        let (space, session) = self.target_space(&target);
        if space.is_none() && session.is_none() {
            return Err(match &target {
                Target::Session(id) | Target::Agent { session: id, .. } => format!("no session {id:?}"),
                Target::Terminal(a) => format!("no terminal {a:?}"),
                Target::Tab(id) => format!("no tab {id:?}"),
                Target::Pane(id) => format!("no pane {id:?}"),
            });
        }
        // A target on a machine the window's scope leaves out shows every machine again, so its row is listed.
        if let Some(machine) = self.target_machine(space.as_deref(), session.as_deref())
            && !crate::machine_scope::get().shows(Some(&machine))
        {
            crate::machine_scope::set(None);
            self.publish(cx);
            self.republish_notifications(cx);
        }
        let page = self.nav_page(space.as_deref(), session.as_deref());
        match &page {
            crate::nav::Pick::Page(id) if crate::pages::load(&crate::pages::kinds()).active.as_deref() != Some(id.as_str()) => self.dispatch("page.select", &json!({ "id": id }), person, window, cx),
            crate::nav::Pick::Page(_) => {}
            crate::nav::Pick::NewCode => self.dispatch("page.open", &json!({ "kind": "code", "new": true }), person, window, cx),
        }
        // A tab arriving with nothing to show would open its first item later: the target is what it shows.
        self.first_item_for = None;
        self.empty_session = None;
        match (&target, &space) {
            (Target::Tab(id), _) => {
                self.model.select_tab(id);
            }
            (Target::Pane(id), _) => {
                self.model.focus_pane(id);
                self.focused_pane = None;
                self.agent = self.model.address_of(id);
            }
            (Target::Terminal(addr), Some(_)) => self.focus_agent(addr),
            (Target::Agent { session, agent }, _) => match self.agent_pane(session, agent) {
                Some(pane) => {
                    self.model.focus_pane(&pane);
                    self.focused_pane = None;
                    self.agent = self.model.address_of(&pane);
                }
                None if crate::sessions::agents::item(session).is_some_and(|item| crate::sessions::agents::named(&item, agent).is_some_and(crate::sessions::agents::in_conversation)) => {
                    self.open_unshown_conversation(session, agent, window, cx)
                }
                None => self.session_tree_open(Some(Action::Open(NodeId::Session(session.clone()))), window, cx),
            },
            (_, Some(space)) => self.model.active = Some(space.clone()),
            (_, None) => {
                let id = session.clone().unwrap_or_default();
                self.session_tree_open(Some(Action::Open(NodeId::Session(id))), window, cx);
            }
        }
        self.refocus_pane(window, cx);
        let page = crate::pages::load(&crate::pages::kinds()).active;
        Ok(json!({ "page": page, "space": self.model.active, "tab": self.model.active_tab().map(|t| t.id.clone()), "pane": self.model.focused_pane() }))
    }

    /// Shows a session that just started or was made: in the shown page tab when it lists it (the person started it
    /// there), else where `nav.go` takes it, so a session made from a Chats or a tag's tab is not shown in a tab that
    /// hides it.
    pub(super) fn show_arrived(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = crate::pages::load(&crate::pages::kinds());
        if tabs.active_tab().filter(|t| t.kind == self.layout_name).is_some_and(|t| self.page_lists(t, &id)) {
            self.model.active = Some(id);
            return;
        }
        if let Err(e) = self.nav_go(Target::Session(id.clone()), false, window, cx) {
            tracing::warn!("showing the new session {id}: {e}");
            self.model.active = Some(id);
        }
    }

    /// The machine a target lives on; none for a space of the window's own, which every scope shows.
    fn target_machine(&self, space: Option<&str>, session: Option<&str>) -> Option<String> {
        if let Some(machine) = session.and_then(|id| crate::daemon::with_sessions(|d| d.items.get(id).map(|s| crate::daemon::machine_of(s).to_owned()))) {
            return Some(machine);
        }
        let space = self.model.space(space?)?;
        (!space.is_window_space()).then(|| space.machine.clone().unwrap_or_else(|| crate::daemon::LOCAL_MACHINE.to_owned()))
    }

    /// The page tab a target goes to (`crate::nav::pick`).
    fn nav_page(&self, space: Option<&str>, session: Option<&str>) -> crate::nav::Pick {
        let tabs = crate::pages::load(&crate::pages::kinds());
        // A page's own space (a form opened on it) belongs to that page alone.
        if let Some(own) = space.filter(|s| model::is_page_space(s)) {
            if let Some(tab) = tabs.open.iter().find(|t| model::page_space(&t.id) == own) {
                return crate::nav::Pick::Page(tab.id.clone());
            }
        }
        let holds_id = space.or(session);
        let pages: Vec<crate::nav::Page> = tabs
            .open
            .iter()
            .map(|t| {
                let shown = tabs.active.as_deref() == Some(t.id.as_str());
                let held = if shown { self.shown_empty_session().or_else(|| self.model.active.clone()) } else { t.space.clone() };
                crate::nav::Page {
                    id: t.id.clone(),
                    pane_area: t.kind == "code" || layout_has_pane_area(&t.kind),
                    filter: Filter::parse(if t.kind == crate::tasks_view::PAGE { "" } else { t.query.as_deref().unwrap_or_default() }),
                    holds: held.is_some() && held.as_deref() == holds_id,
                    shown,
                    shown_at: t.shown_at.unwrap_or_default(),
                }
            })
            .collect();
        let scope = crate::machine_scope::get();
        let scoped: Vec<crate::nav::Page> = pages.iter().cloned().map(|p| crate::nav::Page { filter: p.filter.within(scope.clone()), ..p }).collect();
        match crate::nav::pick(&scoped, |filter| self.filter_lists(filter, space, session)) {
            // Outside the window's machine scope no tab lists it, a new one neither: it shows where the tab filters alone would.
            crate::nav::Pick::NewCode => crate::nav::pick(&pages, |filter| self.filter_lists(filter, space, session)),
            pick => pick,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Target;
    use serde_json::json;

    #[test]
    fn a_target_is_exactly_one_thing() {
        assert_eq!(Target::from_args(&json!({ "session": "box/s-1" })), Ok(Target::Session("box/s-1".into())));
        assert_eq!(Target::from_args(&json!({ "terminal": "t9" })), Ok(Target::Terminal("t9".into())));
        assert!(Target::from_args(&json!({})).is_err());
        assert!(Target::from_args(&json!({ "session": "s-1", "pane": "p" })).is_err());
    }
}
