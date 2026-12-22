//! The page tabs across the top of the window. A kind of page (features.rs
//! `pages`: Code, Tasks, a layout of your own) is a layout; a tab is one open
//! page of a kind. The bar shows only what the person opened: a new window
//! has Code, the page menu opens any kind, and every tab closes. A single kind
//! (Inbox, Runs) has at most one tab; others (Code, Tasks) open a new tab each time,
//! so two Tasks tabs keep their own view state. The bar never ends empty:
//! closing the last tab leaves Code. Pinned tabs are one group at the left:
//! a tab moves inside its group, a new one opens after the pins, and a pin
//! closes only once it is unpinned.
//!
//! The window owns this list (saved with the window state), not a layout
//! file: which pages are open is about the window, and the layouts stay
//! replaceable underneath.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageTab {
    pub id: String,
    /// The page kind: its layout name.
    pub kind: String,
    /// A name the person gave it; None: the kind's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Kept in the group at the left of the bar, and not closed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Whether it shows its icon alone; None: as its view says (`views::View::tab`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_only: Option<bool>,
    /// The saved view it opened from (`views.<kind>[].id` in settings.json). It only labels the
    /// tab: `query` and `mode` are the tab's own copy, and they are what it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// What it lists: a Code tab's sidebar filter (`sessions::filter`), a Tasks tab's search
    /// (`tasks_view::query`); None: all. Saved tabs from before views call it `filter`.
    #[serde(default, alias = "filter", skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// A Tasks tab's "board"; None: the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// A Tasks tab's list grouping (`tasks_view::group::Group::key`); None: not grouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// A Tasks tab shows sections with no tasks too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_empty: bool,
    /// The folds a Tasks tab's sections were set to (`tasks_view::group::Display::folds`); a section not named starts as its group says.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub folds: std::collections::BTreeMap<String, bool>,
    /// A Tasks tab's list sort (`tasks_view::group::Sort::key`); None: the work order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    /// The space (session or terminals) it showed when another tab took over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// When it was last shown, in Unix ms: a go-to picks the most recent of two equal tabs (`nav`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_at: Option<u64>,
}

