//! View tabs of a coding session: the tasks view (and later others) that sit
//! beside a session's terminal tabs. A kind comes from a feature's
//! `adds.views`; a tab is one open view of a kind, with its own id so it keeps
//! its own state.
//!
//! The window owns this state (saved in shared.json like the page tabs), not a
//! layout file: which views a session has open is about the window.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewTab {
    pub id: String,
    pub kind: String,
    /// The machine of the tab's space (None: this computer), kept with the tab
    /// so a view never assumes where its session lives.
    #[serde(default)]
    pub machine: Option<String>,
}

/// One session's view tabs. `active` None shows the session's terminal tab.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceViews {
    pub open: Vec<ViewTab>,
    pub active: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Views {
    spaces: BTreeMap<String, SpaceViews>,
}

impl Views {
    #[cfg(test)]
    pub fn space(&self, space: &str) -> Option<&SpaceViews> {
        self.spaces.get(space)
    }

    /// The active view tab of a space.
    pub fn active_tab(&self, space: &str) -> Option<&ViewTab> {
        let views = self.spaces.get(space)?;
        let id = views.active.as_deref()?;
        views.open.iter().find(|t| t.id == id)
    }

    pub fn get(&self, id: &str) -> Option<&ViewTab> {
        self.spaces.values().flat_map(|v| &v.open).find(|t| t.id == id)
    }

    /// The space a view tab belongs to.
    pub fn space_of(&self, id: &str) -> Option<&str> {
        self.spaces.iter().find(|(_, v)| v.open.iter().any(|t| t.id == id)).map(|(s, _)| s.as_str())
    }

    /// Opens a new view tab of `kind` in a space and shows it.
    pub fn open(&mut self, space: &str, kind: &str, machine: Option<String>) -> String {
        let id = (1..).map(|n| format!("view-{kind}-{n}")).find(|id| self.get(id).is_none()).expect("unbounded");
        let views = self.spaces.entry(space.to_owned()).or_default();
        views.open.push(ViewTab { id: id.clone(), kind: kind.to_owned(), machine });
        views.active = Some(id.clone());
        id
    }

    /// Shows a view tab; false when there is none with that id.
    pub fn select(&mut self, id: &str) -> bool {
        let Some(views) = self.spaces.values_mut().find(|v| v.open.iter().any(|t| t.id == id)) else { return false };
        views.active = Some(id.to_owned());
        true
    }

    /// Closes a view tab. Closing the active one goes back to the terminal tab.
    pub fn close(&mut self, id: &str) -> bool {
        let Some(views) = self.spaces.values_mut().find(|v| v.open.iter().any(|t| t.id == id)) else { return false };
        views.open.retain(|t| t.id != id);
        if views.active.as_deref() == Some(id) {
            views.active = None;
        }
        true
    }

    /// Shows the space's terminal tab again.
    pub fn clear_active(&mut self, space: &str) {
        if let Some(views) = self.spaces.get_mut(space) {
            views.active = None;
        }
    }

    /// Drops the spaces that are gone and the tabs whose kind is no longer offered.
    pub fn prune(&mut self, spaces: &[String], kinds: &[crate::features::SessionView]) {
        self.spaces.retain(|id, _| spaces.contains(id));
        for views in self.spaces.values_mut() {
            views.open.retain(|t| kinds.iter().any(|k| k.kind == t.kind));
            if !views.active.as_ref().is_some_and(|a| views.open.iter().any(|t| &t.id == a)) {
                views.active = None;
            }
        }
        self.spaces.retain(|_, v| !v.open.is_empty());
    }

    /// What mods read in `spaces()[].views`.
    pub fn shown(&self, space: &str, kinds: &[crate::features::SessionView]) -> Vec<Value> {
        let Some(views) = self.spaces.get(space) else { return Vec::new() };
        views
            .open
            .iter()
            .filter_map(|t| {
                let k = kinds.iter().find(|k| k.kind == t.kind)?;
                Some(json!({ "id": t.id, "kind": t.kind, "machine": t.machine, "title": k.title, "icon": k.icon, "active": views.active.as_deref() == Some(&t.id) }))
            })
            .collect()
    }
}

/// The `owner/name` of a repo key, or None when the key is a path (a repo
/// without a remote is keyed by its git dir).
pub fn repo_slug(key: &str) -> Option<String> {
    let mut parts = key.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let plain = |s: &str| !s.is_empty() && !s.starts_with(['.', '~']) && !s.contains([':', '\\']);
    (parts.next().is_none() && plain(owner) && plain(name)).then(|| key.to_owned())
}

