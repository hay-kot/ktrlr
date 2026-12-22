//! Saved views (settings.json `views`): a name for a page tab's query, per kind
//! of page. The page menu opens one as its own tab, and a tab's switcher puts one
//! in place (`.hive/designs/saved-views.html`). A view is the person's
//! preference, so it lives with the other settings and reloads live; the tab
//! keeps its own copy of the query, and the view only labels it.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::tasks_view::group::Group;

/// The kinds of page that have views: the ones whose tab keeps a query.
pub const KINDS: [&str; 2] = ["code", crate::tasks_view::PAGE];

/// The icons a view can show on its tabs (page-bar svgs) and their names in the picker (Hayden,
/// t-obogg7u4: an Inbox or Chats view of the Code page wanted its own icon).
pub const ICONS: [(&str, &str); 11] = [
    ("code", "Code"),
    ("chats", "Chats"),
    ("inbox", "Inbox"),
    ("tasks", "Tasks"),
    ("board", "Board"),
    ("drive", "Drive"),
    ("terminal", "Terminal"),
    ("runs", "Runs"),
    ("flow", "Workflows"),
    ("diff", "Diff"),
    ("conversation", "Conversation"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    /// Stable, so a rename keeps the tabs that came from it.
    pub id: String,
    pub name: String,
    /// The page's own filter text: the sessions filter on Code, the tasks search on Tasks.
    #[serde(default)]
    pub query: String,
    /// Tasks: "board"; None: the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Tasks: how the list is sectioned (`tasks_view::group::Group::key`); None: not grouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Tasks: sections with no tasks show too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_empty: bool,
    /// Code: the sidebar sections it shows (ids of the titled blocks in `sidebar-lists`); the
    /// others hide. None leaves the tab's sections as they are. Pane layout is not part of a view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<String>>,
    /// The icon its tabs show, one of `ICONS`. None: the page's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// How much of its tabs shows, one of `TAB_LOOKS`; None: "full". A tab's own setting (`PageTab::icon_only`) wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
}

/// What a view's `tab` can be: the icon with its label, or the icon alone.
pub const TAB_LOOKS: [&str; 2] = ["full", "icon"];

impl View {
    pub fn icon_only(&self) -> bool {
        self.tab.as_deref() == Some("icon")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Views {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code: Vec<View>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<View>,
}

impl Views {
    pub fn is_empty(&self) -> bool {
        self.code.is_empty() && self.tasks.is_empty()
    }

    pub fn of(&self, kind: &str) -> Result<&[View], String> {
        match kind {
            "code" => Ok(&self.code),
            "tasks" => Ok(&self.tasks),
            _ => Err(no_views(kind)),
        }
    }

    fn of_mut(&mut self, kind: &str) -> Result<&mut Vec<View>, String> {
        match kind {
            "code" => Ok(&mut self.code),
            "tasks" => Ok(&mut self.tasks),
            _ => Err(no_views(kind)),
        }
    }

    pub fn get(&self, kind: &str, id: &str) -> Option<&View> {
        self.of(kind).ok()?.iter().find(|v| v.id == id)
    }

    /// Why settings.json's views can't be used, if they can't.
    pub fn problems(&self) -> Option<String> {
        for kind in KINDS {
            let views = self.of(kind).unwrap_or_default();
            for (i, v) in views.iter().enumerate() {
                if v.id.trim().is_empty() || v.name.trim().is_empty() {
                    return Some(format!("views.{kind}[{i}] needs an id and a name"));
                }
                if views[..i].iter().any(|w| w.id == v.id) {
                    return Some(format!("views.{kind} has two views with the id {:?}", v.id));
                }
                if v.mode.as_deref().is_some_and(|m| kind != crate::tasks_view::PAGE || m != "board") {
                    return Some(format!("views.{kind}[{i}].mode: only a tasks view has one, and it is \"board\""));
                }
                if let Some(group) = v.group.as_deref().filter(|g| kind != crate::tasks_view::PAGE || Group::known(g).is_none()) {
                    return Some(format!("views.{kind}[{i}].group: {group:?} is not one of {} (only a tasks view groups)", Group::names()));
                }
                if v.show_empty && kind != crate::tasks_view::PAGE {
                    return Some(format!("views.{kind}[{i}].show_empty: only a tasks view has groups"));
                }
                if v.sections.is_some() && kind != "code" {
                    return Some(format!("views.{kind}[{i}].sections: only a code view has sidebar sections"));
                }
                if let Some(icon) = v.icon.as_deref().filter(|icon| !is_icon(icon)) {
                    return Some(format!("views.{kind}[{i}].icon: {icon:?} is not one of {}", icon_names()));
                }
                if let Some(tab) = v.tab.as_deref().filter(|tab| !TAB_LOOKS.contains(tab)) {
                    return Some(format!("views.{kind}[{i}].tab: {tab:?} is not one of {}", TAB_LOOKS.join(", ")));
                }
            }
        }
        None
    }

    /// Writes a view: `id` updates that one, else a new one named `name` (its id made from the
    /// name). `sections` (Code) replaces the view's, and None keeps them. `group` and `show_empty`
    /// are a tasks view's list display. Returns its id and the view as it was, for the tabs that
    /// showed it.
    #[allow(clippy::too_many_arguments)]
    pub fn save(
        &mut self,
        kind: &str,
        id: Option<&str>,
        name: Option<&str>,
        query: &str,
        mode: Option<&str>,
        group: Option<&str>,
        show_empty: bool,
        sections: Option<Vec<String>>,
    ) -> Result<(String, Option<View>), String> {
        let tasks = kind == crate::tasks_view::PAGE;
        let mode = mode.filter(|m| *m == "board" && tasks).map(str::to_owned);
        let group = group.filter(|_| tasks).and_then(|g| Group::parse(g).stored());
        let show_empty = show_empty && tasks;
        let sections = sections.filter(|_| kind == "code");
        let query = query.trim().to_owned();
        let views = self.of_mut(kind)?;
        if let Some(id) = id {
            let view = views.iter_mut().find(|v| v.id == id).ok_or_else(|| format!("no {kind} view {id:?}"))?;
            let before = view.clone();
            if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
                view.name = name.to_owned();
            }
            (view.query, view.mode, view.group, view.show_empty) = (query, mode, group, show_empty);
            if sections.is_some() {
                view.sections = sections;
            }
            return Ok((before.id.clone(), Some(before)));
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty()).ok_or("a new view needs a name")?;
        let id = new_id(name, views);
        views.push(View { id: id.clone(), name: name.to_owned(), query, mode, group, show_empty, sections, icon: None, tab: None });
        Ok((id, None))
    }

    /// Puts `view` in place of the one with its id, or after the others.
    pub fn put(&mut self, kind: &str, view: View) {
        let Ok(views) = self.of_mut(kind) else { return };
        match views.iter_mut().find(|v| v.id == view.id) {
            Some(old) => *old = view,
            None => views.push(view),
        }
    }

    /// Sets the icon a view's tabs show; None puts the page's own back.
    pub fn set_icon(&mut self, kind: &str, id: &str, icon: Option<&str>) -> Result<(), String> {
        if let Some(icon) = icon.filter(|icon| !is_icon(icon)) {
            return Err(format!("icon {icon:?} is not one of {}", icon_names()));
        }
        let view = self.of_mut(kind)?.iter_mut().find(|v| v.id == id).ok_or_else(|| format!("no {kind} view {id:?}"))?;
        view.icon = icon.map(str::to_owned);
        Ok(())
    }

    pub fn delete(&mut self, kind: &str, id: &str) -> Result<(), String> {
        let views = self.of_mut(kind)?;
        let before = views.len();
        views.retain(|v| v.id != id);
        if views.len() == before {
            return Err(format!("no {kind} view {id:?}"));
        }
        Ok(())
    }
}

fn is_icon(name: &str) -> bool {
    ICONS.iter().any(|(icon, _)| *icon == name)
}

fn icon_names() -> String {
    ICONS.map(|(icon, _)| icon).join(", ")
}

fn no_views(kind: &str) -> String {
    format!("{kind:?} has no views: views are for {}", KINDS.join(" and "))
}

/// The name in lowercase words joined by dashes, numbered when another view has it.
fn new_id(name: &str, views: &[View]) -> String {
    let words: Vec<String> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let base = if words.is_empty() { "view".to_owned() } else { words.join("-") };
    let taken = |id: &str| views.iter().any(|v| v.id == id);
    std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}-{n}"))).find(|id| !taken(id)).expect("unbounded")
}

/// What a page tab's switcher says: its view's name, else `all`, and whether the tab differs
/// from its view.
pub fn switch_label(page: &str, all: &str) -> (String, bool) {
    let tabs = crate::pages::load(&crate::pages::kinds());
    let views = current();
    let view = tabs.get(page).and_then(|t| Some((t, views.get(&t.kind, t.view.as_deref()?)?)));
    match view {
        Some((tab, view)) => (view.name.clone(), crate::pages::edited(tab, view)),
        None => (all.to_owned(), false),
    }
}

// The window's views, for mods' `views()` and the page titles, which must not read the file on
// every render.
static CURRENT: Mutex<Option<Views>> = Mutex::new(None);

pub fn publish(views: &Views) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(views.clone());
}