impl PageTab {
    /// How a Tasks tab shows its list.
    pub fn display(&self) -> crate::tasks_view::group::Display {
        use crate::tasks_view::group::{Display, Group, Sort};
        Display { group: self.group.as_deref().map(Group::parse).unwrap_or_default(), show_empty: self.show_empty, folds: self.folds.clone(), sort: self.sort.as_deref().and_then(Sort::parse) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tabs {
    pub open: Vec<PageTab>,
    pub active: Option<String>,
    /// Tabs whose kind is not offered right now, each with its place in the bar. A kind comes and
    /// goes with things the person did not ask to close (a feature switch, a layout file set
    /// aside during an upgrade, a mod that is missing for a moment), so its tabs wait here,
    /// saved, and come back where they were. Only `close` drops a tab.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked: Vec<Parked>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parked {
    /// Its index in the bar when it left.
    pub at: usize,
    pub tab: PageTab,
}

/// A kind as tabs need it, from a `features::pages` entry.
#[derive(Clone, Debug)]
pub struct Kind {
    pub layout: String,
    pub title: String,
    pub icon: String,
    pub single: bool,
    pub feature: Option<String>,
}

impl Kind {
    pub fn from_value(v: &Value) -> Option<Kind> {
        Some(Kind {
            layout: v["layout"].as_str()?.to_owned(),
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            icon: v["icon"].as_str().unwrap_or("page").to_owned(),
            single: v["single"].as_bool().unwrap_or(false),
            feature: v["feature"].as_str().map(str::to_owned),
        })
    }
}

/// Page kinds that no longer exist, each with the kind that took over. A saved tab of one
/// becomes the other, and `page.open` of it shows the other.
const SUCCESSORS: &[(&str, &str)] = &[("chats", "code")];

/// The kind that replaced `kind`, if it is retired.
pub fn successor(kind: &str) -> Option<&'static str> {
    SUCCESSORS.iter().find(|(old, _)| *old == kind).map(|(_, new)| *new)
}

impl Tabs {
    /// Turns saved tabs of a retired kind into its successor: dropped when the successor already
    /// has a tab (two Code tabs would split one person's layout state), else converted. A kind
    /// that is still offered, such as a layout of the person's own with the old name, is theirs
    /// and stays.
    fn retire_kinds(&mut self, kinds: &[Kind]) {
        for (old, new) in SUCCESSORS {
            if kinds.iter().any(|k| k.layout == *old) {
                continue;
            }
            let mut has_new = self.open.iter().chain(self.parked.iter().map(|p| &p.tab)).any(|t| t.kind == *new);
            let was_active = self.active_tab().is_some_and(|t| t.kind == *old);
            let mut keep = |tab: &mut PageTab| {
                if tab.kind != *old {
                    return true;
                }
                let first = !has_new;
                if first {
                    *tab = PageTab { id: (*new).to_owned(), kind: (*new).to_owned(), pinned: tab.pinned, icon_only: tab.icon_only, ..PageTab::default() };
                    has_new = true;
                }
                first
            };
            self.open.retain_mut(&mut keep);
            self.parked.retain_mut(|p| keep(&mut p.tab));
            if was_active {
                self.active = self.open.iter().find(|t| t.kind == *new).map(|t| t.id.clone());
            }
        }
    }

    /// Fits the tabs to the kinds offered now: a tab whose kind is offered shows, in the person's
    /// order; one whose kind is not waits in `parked` and comes back to its place when the kind
    /// does. With none shown, the first kind (Code) opens. A single kind's tab id is its kind, so
    /// its view state survives closing and opening it again.
    pub fn sync(&mut self, kinds: &[Kind]) {
        let offered = |t: &PageTab| kinds.iter().any(|k| k.layout == t.kind);
        let mut open = self.open.clone();
        let mut parked = std::mem::take(&mut self.parked);
        parked.sort_by_key(|p| p.at);
        for p in parked.extract_if(.., |p| offered(&p.tab)) {
            open.insert(p.at.min(open.len()), p.tab);
        }
        let mut at = 0;
        open.retain(|t| {
            let keep = offered(t);
            if !keep {
                parked.push(Parked { at, tab: t.clone() });
            }
            at += 1;
            keep
        });
        open.dedup_by(|a, b| a.id == b.id);
        pins_first(&mut open);
        self.parked = parked;
        if open.is_empty()
            && let Some(first) = kinds.first()
        {
            open.push(PageTab { id: self.new_id_among(&open, first), kind: first.layout.clone(), ..PageTab::default() });
        }
        if open != self.open {
            self.open = open;
        }
        if !self.active.as_ref().is_some_and(|a| self.open.iter().any(|t| &t.id == a)) {
            self.active = self.open.first().map(|t| t.id.clone());
        }
    }

    fn new_id(&self, kind: &Kind) -> String {
        self.new_id_among(&self.open, kind)
    }

    /// An id no open or parked tab has, so a parked tab never comes back beside a namesake.
    fn new_id_among(&self, open: &[PageTab], kind: &Kind) -> String {
        if kind.single {
            return kind.layout.clone();
        }
        let taken = |id: &str| open.iter().chain(self.parked.iter().map(|p| &p.tab)).any(|t| t.id == id);
        (1..).map(|n| format!("{}-{n}", kind.layout)).find(|id| !taken(id)).expect("unbounded")
    }

    fn pins(&self) -> usize {
        self.open.iter().filter(|t| t.pinned).count()
    }

    /// Pins a tab at the end of the pinned group, or unpins it to the start of the rest.
    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Result<(), String> {
        let at = self.open.iter().position(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        if self.open[at].pinned != pinned {
            let mut tab = self.open.remove(at);
            tab.pinned = pinned;
            self.open.insert(self.pins(), tab);
        }
        Ok(())
    }

    /// Shows a tab as its icon alone, or in full; None: as its view says.
    pub fn set_icon_only(&mut self, id: &str, on: Option<bool>) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        tab.icon_only = on;
        Ok(())
    }

    /// Moves a tab to `index` (0 = first), or `by` places, wrapping. It stays in its group, the pinned tabs or the rest.
    pub fn move_tab(&mut self, id: &str, index: Option<usize>, by: Option<i64>) -> Result<(), String> {
        let at = self.open.iter().position(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        let pins = self.pins();
        let (first, end) = if self.open[at].pinned { (0, pins) } else { (pins, self.open.len()) };
        let to = match (index, by) {
            (Some(i), _) => i.clamp(first, end - 1),
            (None, Some(by)) => first + ((at - first) as i64 + by).rem_euclid((end - first) as i64) as usize,
            (None, None) => return Err("page.move needs index or by".into()),
        };
        let tab = self.open.remove(at);
        self.open.insert(to, tab);
        Ok(())
    }

    /// Sets a tab's query; an empty one shows everything.
    pub fn set_query(&mut self, id: &str, query: &str) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        let query = query.trim();
        tab.query = (!query.is_empty()).then(|| query.to_owned());
        Ok(())
    }

    /// Sets a Tasks tab's list or board.
    pub fn set_mode(&mut self, id: &str, mode: &str) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        tab.mode = (mode == "board").then(|| mode.to_owned());
        Ok(())
    }

    /// Sets a Tasks tab's grouping, empty groups and section folds.
    pub fn set_display(&mut self, id: &str, display: &crate::tasks_view::group::Display) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        tab.group = display.group.stored();
        tab.show_empty = display.show_empty;
        tab.folds = display.folds.clone();
        tab.sort = display.sort.map(|s| s.key());
        Ok(())
    }

    /// A copy of a tab (its name, view, query and mode) right after it, shown. A single
    /// kind has one tab, so it has no copy. The copy shows nothing of the source's pane area:
    /// every tab owns its own (t-f7r1jv7g). A copy of a pinned tab is not pinned.
    pub fn duplicate(&mut self, id: &str, kinds: &[Kind]) -> Result<String, String> {
        let at = self.open.iter().position(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        let k = kinds.iter().find(|k| k.layout == self.open[at].kind).ok_or("its page kind is gone")?;
        if k.single {
            return Err(format!("{} has one tab only", k.title));
        }
        let copy = PageTab { id: self.new_id(k), space: None, pinned: false, ..self.open[at].clone() };
        let new = copy.id.clone();
        self.open.insert(at + 1, copy);
        pins_first(&mut self.open);
        self.active = Some(new.clone());
        Ok(new)
    }

    /// Names a tab; an empty name gives it back its kind's title.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        let name = name.trim();
        tab.name = (!name.is_empty()).then(|| name.to_owned());
        Ok(())
    }

    pub fn active_tab(&self) -> Option<&PageTab> {
        self.active.as_ref().and_then(|a| self.open.iter().find(|t| &t.id == a))
    }