const KEY: &str = "session.views";

/// The views as saved, pruned to the spaces there are and the kinds offered.
pub fn load(spaces: &[String]) -> Views {
    let mut views: Views = crate::mods::shared(KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    views.prune(spaces, &crate::features::views());
    views
}

/// Saves the views where every mod can read them (and re-render).
pub fn save(views: &Views) {
    let value = serde_json::to_value(views).expect("views serialize");
    if crate::mods::shared(KEY).as_ref() != Some(&value) {
        crate::mods::set_shared(KEY.into(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::SessionView;

    fn kind(kind: &str) -> SessionView {
        SessionView { kind: kind.into(), title: kind.to_uppercase(), icon: kind.into(), view: kind.into() }
    }

    #[test]
    fn opening_makes_a_unique_active_tab() {
        let mut v = Views::default();
        assert_eq!(v.open("s1", "tasks", None), "view-tasks-1");
        assert_eq!(v.open("s1", "tasks", None), "view-tasks-2");
        assert_eq!(v.open("s2", "tasks", None), "view-tasks-3", "ids are unique across spaces");
        assert_eq!(v.active_tab("s1").unwrap().id, "view-tasks-2");
        assert_eq!(v.active_tab("s2").unwrap().id, "view-tasks-3");
    }

    #[test]
    fn a_repo_slug_is_owner_slash_name_not_a_path() {
        assert_eq!(repo_slug("hay-kot/ktrlr").as_deref(), Some("hay-kot/ktrlr"));
        assert_eq!(repo_slug("/home/me/repo/.git"), None);
        assert_eq!(repo_slug("C:/Users/me/repo"), None);
        assert_eq!(repo_slug("~/code/repo"), None);
        assert_eq!(repo_slug("repo"), None);
        assert_eq!(repo_slug("a/b/c"), None);
    }

    #[test]
    fn selecting_and_clearing() {
        let mut v = Views::default();
        v.open("s1", "tasks", None);
        v.open("s1", "tasks", None);
        assert!(v.select("view-tasks-1"));
        assert_eq!(v.active_tab("s1").unwrap().id, "view-tasks-1");
        assert!(!v.select("nope"));
        v.clear_active("s1");
        assert_eq!(v.active_tab("s1"), None);
        assert_eq!(v.space("s1").unwrap().open.len(), 2, "clearing keeps the tabs");
    }

    #[test]
    fn closing_the_active_tab_shows_the_terminal() {
        let mut v = Views::default();
        v.open("s1", "tasks", None);
        v.open("s1", "tasks", None);
        assert!(v.close("view-tasks-2"));
        assert_eq!(v.active_tab("s1"), None);
        assert!(v.select("view-tasks-1"));
        assert!(v.close("view-tasks-1"));
        assert!(!v.close("view-tasks-1"));
        assert_eq!(v.open("s1", "tasks", None), "view-tasks-1", "ids are reused once free");
    }

    #[test]
    fn closing_a_background_tab_keeps_the_active_one() {
        let mut v = Views::default();
        v.open("s1", "tasks", None);
        v.open("s1", "tasks", None);
        v.close("view-tasks-1");
        assert_eq!(v.active_tab("s1").unwrap().id, "view-tasks-2");
    }

    #[test]
    fn prune_drops_gone_spaces_and_kinds_no_longer_offered() {
        let mut v = Views::default();
        v.open("s1", "tasks", None);
        v.open("s1", "drive", None);
        v.open("gone", "tasks", None);
        v.prune(&["s1".into()], &[kind("tasks")]);
        assert_eq!(v.space("gone"), None);
        let s1 = v.space("s1").unwrap();
        assert_eq!(s1.open.len(), 1);
        assert_eq!(s1.active, None, "the active tab was a dropped kind");
        v.prune(&["s1".into()], &[]);
        assert_eq!(v.space("s1"), None);
    }

    #[test]
    fn shown_lists_titles_and_which_is_active() {
        let mut v = Views::default();
        v.open("s1", "tasks", None);
        let shown = v.shown("s1", &[kind("tasks")]);
        assert_eq!(shown, [json!({ "id": "view-tasks-1", "kind": "tasks", "machine": null, "title": "TASKS", "icon": "tasks", "active": true })]);
        assert!(v.shown("s2", &[kind("tasks")]).is_empty());
    }
}