pub fn current() -> Views {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: &str, query: &str) -> View {
        View { id: id.into(), name: id.into(), query: query.into(), ..View::default() }
    }

    #[test]
    fn a_new_view_takes_an_id_from_its_name_and_a_saved_one_keeps_it() {
        let mut v = Views::default();
        assert_eq!(v.save("tasks", None, Some("Orchestrator Backlog"), " tag:orchestrator ", Some("board"), None, false, None).unwrap().0, "orchestrator-backlog");
        assert_eq!(v.save("tasks", None, Some("Orchestrator backlog!"), "", None, None, false, None).unwrap().0, "orchestrator-backlog-2");
        let (id, before) = v.save("tasks", Some("orchestrator-backlog"), Some("Backlog"), "tag:orch", None, None, false, None).unwrap();
        assert_eq!((id.as_str(), before.map(|b| b.query)), ("orchestrator-backlog", Some("tag:orchestrator".into())));
        assert_eq!(v.get("tasks", "orchestrator-backlog"), Some(&View { id: "orchestrator-backlog".into(), name: "Backlog".into(), query: "tag:orch".into(), ..View::default() }));
        assert!(v.save("tasks", None, Some("  "), "", None, None, false, None).is_err(), "a new view needs a name");
        assert!(v.save("tasks", Some("nope"), None, "", None, None, false, None).is_err());
        assert!(v.save("inbox", None, Some("x"), "", None, None, false, None).unwrap_err().contains("no views"));
    }

    #[test]
    fn the_guides_example_orchestrator_view_is_a_board_grouped_by_stage() {
        let guide = include_str!("../defaults/AGENTS.md");
        let at = guide.find("\"name\": \"Orchestrator lanes\"").expect("the guide's views example names Orchestrator lanes");
        let line_start = guide[..at].rfind('{').unwrap();
        let line_end = at + guide[at..].find('}').unwrap() + 1;
        let view: View = serde_json::from_str(&guide[line_start..line_end]).expect("the example is a view");
        assert_eq!(
            view,
            View { id: "orch".into(), name: "Orchestrator lanes".into(), query: "tag:orchestrator".into(), mode: Some("board".into()), group: Some("tag:stage".into()), ..View::default() }
        );
        assert_eq!(Group::known(view.group.as_deref().unwrap()), Some(Group::Tag("stage".into())));
        assert!(!guide.contains("Orchestrator Backlog"), "the old example is gone from the guide");
    }

    #[test]
    fn a_tasks_view_keeps_its_group_and_show_empty_through_serde_and_a_save() {
        let mut v = Views::default();
        v.save("tasks", None, Some("Lanes"), "tag:orchestrator", None, Some("status"), true, None).unwrap();
        assert_eq!((v.tasks[0].group.as_deref(), v.tasks[0].show_empty), (Some("status"), true));
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["tasks"][0]["group"], "status");
        assert_eq!(json["tasks"][0]["show_empty"], true);
        assert_eq!(serde_json::from_value::<Views>(json).unwrap(), v, "the round trip keeps the display");
        let plain = serde_json::to_value(view("plain", "")).unwrap();
        assert!(plain.get("group").is_none() && plain.get("show_empty").is_none(), "defaults are not written: {plain}");
        assert_eq!(serde_json::from_str::<View>(r#"{"id":"a","name":"A"}"#).unwrap().group, None, "a view saved before groups still loads");

        v.save("tasks", Some("lanes"), None, "tag:orchestrator", None, Some("none"), false, None).unwrap();
        assert_eq!((v.tasks[0].group.clone(), v.tasks[0].show_empty), (None, false), "a save with no group clears it");
        v.save("code", None, Some("C"), "", None, Some("status"), true, None).unwrap();
        assert_eq!((v.code[0].group.clone(), v.code[0].show_empty), (None, false), "Code has no groups");
        assert_eq!(v.problems(), None);
        v.tasks[0].group = Some("lane".into());
        assert!(v.problems().unwrap().contains("group"), "settings.json can't name a group that does not exist");
        v.tasks[0].group = Some("tag:".into());
        assert!(v.problems().unwrap().contains("group"), "a tag group needs its namespace");
        v.tasks[0].group = Some("tag:stage".into());
        assert_eq!(v.problems(), None, "any tag namespace is a group");
        v.tasks[0].group = Some("status".into());
        assert_eq!(v.problems(), None);
        v.code[0].group = Some("status".into());
        assert!(v.problems().unwrap().contains("group"));
    }

    #[test]
    fn only_a_tasks_view_has_a_board_and_ids_are_unique() {
        let mut v = Views::default();
        v.save("code", None, Some("Watched"), "tag:watched", Some("board"), None, false, Some(vec!["sessions".into()])).unwrap();
        assert_eq!(v.code[0].mode, None, "Code has no board");
        assert_eq!(v.code[0].sections.as_deref(), Some(&["sessions".to_owned()][..]));
        v.save("code", Some("watched"), None, "tag:watched", None, None, false, None).unwrap();
        assert!(v.code[0].sections.is_some(), "a save that knows no sections keeps them");
        v.save("tasks", None, Some("T"), "", None, None, false, Some(vec!["x".into()])).unwrap();
        assert_eq!(v.tasks[0].sections, None, "Tasks has no sidebar sections");
        v.tasks.clear();
        assert_eq!(v.problems(), None);
        v.code.push(view("watched", ""));
        assert!(v.problems().unwrap().contains("two views"));
        v.code.pop();
        v.code[0].mode = Some("board".into());
        assert!(v.problems().unwrap().contains("mode"));
        v.code[0].mode = None;
        v.tasks.push(view("", ""));
        assert!(v.problems().unwrap().contains("needs an id"));
    }

    #[test]
    fn a_view_takes_one_of_the_picker_icons_and_keeps_it_through_a_save() {
        let mut v = Views { code: vec![view("inbox", "kind:inbox")], tasks: vec![] };
        v.set_icon("code", "inbox", Some("inbox")).unwrap();
        v.save("code", Some("inbox"), Some("Work inbox"), "kind:inbox tag:work", None, None, false, None).unwrap();
        assert_eq!(v.code[0].icon.as_deref(), Some("inbox"), "a save keeps the icon");
        assert!(v.set_icon("code", "inbox", Some("rocket")).unwrap_err().contains("not one of"));
        assert!(v.set_icon("code", "nope", Some("inbox")).is_err());
        assert_eq!(v.problems(), None);
        v.code[0].icon = Some("rocket".into());
        assert!(v.problems().unwrap().contains("icon"), "settings.json can't name an icon the picker lacks");
        v.set_icon("code", "inbox", None).unwrap();
        assert_eq!(v.code[0].icon, None);
    }

    #[test]
    fn a_view_says_how_its_tabs_look_and_keeps_it_through_a_save() {
        let text = r#"{"code":[{"id":"t","name":"Terminals","query":"kind:terminal","tab":"icon"},{"id":"f","name":"F","tab":"full"},{"id":"n","name":"N"}]}"#;
        let mut v: Views = serde_json::from_str(text).unwrap();
        assert_eq!(v.problems(), None);
        assert_eq!(v.code.iter().map(View::icon_only).collect::<Vec<_>>(), [true, false, false]);
        assert!(serde_json::to_value(&v.code[2]).unwrap().get("tab").is_none(), "the default is not written");
        v.save("code", Some("t"), None, "kind:terminal machine:box", None, None, false, None).unwrap();
        assert!(v.code[0].icon_only(), "a save keeps it");
        v.code[0].tab = Some("slim".into());
        assert!(v.problems().unwrap().contains("views.code[0].tab"));
    }

    #[test]
    fn every_picker_icon_ships_in_the_page_bar() {
        for (icon, _) in ICONS {
            assert_eq!(crate::features::page_icon(icon), icon, "page-bar/{icon}.svg ships");
        }
    }

    #[test]
    fn delete_takes_one_view() {
        let mut v = Views { code: vec![view("a", ""), view("b", "")], tasks: vec![] };
        v.delete("code", "a").unwrap();
        assert_eq!(v.code, [view("b", "")]);
        assert!(v.delete("code", "a").is_err());
    }
}