    pub fn get(&self, id: &str) -> Option<&PageTab> {
        self.open.iter().find(|t| t.id == id)
    }

    /// Opens a page of `kind` and makes it active: a single kind's tab (added
    /// at the end when closed), else a new tab. None when the kind isn't offered.
    pub fn open(&mut self, kind: &str, kinds: &[Kind]) -> Option<String> {
        let k = kinds.iter().find(|k| k.layout == kind)?;
        let id = self.new_id(k);
        if self.get(&id).is_none() {
            self.open.push(PageTab { id: id.clone(), kind: kind.to_owned(), ..PageTab::default() });
        }
        self.active = Some(id.clone());
        Some(id)
    }

    /// Notes that the active tab is shown now (`PageTab::shown_at`).
    pub fn stamp_active(&mut self, now: u64) {
        if let Some(tab) = self.active.clone().and_then(|id| self.open.iter_mut().find(|t| t.id == id)) {
            tab.shown_at = Some(now);
        }
    }

    /// Makes the tab for `kind` active: the active one when it is that kind,
    /// else the first, else a new one. What `layout.switch` to a page means.
    pub fn show_kind(&mut self, kind: &str, kinds: &[Kind]) -> Option<String> {
        if self.active_tab().is_some_and(|t| t.kind == kind) {
            return self.active.clone();
        }
        match self.open.iter().find(|t| t.kind == kind) {
            Some(t) => {
                self.active = Some(t.id.clone());
                self.active.clone()
            }
            None => self.open(kind, kinds),
        }
    }

    /// Closes a tab. Returns the tab that is active afterwards when the
    /// closed one was active: the one to its left, as browsers do, or Code
    /// when it was the last. A pinned tab does not close.
    pub fn close(&mut self, id: &str, kinds: &[Kind]) -> Result<Option<String>, String> {
        let at = self.open.iter().position(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        if self.open[at].pinned {
            return Err(PINNED.to_owned());
        }
        self.open.remove(at);
        let was_active = self.active.as_deref() == Some(id);
        if was_active {
            self.active = self.open.get(at.saturating_sub(1)).or(self.open.first()).map(|t| t.id.clone());
        }
        self.sync(kinds);
        Ok(was_active.then(|| self.active.clone()).flatten())
    }

    /// Puts a closed tab back at `at` and makes it active. A single kind's tab that is open again already is shown; a
    /// tab whose id another took since gets a new one. Answers the tab's id, None when its kind is not offered.
    pub fn reopen(&mut self, mut tab: PageTab, at: usize, kinds: &[Kind]) -> Option<String> {
        let k = kinds.iter().find(|k| k.layout == tab.kind)?;
        if k.single && self.get(&k.layout).is_some() {
            self.active = Some(k.layout.clone());
            return self.active.clone();
        }
        if self.open.iter().chain(self.parked.iter().map(|p| &p.tab)).any(|t| t.id == tab.id) {
            tab.id = self.new_id(k);
        }
        let id = tab.id.clone();
        self.open.insert(at.min(self.open.len()), tab);
        pins_first(&mut self.open);
        self.active = Some(id.clone());
        Some(id)
    }

    /// The ids of the tabs `close_others` (all but `id`) or `close_right` (those after it) closes, in bar order: never a pinned one.
    pub fn others(&self, id: &str, right_only: bool) -> Result<Vec<String>, String> {
        let at = self.open.iter().position(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        Ok(self.open.iter().enumerate().filter(|(i, t)| *i != at && !t.pinned && (!right_only || *i > at)).map(|(_, t)| t.id.clone()).collect())
    }

    /// Opens a new tab of a view's kind showing that view, after the active tab's kind's last tab.
    pub fn open_view(&mut self, kind: &str, view: &crate::views::View, kinds: &[Kind]) -> Result<String, String> {
        let k = kinds.iter().find(|k| k.layout == kind).ok_or_else(|| format!("no page kind {kind:?} is on"))?;
        if k.single {
            return Err(format!("{} has one tab only", k.title));
        }
        let id = self.new_id(k);
        let at = self.open.iter().rposition(|t| t.kind == kind).map_or(self.open.len(), |i| i + 1);
        let query = (!view.query.is_empty()).then(|| view.query.clone());
        self.open.insert(
            at,
            PageTab {
                id: id.clone(),
                kind: kind.to_owned(),
                view: Some(view.id.clone()),
                query,
                mode: view.mode.clone(),
                group: view.group.clone(),
                show_empty: view.show_empty,
                ..PageTab::default()
            },
        );
        pins_first(&mut self.open);
        self.active = Some(id.clone());
        Ok(id)
    }

    /// A saved view changed from `before` to `after`: each tab on it that still showed `before`
    /// shows `after`. A tab whose query someone edited keeps its own.
    pub fn follow_view(&mut self, kind: &str, before: &crate::views::View, after: &crate::views::View) {
        for t in self.open.iter_mut().chain(self.parked.iter_mut().map(|p| &mut p.tab)) {
            if t.kind == kind && t.view.as_deref() == Some(before.id.as_str()) && !edited(t, before) {
                t.query = (!after.query.is_empty()).then(|| after.query.clone());
                t.mode = after.mode.clone();
                (t.group, t.show_empty) = (after.group.clone(), after.show_empty);
            }
        }
    }

    /// A view was deleted: its tabs keep their query and lose the label.
    pub fn forget_view(&mut self, kind: &str, id: &str) {
        for t in self.open.iter_mut().chain(self.parked.iter_mut().map(|p| &mut p.tab)) {
            if t.kind == kind && t.view.as_deref() == Some(id) {
                t.view = None;
            }
        }
    }

    /// Puts a view in a tab: its query, board and list display, and its label. None: everything, no view.
    pub fn apply_view(&mut self, id: &str, view: Option<&crate::views::View>) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        tab.view = view.map(|v| v.id.clone());
        tab.query = view.map(|v| v.query.clone()).filter(|q| !q.is_empty());
        tab.mode = view.and_then(|v| v.mode.clone());
        tab.group = view.and_then(|v| v.group.clone());
        tab.show_empty = view.is_some_and(|v| v.show_empty);
        tab.folds.clear();
        tab.sort = None;
        Ok(())
    }

    /// Marks a tab as showing a view (after Save as).
    pub fn set_view(&mut self, id: &str, view: Option<&str>) -> Result<(), String> {
        let tab = self.open.iter_mut().find(|t| t.id == id).ok_or_else(|| format!("no page {id:?}"))?;
        tab.view = view.map(str::to_owned);
        Ok(())
    }

    /// What mods read as `pages()`: the tabs in order, by the name the person
    /// gave them, else their view's name, else the kind's title; tabs of one
    /// kind after the first are numbered (Tasks, Tasks 2).
    pub fn shown(&self, kinds: &[Kind]) -> Vec<Value> {
        let views = crate::views::current();
        let mut seen = std::collections::HashMap::<&str, usize>::new();
        self.open
            .iter()
            .filter_map(|t| {
                let k = kinds.iter().find(|k| k.layout == t.kind)?;
                let view = t.view.as_deref().and_then(|v| views.get(&t.kind, v));
                let n = seen.entry(&t.kind).and_modify(|n| *n += 1).or_insert(1);
                let default = match view {
                    Some(v) => v.name.clone(),
                    None if *n > 1 => format!("{} {n}", k.title),
                    None => k.title.clone(),
                };
                Some(json!({
                    "id": t.id, "layout": k.layout, "title": t.name.clone().unwrap_or_else(|| default.clone()), "named": t.name.is_some(), "pinned": t.pinned, "icon_only": icon_only(t, view), "filter_changed": filter_changed(t, view), "query": t.query, "mode": t.mode,
                    "view": view.map(|v| json!({ "id": v.id, "name": v.name, "edited": edited(t, v) })),
                    "icon": view.and_then(|v| v.icon.clone()).unwrap_or_else(|| k.icon.clone()),
                    "feature": k.feature, "single": k.single, "active": self.active.as_deref() == Some(&t.id),
                }))
            })
            .collect()
    }
}

/// Why `Tabs::close` leaves a pinned tab open.
const PINNED: &str = "the tab is pinned: unpin it first (page.unpin)";

/// Puts the pinned tabs before the rest, each group in the order it has.
fn pins_first(open: &mut [PageTab]) {
    open.sort_by_key(|t| !t.pinned);
}

/// Whether a tab's query, board or list display differs from the view it came from. Folds are not part of a view.
pub fn edited(tab: &PageTab, view: &crate::views::View) -> bool {
    tab.query.as_deref().unwrap_or_default() != view.query || tab.mode != view.mode || tab.group != view.group || tab.show_empty != view.show_empty
}

/// Whether a tab shows its icon alone: its own setting, else its view's.
pub fn icon_only(tab: &PageTab, view: Option<&crate::views::View>) -> bool {
    tab.icon_only.unwrap_or_else(|| view.is_some_and(crate::views::View::icon_only))
}

/// Whether a tab filters by something its name does not say: a query other than its view's, or any query without a view.
fn filter_changed(tab: &PageTab, view: Option<&crate::views::View>) -> bool {
    tab.query.as_deref().unwrap_or_default() != view.map_or("", |v| v.query.as_str())
}

/// The page kinds offered now (features.rs `pages` over the layouts there are).
pub fn kinds() -> Vec<Kind> {
    crate::features::pages(&crate::window::layout_names(), crate::window::layout_page).iter().filter_map(Kind::from_value).collect()
}

const KEY: &str = "page.tabs";

/// The tabs as saved, fitted to `kinds`.
pub fn load(kinds: &[Kind]) -> Tabs {
    let mut tabs: Tabs = crate::mods::shared(KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    tabs.retire_kinds(kinds);
    tabs.sync(kinds);
    tabs
}

/// Saves the tabs where every mod can read them (and re-render).
pub fn save(tabs: &Tabs) {
    let value = serde_json::to_value(tabs).expect("tabs serialize");
    if crate::mods::shared(KEY).as_ref() != Some(&value) {
        crate::mods::set_shared(KEY.into(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(layout: &str, single: bool) -> Kind {
        let title = layout[..1].to_uppercase() + &layout[1..];
        Kind { layout: layout.into(), title, icon: layout.into(), single, feature: None }
    }

    fn ids(t: &Tabs) -> Vec<&str> {
        t.open.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn a_page_tab_takes_a_name_and_an_empty_one_resets_it() {
        let k = kinds();
        let mut t = Tabs::default();
        t.sync(&k);
        t.open("tasks", &k);
        t.open("tasks", &k);
        t.rename("tasks-2", "  Review  ").unwrap();
        let titles = |t: &Tabs| t.shown(&k).iter().map(|v| v["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(titles(&t), ["Code", "Tasks", "Review"]);
        // Saved with the tabs, so it survives a restart.
        let back: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(titles(&back), ["Code", "Tasks", "Review"]);
        t.rename("tasks-2", "").unwrap();
        assert_eq!(titles(&t), ["Code", "Tasks", "Tasks 2"]);
        assert!(t.rename("nope", "x").is_err());
    }

    #[test]
    fn a_tab_keeps_its_query_and_mode_and_a_duplicate_copies_them() {
        let k = kinds();
        let mut t = Tabs::default();
        t.sync(&k);
        t.open("tasks", &k);
        t.set_query("tasks-1", " machine:box ").unwrap();
        t.set_mode("tasks-1", "board").unwrap();
        t.rename("tasks-1", "Box").unwrap();
        let copy = t.duplicate("tasks-1", &k).unwrap();
        assert_eq!(ids(&t), ["code", "tasks-1", copy.as_str()]);
        assert_eq!(t.active.as_deref(), Some(copy.as_str()));
        let shown = t.shown(&k);
        assert_eq!((shown[2]["title"].as_str(), shown[2]["query"].as_str(), shown[2]["mode"].as_str()), (Some("Box"), Some("machine:box"), Some("board")));
        t.set_query(&copy, "").unwrap();
        t.set_mode(&copy, "list").unwrap();
        assert!(t.shown(&k)[2]["query"].is_null() && t.shown(&k)[2]["mode"].is_null(), "empty and list are the defaults, saved as nothing");
        t.open.iter_mut().find(|t| t.id == "tasks-1").unwrap().space = Some("page:tasks-1".into());
        let blank = t.duplicate("tasks-1", &k).unwrap();
        assert_eq!(t.get(&blank).and_then(|t| t.space.clone()), None, "a copy owns its pane area: it starts with nothing of its source's");
        t.close(&blank, &k).unwrap();
        t.open.iter_mut().find(|t| t.id == "tasks-1").unwrap().space = None;
        assert!(t.duplicate("code", &k).is_err(), "a single kind has one tab");
        let back: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn a_tab_keeps_its_list_display_and_a_view_opens_with_it_and_is_edited_by_it() {
        use crate::tasks_view::group::{Display, Group, Sort, SortBy};
        let k = kinds();
        let mut t = Tabs::default();
        t.sync(&k);
        t.open("tasks", &k);
        let mut display = Display { group: Group::Status, show_empty: true, sort: Some(Sort { by: SortBy::Title, descending: true }), ..Display::default() };
        display.toggle_fold("status:done");
        t.set_display("tasks-1", &display).unwrap();
        assert_eq!(t.get("tasks-1").unwrap().display(), display);
        let back: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(back.get("tasks-1").unwrap().display(), display, "group, show_empty, the folds and the sort survive a save");
        let plain = serde_json::to_value(PageTab { id: "x".into(), kind: "tasks".into(), ..PageTab::default() }).unwrap();
        assert!(["group", "show_empty", "folds", "sort"].iter().all(|key| plain.get(key).is_none()), "defaults are not written: {plain}");

        let view = crate::views::View { id: "v".into(), name: "V".into(), group: Some("status".into()), ..Default::default() };
        let opened = t.open_view("tasks", &view, &k).unwrap();
        let tab = t.get(&opened).unwrap();
        assert_eq!((tab.group.as_deref(), tab.show_empty), (Some("status"), false));
        assert!(!edited(tab, &view));
        t.set_display(&opened, &Display { group: Group::Status, show_empty: true, ..Display::default() }).unwrap();
        assert!(edited(t.get(&opened).unwrap(), &view), "Show empty groups is a change to the view");
        let mut folded = Display { group: Group::Status, ..Display::default() };
        folded.toggle_fold("status:open");
        t.set_display(&opened, &folded).unwrap();
        assert!(!edited(t.get(&opened).unwrap(), &view), "a fold is not");
        t.set_display(&opened, &Display { sort: Some(Sort { by: SortBy::Updated, descending: true }), ..folded.clone() }).unwrap();
        assert!(!edited(t.get(&opened).unwrap(), &view), "nor a sort");

        let after = crate::views::View { group: None, ..view.clone() };
        t.follow_view("tasks", &view, &after);
        assert_eq!(t.get(&opened).unwrap().group, None, "a tab that showed the view follows its new grouping");
        t.apply_view(&opened, Some(&view)).unwrap();
        let tab = t.get(&opened).unwrap();
        assert_eq!((tab.group.as_deref(), tab.folds.is_empty()), (Some("status"), true), "applying a view takes its grouping and drops the folds");
        assert_eq!(tab.sort, None, "and the sort");
        t.apply_view(&opened, None).unwrap();
        assert_eq!(t.get(&opened).unwrap().display(), Display::default());
    }

    /// Tabs saved before views kept a Code tab's sidebar filter as `filter`.
    #[test]
    fn a_tab_saved_with_a_filter_keeps_it_as_its_query() {
        let old: Tabs = serde_json::from_value(json!({"open": [{"id": "code", "kind": "code", "filter": "tag:watched"}], "active": "code"})).unwrap();
        assert_eq!(old.open[0].query.as_deref(), Some("tag:watched"));
        assert!(serde_json::to_value(&old).unwrap()["open"][0].get("filter").is_none());
    }

    fn kinds() -> [Kind; 3] {
        [kind("code", true), kind("tasks", false), kind("inbox", true)]
    }

    #[test]
    fn close_others_and_close_right_name_the_tabs_they_close_and_a_closed_tab_reopens_in_its_place() {
        let k = kinds();
        let mut t = Tabs::default();
        t.sync(&k);
        t.open("tasks", &k);
        t.open("tasks", &k);
        t.open("inbox", &k);
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-2", "inbox"]);
        assert_eq!(t.others("tasks-1", false).unwrap(), ["code", "tasks-2", "inbox"]);
        assert_eq!(t.others("tasks-1", true).unwrap(), ["tasks-2", "inbox"]);
        assert!(t.others("inbox", true).unwrap().is_empty());
        assert!(t.others("gone", false).is_err());

        let mut closed = t.get("tasks-2").unwrap().clone();
        closed.space = Some("s-1".into());
        t.close("tasks-2", &k).unwrap();
        t.open("tasks", &k);
        assert_eq!(t.reopen(closed, 2, &k).as_deref(), Some("tasks-3"), "its id was taken again, so it gets a new one");
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-3", "inbox", "tasks-2"]);
        assert_eq!(t.active.as_deref(), Some("tasks-3"));
        assert_eq!(t.get("tasks-3").and_then(|t| t.space.as_deref()), Some("s-1"), "it comes back to what it showed");
        let inbox = t.get("inbox").unwrap().clone();
        assert_eq!(t.reopen(inbox, 0, &k).as_deref(), Some("inbox"), "a single kind's open tab is shown, not doubled");
        assert_eq!(t.open.len(), 5);
    }

    #[test]
    fn a_new_window_shows_only_code_and_the_rest_open_from_the_menu() {
        let kinds = kinds();
        let mut t = Tabs::default();
        t.sync(&kinds);
        assert_eq!(ids(&t), ["code"], "nothing else is pinned");
        assert_eq!(t.active.as_deref(), Some("code"));
        assert_eq!(t.open("tasks", &kinds).as_deref(), Some("tasks-1"));
        assert_eq!(t.open("tasks", &kinds).as_deref(), Some("tasks-2"));
        assert_eq!(t.open("inbox", &kinds).as_deref(), Some("inbox"));
        assert_eq!(t.open("inbox", &kinds).as_deref(), Some("inbox"), "a single kind shows its one tab");
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-2", "inbox"]);
        let titles: Vec<String> = t.shown(&kinds).iter().map(|p| p["title"].as_str().unwrap().to_owned()).collect();
        assert_eq!(titles, ["Code", "Tasks", "Tasks 2", "Inbox"]);
        assert_eq!(t.open("board", &kinds), None, "a kind that isn't offered");
    }

    #[test]
    fn every_tab_closes_but_the_bar_never_ends_empty() {
        let kinds = kinds();
        let mut t = Tabs::default();
        t.sync(&kinds);
        t.open("tasks", &kinds);
        t.open("tasks", &kinds);
        assert_eq!(t.close("tasks-2", &kinds).unwrap().as_deref(), Some("tasks-1"), "closing goes left");
        t.active = Some("tasks-1".into());
        assert_eq!(t.close("code", &kinds).unwrap(), None, "Code closes, and the shown tab stays");
        assert_eq!(ids(&t), ["tasks-1"]);
        assert_eq!(t.close("tasks-1", &kinds).unwrap().as_deref(), Some("code"), "the last one leaves Code");
        assert_eq!(ids(&t), ["code"]);
        assert_eq!(t.close("code", &kinds).unwrap().as_deref(), Some("code"));
        assert_eq!(ids(&t), ["code"]);
        assert!(t.close("nope", &kinds).is_err());
        assert_eq!(t.open("tasks", &kinds).as_deref(), Some("tasks-1"), "ids are reused once free");
    }

    fn saved(v: Value) -> Tabs {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_saved_chats_tab_becomes_code_or_goes_when_code_is_open() {
        let offered = [kind("code", false), kind("tasks", false)];
        let mut only = saved(json!({"open": [{"id": "chats", "kind": "chats", "query": "x"}, {"id": "tasks-1", "kind": "tasks"}], "active": "chats"}));
        only.retire_kinds(&offered);
        only.sync(&offered);
        assert_eq!(ids(&only), ["code", "tasks-1"], "the chats tab turns into Code where it stood");
        assert_eq!(only.active.as_deref(), Some("code"));
        assert_eq!(only.get("code").unwrap().query, None, "its filter was the chats tree's, not Code's");

        let mut both = saved(json!({"open": [{"id": "chats", "kind": "chats"}, {"id": "code-1", "kind": "code", "query": "keep"}], "active": "chats",
            "parked": [{"at": 1, "tab": {"id": "chats-2", "kind": "chats"}}]}));
        both.retire_kinds(&offered);
        both.sync(&offered);
        assert_eq!(ids(&both), ["code-1"], "one Code tab, the one that was already open");
        assert_eq!(both.active.as_deref(), Some("code-1"));
        assert!(both.parked.is_empty(), "nothing waits for a kind that is gone");
    }

    #[test]
    fn a_chats_layout_the_person_owns_keeps_its_tabs() {
        let offered = [kind("code", false), kind("chats", true)];
        let mut t = saved(json!({"open": [{"id": "chats", "kind": "chats"}], "active": "chats"}));
        t.retire_kinds(&offered);
        t.sync(&offered);
        assert_eq!(ids(&t), ["chats"]);
    }

    #[test]
    fn retired_kinds_name_their_successor() {
        assert_eq!(successor("chats"), Some("code"));
        assert_eq!(successor("code"), None);
    }

    #[test]
    fn a_kind_that_goes_away_parks_its_tabs_and_they_come_back_in_place_after_a_save() {
        let all = kinds();
        let without_tasks: Vec<Kind> = all.iter().filter(|k| k.layout != "tasks").cloned().collect();
        let mut t = Tabs::default();
        t.sync(&all);
        t.open("tasks", &all);
        t.open("inbox", &all);
        t.rename("tasks-1", "Watched").unwrap();
        t.active = Some("tasks-1".into());

        t.sync(&without_tasks);
        assert_eq!(ids(&t), ["code", "inbox"], "the tab leaves the bar");
        assert_eq!(t.active.as_deref(), Some("code"), "and is not shown");
        assert!(t.shown(&without_tasks).iter().all(|p| p["id"] != "tasks-1"));
        assert_eq!(t.open("tasks", &without_tasks), None, "its kind cannot open meanwhile");

        // Every page command saves; the parked tab must be in what is saved.
        let mut loaded: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        loaded.sync(&without_tasks);
        assert_eq!(ids(&loaded), ["code", "inbox"]);
        loaded.sync(&all);
        assert_eq!(ids(&loaded), ["code", "tasks-1", "inbox"], "it comes back where it was");
        assert_eq!(loaded.get("tasks-1").and_then(|t| t.name.as_deref()), Some("Watched"), "with its name");
        assert!(loaded.parked.is_empty());
    }

    #[test]
    fn a_parked_tab_keeps_its_id_from_new_tabs_and_close_alone_drops_a_tab() {
        let all = kinds();
        let only_code = &all[..1];
        let mut t = Tabs::default();
        t.sync(&all);
        t.open("tasks", &all);
        t.sync(only_code);
        assert_eq!(ids(&t), ["code"]);
        t.close("code", only_code).unwrap();
        assert_eq!(ids(&t), ["code"], "the bar never ends empty");
        t.sync(&all);
        assert_eq!(t.open("tasks", &all).as_deref(), Some("tasks-2"), "tasks-1 is back, so a new one takes the next id");
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-2"]);
        t.close("tasks-1", &all).unwrap();
        t.sync(only_code);
        t.sync(&all);
        assert_eq!(ids(&t), ["code", "tasks-2"], "a closed tab does not come back");
    }

    #[test]
    fn tabs_keep_the_order_they_were_moved_to_across_a_reload() {
        let kinds = kinds();
        let mut t = Tabs::default();
        t.sync(&kinds);
        t.open("tasks", &kinds);
        t.open("inbox", &kinds);
        t.move_tab("tasks-1", Some(0), None).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "code", "inbox"]);
        t.move_tab("code", None, Some(-1)).unwrap();
        assert_eq!(ids(&t), ["code", "tasks-1", "inbox"]);
        t.move_tab("code", None, Some(-1)).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "inbox", "code"], "left from the first wraps to the end");
        let saved: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        let mut loaded = saved;
        loaded.sync(&kinds);
        assert_eq!(ids(&loaded), ["tasks-1", "inbox", "code"], "a reload keeps the open tabs and their order");
        assert!(t.move_tab("nope", Some(0), None).is_err());
    }

    /// Code, tasks-1, tasks-2 and inbox, with `pinned` pinned in that order.
    fn pinned(pinned: &[&str]) -> Tabs {
        let kinds = kinds();
        let mut t = Tabs::default();
        t.sync(&kinds);
        t.open("tasks", &kinds);
        t.open("tasks", &kinds);
        t.open("inbox", &kinds);
        for id in pinned {
            t.set_pinned(id, true).unwrap();
        }
        t
    }

    #[test]
    fn a_pinned_tab_joins_the_end_of_the_group_and_an_unpinned_one_starts_the_rest() {
        let mut t = pinned(&["inbox", "tasks-1"]);
        assert_eq!(ids(&t), ["inbox", "tasks-1", "code", "tasks-2"]);
        t.set_pinned("inbox", true).unwrap();
        assert_eq!(ids(&t), ["inbox", "tasks-1", "code", "tasks-2"], "pinning a pinned tab moves nothing");
        t.set_pinned("inbox", false).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "inbox", "code", "tasks-2"]);
        assert_eq!(t.shown(&kinds()).iter().map(|p| p["pinned"].as_bool().unwrap()).collect::<Vec<_>>(), [true, false, false, false]);
        assert!(t.set_pinned("nope", true).is_err());
    }

    #[test]
    fn a_tab_moves_only_inside_its_group() {
        let mut t = pinned(&["code", "tasks-1"]);
        t.move_tab("code", Some(3), None).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "code", "tasks-2", "inbox"], "a pin stops at the end of the pins");
        t.move_tab("inbox", Some(0), None).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "code", "inbox", "tasks-2"], "another tab stops after them");
        t.move_tab("inbox", None, Some(-1)).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "code", "tasks-2", "inbox"], "left from the first of the rest wraps to the end");
        t.move_tab("code", None, Some(1)).unwrap();
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-2", "inbox"], "and right from the last pin to the first");
    }

    #[test]
    fn a_new_tab_never_lands_among_the_pins() {
        let all = kinds();
        let mut t = pinned(&["tasks-1", "tasks-2", "code"]);
        let view = crate::views::View { id: "v".into(), name: "V".into(), ..Default::default() };
        assert_eq!(t.open_view("tasks", &view, &all).as_deref(), Ok("tasks-3"));
        assert_eq!(ids(&t), ["tasks-1", "tasks-2", "code", "tasks-3", "inbox"]);
        assert_eq!(t.duplicate("tasks-1", &all).as_deref(), Ok("tasks-4"));
        assert_eq!(ids(&t), ["tasks-1", "tasks-2", "code", "tasks-4", "tasks-3", "inbox"]);
        assert!(!t.get("tasks-4").unwrap().pinned, "a copy is not pinned");
        t.open("tasks", &all);
        assert_eq!(ids(&t).last(), Some(&"tasks-5"));
        let closed = t.get("tasks-5").unwrap().clone();
        t.close("tasks-5", &all).unwrap();
        t.reopen(closed, 0, &all);
        assert_eq!(ids(&t), ["tasks-1", "tasks-2", "code", "tasks-5", "tasks-4", "tasks-3", "inbox"]);
    }

    #[test]
    fn a_pinned_tab_does_not_close_until_it_is_unpinned() {
        let all = kinds();
        let mut t = pinned(&["code", "tasks-1"]);
        assert!(t.close("code", &all).unwrap_err().contains("unpin it first"));
        assert_eq!(ids(&t), ["code", "tasks-1", "tasks-2", "inbox"]);
        assert_eq!(t.others("tasks-2", false).unwrap(), ["inbox"], "Close other tabs passes over the pins");
        assert_eq!(t.others("code", true).unwrap(), ["tasks-2", "inbox"], "and so does Close tabs to the right");
        t.set_pinned("code", false).unwrap();
        t.close("code", &all).unwrap();
        assert_eq!(ids(&t), ["tasks-1", "tasks-2", "inbox"]);
    }

    #[test]
    fn pins_and_their_order_survive_a_reload_and_a_time_parked() {
        let all = kinds();
        let without_tasks: Vec<Kind> = all.iter().filter(|k| k.layout != "tasks").cloned().collect();
        let mut t = pinned(&["tasks-2", "inbox"]);
        t.sync(&without_tasks);
        assert_eq!(ids(&t), ["inbox", "code"]);
        t.set_pinned("code", true).unwrap();
        let mut loaded: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        loaded.sync(&all);
        assert_eq!(ids(&loaded), ["tasks-2", "inbox", "code", "tasks-1"]);
        assert_eq!(loaded.open.iter().map(|t| t.pinned).collect::<Vec<_>>(), [true, true, true, false]);
    }

    #[test]
    fn a_tabs_own_icon_only_wins_over_its_views_both_ways() {
        let view = |tab: Option<&str>| crate::views::View { id: "v".into(), tab: tab.map(str::to_owned), ..Default::default() };
        let look = |own: Option<bool>, view: Option<&crate::views::View>| icon_only(&PageTab { icon_only: own, ..PageTab::default() }, view);
        assert!(look(None, Some(&view(Some("icon")))));
        assert!(!look(None, Some(&view(Some("full")))) && !look(None, Some(&view(None))) && !look(None, None));
        assert!(!look(Some(false), Some(&view(Some("icon")))));
        assert!(look(Some(true), Some(&view(Some("full")))) && look(Some(true), None));

        let mut t = pinned(&["inbox"]);
        t.set_icon_only("tasks-1", Some(false)).unwrap();
        t.set_icon_only("inbox", Some(true)).unwrap();
        let mut loaded: Tabs = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        loaded.sync(&kinds());
        assert_eq!((loaded.get("tasks-1").unwrap().icon_only, loaded.get("inbox").unwrap().icon_only), (Some(false), Some(true)));
        t.set_icon_only("inbox", None).unwrap();
        assert!(serde_json::to_value(t.get("inbox").unwrap()).unwrap().get("icon_only").is_none());
        assert!(t.set_icon_only("nope", None).is_err());
    }

    #[test]
    fn a_filter_counts_as_changed_when_it_is_not_the_views() {
        let view = crate::views::View { id: "v".into(), query: "kind:terminal".into(), ..Default::default() };
        let tab = |query: Option<&str>| PageTab { query: query.map(str::to_owned), ..PageTab::default() };
        assert!(!filter_changed(&tab(Some("kind:terminal")), Some(&view)));
        assert!(filter_changed(&tab(Some("kind:chat")), Some(&view)));
        assert!(filter_changed(&tab(None), Some(&view)), "a cleared filter is a change too");
        assert!(filter_changed(&tab(Some("kind:chat")), None));
        assert!(!filter_changed(&tab(None), None));
    }

    #[test]
    fn tabs_saved_before_pins_load_unchanged_and_write_no_pin() {
        let old = json!({ "open": [{ "id": "code", "kind": "code" }, { "id": "tasks-1", "kind": "tasks", "name": "Mine" }], "active": "tasks-1" });
        let mut t = saved(old.clone());
        t.sync(&kinds());
        assert_eq!(serde_json::to_value(&t).unwrap(), old);
    }

    #[test]
    fn showing_a_kind_opens_it_when_closed() {
        let kinds = kinds();
        let mut t = Tabs::default();
        t.sync(&kinds);
        assert_eq!(t.show_kind("tasks", &kinds).as_deref(), Some("tasks-1"), "opens one when none is open");
        t.open("tasks", &kinds);
        assert_eq!(t.show_kind("tasks", &kinds).as_deref(), Some("tasks-2"));
        t.active = Some("code".into());
        assert_eq!(t.show_kind("tasks", &kinds).as_deref(), Some("tasks-1"));
        t.close("code", &kinds).unwrap();
        assert_eq!(t.show_kind("code", &kinds).as_deref(), Some("code"), "a go-to-page key opens a closed page");
        assert_eq!(ids(&t).last(), Some(&"code"));
    }
}
