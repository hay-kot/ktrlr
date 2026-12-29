//! Machine-owned layout documents and this screen's private view.
use crate::{
    layout::{Content, Kind, Node},
    model::{Agent, Model, Recent, Space, Tab},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub spaces: Vec<SharedSpace>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedSpace {
    id: String,
    name: String,
    folder: String,
    tabs: Vec<SharedTab>,
    /// `Space::session`. Left out when false, so a plain space's entry stays as older builds wrote it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    session: bool,
    /// Fields this build doesn't read, kept so a newer build's survive this one's write.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SharedTab {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "empty_root")]
    root: Node,
    /// Fields this build doesn't read, kept so a newer build's survive this one's write.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

fn empty_root() -> Node {
    Node::container("", crate::layout::Axis::Row, vec![])
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct View {
    active: Option<String>,
    spaces: BTreeMap<String, Option<String>>,
    tabs: BTreeMap<String, TabView>,
    recent: Vec<Recent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    closed: Vec<crate::closed_tabs::Closed>,
    attention: BTreeMap<String, Seen>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    last_plugin: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    migrated: BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct TabView {
    focused: Option<String>,
    before: Vec<String>,
    zoomed: Option<String>,
    settled: Option<u64>,
    // Screen-only like `settled`, but kept out of view.json: it is lost on restart.
    #[serde(skip)]
    unseen: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Seen {
    word: Option<String>,
    seen: bool,
}

pub fn qualify(id: &str, machine: Option<&str>) -> String {
    machine.map_or_else(|| id.to_owned(), |m| format!("{m}/{id}"))
}

pub fn local<'a>(id: &'a str, machine: Option<&str>) -> &'a str {
    machine.and_then(|m| id.strip_prefix(m).and_then(|s| s.strip_prefix('/'))).unwrap_or(id)
}

/// Renames the ids in a tab's tree with `map`, and the records its views and mods name with `records` (`layout_ids`).
fn map_node(node: &mut Node, map: &impl Fn(&str) -> String, records: &impl Fn(&mut Content)) {
    node.id = map(&node.id);
    if let Kind::Block { content } = &mut node.kind {
        records(content);
    }
    match &mut node.kind {
        Kind::Block { content: Content::Terminal { terminal } } => *terminal = map(terminal),
        Kind::Stack { active: Some(active), .. } => *active = map(active),
        _ => {}
    }
    for float in &mut node.floating {
        float.id = map(&float.id);
        records(&mut float.content);
        if let Content::Terminal { terminal } = &mut float.content {
            *terminal = map(terminal);
        }
    }
    if let Some(children) = node.children_mut() {
        for child in children {
            map_node(child, map, records);
        }
    }
}

/// The renames of the drop-default migration (`plugin.migration`) that the app applies to its own state, by kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moves {
    pub mods: Vec<(String, String)>,
    pub layouts: Vec<(String, String)>,
    pub workflows: Vec<(String, String)>,
    pub workspaces: Vec<(String, String)>,
}

impl Moves {
    /// The map of a `plugin.migration` answer. None while the migration has not run on that machine: the ids are still the old ones.
    pub fn from_reply(reply: &serde_json::Value) -> Option<Self> {
        if reply["done"] != true {
            return None;
        }
        let mut moves = Self::default();
        for entry in ["ids", "loose"].iter().filter_map(|k| reply[k].as_array()).flatten() {
            let (Some(kind), Some(from), Some(to)) = (entry["kind"].as_str(), entry["from"].as_str(), entry["to"].as_str()) else { continue };
            let list = match kind {
                "mod" => &mut moves.mods,
                "layout" => &mut moves.layouts,
                "workflow" => &mut moves.workflows,
                "workspace" => &mut moves.workspaces,
                _ => continue,
            };
            list.push((from.to_owned(), to.to_owned()));
        }
        Some(moves)
    }
}

impl Model {
    /// Renames the workflow and workspace panes (and the workflow spaces) that name a migrated piece on `machine`. True: something
    /// changed. A workspace pane lives in its machine's layout document, so the next flush writes the new id there.
    pub fn migrate_pieces(&mut self, machine: &str, moves: &Moves) -> bool {
        let mut changed = false;
        for (from, to) in &moves.workflows {
            let (old_ref, new_ref) = (format!("{machine}/{from}"), format!("{machine}/{to}"));
            let (old_space, new_space) = (crate::model::workflow_space(&old_ref), crate::model::workflow_space(&new_ref));
            changed |= self.rename_pane_prop(crate::flow_view::VIEW, "workflow", &old_ref, &new_ref);
            if self.active.as_deref() == Some(old_space.as_str()) {
                self.active = Some(new_space.clone());
            }
            if let Some(space) = self.space_mut(&old_space) {
                space.id = new_space;
                changed = true;
            }
        }
        for (from, to) in &moves.workspaces {
            let (old_id, new_id) = (format!("{machine}/workspace/{from}"), format!("{machine}/workspace/{to}"));
            changed |= self.rename_pane_prop(crate::workspace_view::VIEW, "workspace", &old_id, &new_id);
        }
        self.migrated.insert(machine.to_owned());
        changed
    }

    fn rename_pane_prop(&mut self, view: &str, prop: &str, old: &str, new: &str) -> bool {
        let mut changed = false;
        for tab in self.tabs_mut() {
            let panes: Vec<String> =
                tab.root.panes().into_iter().filter(|n| matches!(n.content(), Some(Content::View { view: v, props }) if v == view && props[prop] == old)).map(|n| n.id.clone()).collect();
            for pane in panes {
                if let Some(props) = tab.root.find_mut(&pane).and_then(Node::view_props_mut) {
                    props[prop] = serde_json::json!(new);
                    changed = true;
                }
            }
        }
        changed
    }
}

/// View kinds that no longer exist. A document or view saved by an older build can hold one, so the panes go as it is read.
const RETIRED_VIEWS: &[&str] = &["needs-you"];

/// The space of the old Needs you tab. A terminal opened beside it still carries the label.
const RETIRED_SPACE: &str = "needs-you:";

/// Where a terminal labeled with `space` belongs: the plain terminals, when its space no longer exists.
pub fn space_for_terminal<'a>(space: &'a str, machine: Option<&str>) -> std::borrow::Cow<'a, str> {
    if local(space, machine) == RETIRED_SPACE { crate::model::terminals_space(machine).into() } else { space.into() }
}

/// False: `root` had only retired views, so its tab goes. A tab without one stays as it is.
fn drop_retired_views(root: &mut Node) -> bool {
    RETIRED_VIEWS.iter().all(|kind| {
        let holds = root.walk().into_iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == kind));
        !holds || root.take_out_view(kind)
    })
}

impl Document {
    /// A machine's saved document, without the views this build no longer has.
    pub fn read(value: serde_json::Value) -> serde_json::Result<Self> {
        let mut document: Self = serde_json::from_value(value)?;
        document.spaces.retain_mut(|space| {
            let had_tabs = !space.tabs.is_empty();
            space.tabs.retain_mut(|tab| drop_retired_views(&mut tab.root));
            !(had_tabs && space.tabs.is_empty())
        });
        Ok(document)
    }

    pub fn capture(model: &Model, machine: Option<&str>) -> Self {
        let map = |s: &str| local(s, machine).to_owned();
        let records = |content: &mut Content| crate::layout_ids::save(content, machine, &model.machine_ids);
        Self {
            spaces: model
                .spaces
                .iter()
                .filter(|s| s.machine.as_deref() == machine && !s.is_window_space())
                .map(|s| SharedSpace {
                    id: map(&s.id),
                    name: s.name.clone(),
                    folder: s.folder.clone(),
                    tabs: s
                        .tabs
                        .iter()
                        .map(|t| {
                            let mut root = t.root.clone();
                            map_node(&mut root, &map, &records);
                            SharedTab { id: map(&t.id), name: t.name.clone(), root, rest: t.rest.clone() }
                        })
                        .collect(),
                    session: s.session,
                    rest: s.rest.clone(),
                })
                .collect(),
        }
    }

    pub fn replace(&self, model: &mut Model, machine: Option<&str>) {
        let view = View::capture(model);
        let ours = |s: &Space| s.machine.as_deref() == machine && !s.is_window_space();
        let at = model.spaces.iter().position(ours).unwrap_or(model.spaces.len());
        model.spaces.retain(|s| !ours(s));
        let map = |s: &str| qualify(s, machine);
        let ids = model.machine_ids.clone();
        let records = |content: &mut Content| crate::layout_ids::read(content, machine, &ids);
        let spaces = self.spaces.iter().map(|s| Space {
            id: map(&s.id),
            name: s.name.clone(),
            folder: s.folder.clone(),
            machine: machine.map(str::to_owned),
            active: None,
            tabs: s
                .tabs
                .iter()
                .map(|t| {
                    let mut root = t.root.clone();
                    map_node(&mut root, &map, &records);
                    Tab { id: map(&t.id), name: t.name.clone(), root, focused: None, before: vec![], zoomed: None, settled: None, unseen: false, rest: t.rest.clone() }
                })
                .collect(),
            session: s.session,
            rest: s.rest.clone(),
        });
        model.spaces.splice(at..at, spaces);
        model.order_spaces();
        view.apply(model);
    }
}

impl View {
    /// The saved view.json, without the views this build no longer has.
    pub fn read(text: &str) -> serde_json::Result<Self> {
        let mut view: Self = serde_json::from_str(text)?;
        view.closed.retain_mut(|closed| match closed {
            crate::closed_tabs::Closed::Tab(tab) => drop_retired_views(&mut tab.root),
            _ => true,
        });
        Ok(view)
    }

    /// The space the window showed when this was saved.
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn capture(model: &Model) -> Self {
        Self {
            active: model.active.clone(),
            recent: model.recent.clone(),
            closed: model.closed.clone(),
            spaces: model.spaces.iter().map(|s| (s.id.clone(), s.active.clone())).collect(),
            tabs: model.tabs().map(|t| (t.id.clone(), TabView { focused: t.focused.clone(), before: t.before.clone(), zoomed: t.zoomed.clone(), settled: t.settled, unseen: t.unseen })).collect(),
            attention: model.agents.iter().map(|(a, s)| (a.clone(), Seen { word: s.word.clone(), seen: s.seen })).collect(),
            last_plugin: model.last_plugin.clone(),
            migrated: model.migrated.clone(),
        }
    }

    /// The machines whose id map the saved view recorded as applied.
    pub fn migrated(&self) -> &BTreeSet<String> {
        &self.migrated
    }

    /// Renames what the saved view keys by a migrated piece: a workflow's space (`workflow:<machine>/<id>`) and the selected space.
    /// A rename of a machine that is not in `moves` changes nothing, so the saved view of another machine is left alone.
    pub fn migrate(&mut self, machine: &str, moves: &Moves) {
        for (from, to) in &moves.workflows {
            let (old, new) = (crate::model::workflow_space(&format!("{machine}/{from}")), crate::model::workflow_space(&format!("{machine}/{to}")));
            if let Some(active) = self.spaces.remove(&old) {
                self.spaces.insert(new.clone(), active);
            }
            if self.active.as_deref() == Some(old.as_str()) {
                self.active = Some(new);
            }
        }
        self.migrated.insert(machine.to_owned());
    }

    /// Restore saved choices when a machine's first document arrives, without
    /// resetting choices already made on other machines during startup.
    pub fn apply_machine(&self, model: &mut Model, machine: Option<&str>) {
        let mut merged = Self::capture(model);
        for space in model.spaces.iter().filter(|s| s.machine.as_deref() == machine) {
            if let Some(active) = self.spaces.get(&space.id) {
                merged.spaces.insert(space.id.clone(), active.clone());
            }
            for tab in &space.tabs {
                if let Some(view) = self.tabs.get(&tab.id) {
                    merged.tabs.insert(tab.id.clone(), view.clone());
                }
            }
            if self.active.as_deref() == Some(&space.id) {
                merged.active = self.active.clone();
            }
        }
        for (address, seen) in &self.attention {
            if address.split_once('/').map(|(m, _)| m) == machine {
                merged.attention.insert(address.clone(), seen.clone());
            }
        }
        let key = machine.unwrap_or(crate::daemon::LOCAL_MACHINE);
        merged.migrated.extend(self.migrated.iter().cloned());
        merged.last_plugin.extend(self.last_plugin.iter().filter(|(m, _)| m.as_str() == key).map(|(m, p)| (m.clone(), p.clone())));
        if machine.is_none() {
            merged.recent = self.recent.clone();
            merged.closed = self.closed.clone();
        }
        merged.apply(model);
        for (address, seen) in &self.attention {
            if address.split_once('/').map(|(m, _)| m) == machine
                && let Some(agent) = model.agents.get_mut(address)
                && agent.word == seen.word
            {
                agent.seen = seen.seen;
            }
        }
    }

    pub fn preserve_unloaded(&mut self, saved: &Self, loaded: impl Fn(Option<&str>) -> bool) {
        self.migrated.extend(saved.migrated.iter().cloned());
        let unloaded = |id: &str| !loaded(id.split_once('/').map(|(m, _)| m));
        self.spaces.extend(saved.spaces.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
        self.tabs.extend(saved.tabs.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
        self.attention.extend(saved.attention.iter().filter(|(id, _)| unloaded(id)).map(|(id, v)| (id.clone(), v.clone())));
        let unloaded_machine = |machine: &str| !loaded((machine != crate::daemon::LOCAL_MACHINE).then_some(machine));
        self.last_plugin.extend(saved.last_plugin.iter().filter(|(machine, _)| unloaded_machine(machine)).map(|(m, p)| (m.clone(), p.clone())));
    }

    pub fn apply(&self, model: &mut Model) {
        for s in &mut model.spaces {
            s.active = self.spaces.get(&s.id).cloned().flatten().filter(|id| s.tab(id).is_some()).or_else(|| s.tabs.first().map(|t| t.id.clone()));
            for t in &mut s.tabs {
                if let Some(v) = self.tabs.get(&t.id) {
                    t.focused = v.focused.clone().filter(|id| t.root.find(id).is_some());
                    t.zoomed = v.zoomed.as_ref().filter(|id| t.root.panes().len() >= 2 && t.root.find(id).is_some()).cloned();
                    t.before = v.before.iter().filter(|id| t.root.find(id).is_some()).cloned().collect();
                    t.settled = v.settled;
                    t.unseen = v.unseen;
                }
                if t.focused.is_none() {
                    t.focused = t.root.panes().first().map(|n| n.id.clone());
                }
            }
        }
        // A shown space that went shows nothing, not the first space: the person did not pick that one (t-939axdb7).
        model.active = self.active.clone().filter(|id| model.space(id).is_some());
        model.recent = self.recent.clone();
        model.closed = self.closed.clone();
        model.last_plugin = self.last_plugin.clone();
        model.migrated.extend(self.migrated.iter().cloned());
        for (a, s) in &self.attention {
            model.agents.entry(a.clone()).or_insert_with(|| Agent { word: s.word.clone(), seen: s.seen, ..Default::default() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Axis;
    fn model() -> Model {
        let mut m = Model::default();
        m.add_space("s", "work", "/work", Tab::new("t", "task", "p", "t1"));
        m
    }

    #[test]
    fn the_closed_tabs_history_survives_a_restart_and_an_old_view_has_none() {
        use crate::closed_tabs::Closed;
        let mut m = model();
        crate::closed_tabs::push(&mut m.closed, Closed::Session { id: "s-1".into() });
        let text = serde_json::to_string(&View::capture(&m)).unwrap();
        let mut fresh = model();
        serde_json::from_str::<View>(&text).unwrap().apply(&mut fresh);
        assert_eq!(fresh.closed, m.closed);
        let old = r#"{"active":null,"spaces":{},"tabs":{},"recent":[],"attention":{}}"#;
        assert!(serde_json::from_str::<View>(old).unwrap().closed.is_empty());
    }
    /// What v0.1.360 saved: its needs-you view beside a terminal, alone in a tab, and as the only tab of a space.
    #[test]
    fn a_saved_needs_you_view_goes_and_its_neighbor_takes_the_room() {
        let view = |id: &str| serde_json::json!({ "id": id, "type": "block", "content": { "view": "needs-you" }, "size": { "weight": 0.5 } });
        let terminal = serde_json::json!({ "id": "p1", "type": "block", "content": { "terminal": "t1" }, "size": { "weight": 0.5 } });
        let split = serde_json::json!({ "id": "c1", "type": "row", "children": [terminal, view("p2")] });
        let tab = |id: &str, root: serde_json::Value| serde_json::json!({ "id": id, "name": "", "root": root });
        let saved = serde_json::json!({ "spaces": [
            { "id": "s-1", "name": "api", "folder": "/api", "tabs": [tab("tb1", split.clone()), tab("tb2", view("p3"))] },
            { "id": "s-2", "name": "old", "folder": "/old", "tabs": [tab("tb3", view("p4"))] },
            { "id": "s-3", "name": "empty", "folder": "/empty", "tabs": [] },
        ] });
        let document = Document::read(saved).unwrap();
        let mut model = Model::default();
        document.replace(&mut model, None);
        let left: Vec<(&str, usize)> = model.spaces.iter().map(|s| (s.id.as_str(), s.tabs.len())).collect();
        assert!(left.contains(&("s-1", 1)) && left.contains(&("s-3", 0)) && left.len() == 2, "{left:?}");
        let root = &model.tab("tb1").unwrap().root;
        assert_eq!(root.panes().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p1"]);
        assert_eq!(root.panes()[0].size, Some(crate::layout::Size::Weight { weight: 1.0 }));
        assert_eq!(Document::capture(&model, None), document, "nothing of it comes back");

        let closed = |root: serde_json::Value| serde_json::json!({ "kind": "tab", "space": { "id": "s-1", "name": "api", "folder": "/api" }, "at": 0, "name": "", "root": root });
        let text =
            serde_json::json!({ "active": "needs-you:", "spaces": { "needs-you:": "tb9" }, "tabs": {}, "recent": [], "attention": {}, "closed": [closed(view("p5")), closed(split)] }).to_string();
        let view = View::read(&text).unwrap();
        view.apply(&mut model);
        assert_eq!((model.closed.len(), model.active.as_deref()), (1, None));
    }

    #[test]
    fn a_saved_needs_you_view_that_was_active_focused_or_zoomed_leaves_a_pane_to_show() {
        let block = |id: &str, content: serde_json::Value| serde_json::json!({ "id": id, "type": "block", "content": content });
        let (gone, t1, t2) = (block("p9", serde_json::json!({ "view": "needs-you" })), block("p1", serde_json::json!({ "terminal": "t1" })), block("p2", serde_json::json!({ "terminal": "t2" })));
        let split = serde_json::json!({ "id": "c1", "type": "row", "children": [t1, { "id": "c2", "type": "column", "children": [gone, t2] }] });
        let alone = block("p8", serde_json::json!({ "view": "needs-you" }));
        let saved =
            serde_json::json!({ "spaces": [{ "id": "s-1", "name": "api", "folder": "/api", "tabs": [{ "id": "tb1", "name": "", "root": split }, { "id": "tb2", "name": "", "root": alone }] }] });
        let mut model = Model::default();
        Document::read(saved).unwrap().replace(&mut model, None);
        let view = serde_json::json!({ "active": "s-1", "spaces": { "s-1": "tb2" }, "recent": [], "attention": {},
            "tabs": { "tb1": { "focused": "p9", "before": ["p9", "p2"], "zoomed": "p9", "settled": null }, "tb2": { "focused": "p8", "before": [], "zoomed": null, "settled": null } } });
        View::read(&view.to_string()).unwrap().apply(&mut model);
        assert_eq!((model.active.as_deref(), model.space("s-1").unwrap().active.as_deref()), (Some("s-1"), Some("tb1")));
        let tab = model.tab("tb1").unwrap();
        assert_eq!((tab.focused.as_deref(), tab.zoomed.as_deref(), tab.before.as_slice()), (Some("p1"), None, ["p2".to_owned()].as_slice()));
        assert_eq!(tab.shown().visible_blocks().len(), 2);
    }

    #[test]
    fn focus_zoom_and_settle_are_private() {
        let mut m = model();
        m.split("p", Axis::Row, "p2", "t2");
        let before = Document::capture(&m, None);
        assert!(m.toggle_zoom("p"));
        m.settle("t", 12);
        assert_eq!(before, Document::capture(&m, None));
        let view = View::capture(&m);
        let mut other = Model::default();
        before.replace(&mut other, None);
        assert_eq!(other.tab("t").unwrap().zoomed, None);
        view.apply(&mut other);
        assert_eq!(other.tab("t").unwrap().zoomed.as_deref(), Some("p"));
        assert_eq!(other.tab("t").unwrap().settled, Some(12));
    }
    #[test]
    fn unseen_survives_a_document_reload_and_is_not_saved() {
        let mut m = model();
        m.tab_mut("t").unwrap().unseen = true;
        let doc = Document::capture(&m, None);
        let view = View::capture(&m);
        assert!(!serde_json::to_string(&view).unwrap().contains("unseen"));
        doc.replace(&mut m, None);
        view.apply(&mut m);
        assert!(m.tab("t").unwrap().unseen);
        let mut fresh = Model::default();
        doc.replace(&mut fresh, None);
        serde_json::from_str::<View>(&serde_json::to_string(&view).unwrap()).unwrap().apply(&mut fresh);
        assert!(!fresh.tab("t").unwrap().unseen);
    }
    #[test]
    fn the_last_plugin_of_each_machine_is_saved_and_a_machine_that_has_not_loaded_keeps_its_saved_one() {
        let mut m = model();
        m.last_plugin.insert("local".into(), "home".into());
        m.last_plugin.insert("box".into(), "lab".into());
        let saved: View = serde_json::from_str(&serde_json::to_string(&View::capture(&m)).unwrap()).unwrap();

        let mut fresh = model();
        saved.apply_machine(&mut fresh, None);
        assert_eq!(fresh.last_plugin.get("local").map(String::as_str), Some("home"));
        assert_eq!(fresh.last_plugin.get("box"), None, "box has not loaded yet");

        let mut next = View::capture(&fresh);
        next.preserve_unloaded(&saved, |machine| machine.is_none());
        assert_eq!(next.last_plugin.get("box").map(String::as_str), Some("lab"), "saving before box loads does not drop its choice");
    }
    fn migration_answer() -> serde_json::Value {
        serde_json::json!({ "machine": "local", "done": true, "target": "core",
            "ids": [{"kind": "workflow", "from": "mealie", "to": "core:mealie"}, {"kind": "mod", "from": "board", "to": "core:board"}, {"kind": "mcp", "from": "x", "to": "core:x"}],
            "loose": [{"kind": "workspace", "from": "notes", "to": "core:notes"}, {"kind": "layout", "from": "triage", "to": "core:triage"}], "skipped": [] })
    }

    #[test]
    fn a_migration_answer_gives_the_moves_the_app_applies_and_none_before_it_ran() {
        let moves = Moves::from_reply(&migration_answer()).unwrap();
        assert_eq!(moves.workflows, [("mealie".to_owned(), "core:mealie".to_owned())]);
        assert_eq!(moves.workspaces, [("notes".to_owned(), "core:notes".to_owned())]);
        assert_eq!((moves.mods.len(), moves.layouts.len()), (1, 1), "an mcp entry is the daemon's");
        let mut waiting = migration_answer();
        waiting["done"] = false.into();
        assert_eq!(Moves::from_reply(&waiting), None);
    }

    fn migration_model() -> Model {
        let mut m = model();
        let flow = |machine: &str, id: &str| Content::View { view: crate::flow_view::VIEW.into(), props: serde_json::json!({ "workflow": format!("{machine}/{id}") }) };
        m.place_tab(&crate::model::workflow_space("local/mealie"), Tab::with_pane("tb1", "mealie", Node::block("p1", flow("local", "mealie"))), "", true);
        m.place_tab(&crate::model::workflow_space("box/mealie"), Tab::with_pane("tb2", "mealie", Node::block("p2", flow("box", "mealie"))), "", true);
        m.place_tab(
            "s",
            Tab::with_pane("tb3", "notes", Node::block("p3", Content::View { view: crate::workspace_view::VIEW.into(), props: serde_json::json!({ "workspace": "local/workspace/notes" }) })),
            "",
            true,
        );
        m
    }

    #[test]
    fn a_migration_renames_workflow_panes_spaces_and_workspace_panes_of_that_machine_only() {
        let mut m = migration_model();
        let moves = Moves::from_reply(&migration_answer()).unwrap();
        assert!(m.migrate_pieces("local", &moves));
        let local = crate::model::workflow_space("local/core:mealie");
        assert!(m.space(&local).is_some() && m.space(&crate::model::workflow_space("local/mealie")).is_none());
        let props = |pane: &str| m.tab_of(pane).and_then(|t| t.root.find(pane)).and_then(Node::content).cloned();
        assert_eq!(props("p1"), Some(Content::View { view: crate::flow_view::VIEW.into(), props: serde_json::json!({ "workflow": "local/core:mealie" }) }));
        assert_eq!(props("p2"), Some(Content::View { view: crate::flow_view::VIEW.into(), props: serde_json::json!({ "workflow": "box/mealie" }) }), "box has not migrated");
        assert_eq!(props("p3"), Some(Content::View { view: crate::workspace_view::VIEW.into(), props: serde_json::json!({ "workspace": "local/workspace/core:notes" }) }));
        assert!(m.space(&crate::model::workflow_space("box/mealie")).is_some());
        assert_eq!(m.migrated.iter().collect::<Vec<_>>(), ["local"]);
        assert!(!m.migrate_pieces("local", &moves), "a second application changes nothing");
    }

    #[test]
    fn a_saved_view_renames_the_workflow_space_keys_and_records_the_machine_as_applied() {
        let mut m = migration_model();
        m.active = Some(crate::model::workflow_space("local/mealie"));
        let mut saved: View = serde_json::from_str(&serde_json::to_string(&View::capture(&m)).unwrap()).unwrap();
        let moves = Moves::from_reply(&migration_answer()).unwrap();
        saved.migrate("local", &moves);
        let text = serde_json::to_string(&saved).unwrap();
        assert!(text.contains("workflow:local/core:mealie") && !text.contains("workflow:local/mealie"));
        assert!(text.contains("workflow:box/mealie"));
        assert_eq!(saved.active.as_deref(), Some("workflow:local/core:mealie"));
        let again = serde_json::to_string(&{
            saved.migrate("local", &moves);
            saved
        })
        .unwrap();
        assert_eq!(again, text, "a second application is a no-op");

        let reread: View = serde_json::from_str(&text).unwrap();
        let mut fresh = Model::default();
        reread.apply_machine(&mut fresh, None);
        assert!(fresh.migrated.contains("local") && !fresh.migrated.contains("box"), "the record is per machine and survives a restart");
        let mut next = View::capture(&fresh);
        next.preserve_unloaded(&reread, |_| false);
        assert!(next.migrated().contains("local"));
    }

    #[test]
    fn a_single_pane_does_not_restore_zoom() {
        let mut m = model();
        m.split("p", Axis::Row, "p2", "t2");
        assert!(m.toggle_zoom("p"));
        let saved = View::capture(&m);

        Document::capture(&model(), None).replace(&mut m, None);
        assert_eq!(m.tab("t").unwrap().zoomed, None);

        saved.apply_machine(&mut m, None);
        assert_eq!(m.tab("t").unwrap().zoomed, None);
    }
    #[test]
    fn remote_roundtrip_qualifies_only_identity_not_mod_props() {
        let mut m = model();
        m.split_with("p", Axis::Row, Node::block("mod", Content::Mod { name: "test".into(), props: serde_json::json!({"terminal":"t1"}) }));
        let doc = Document::capture(&m, None);
        doc.replace(&mut m, Some("mac"));
        assert_eq!(m.address_of("mac/p").as_deref(), Some("mac/t1"));
        assert_eq!(doc, Document::capture(&m, Some("mac")));
        assert!(m.space("s").is_some());
        assert!(m.space("mac/s").is_some());
    }
    /// A view pane (composable-panes.md) is saved with its tab like a
    /// terminal, its props included, and survives a reload.
    #[test]
    fn a_view_pane_round_trips_with_its_props() {
        let mut m = model();
        let props = serde_json::json!({ "machine": null, "scope": "repo:a/app" });
        m.split_with("p", Axis::Row, Node::block("tasks", Content::View { view: "tasks".into(), props: props.clone() }));
        let text = serde_json::to_string(&Document::capture(&m, None)).unwrap();
        let doc: Document = serde_json::from_str(&text).unwrap();
        let mut loaded = model();
        doc.replace(&mut loaded, None);
        let pane = loaded.tab("t").unwrap().root.find("tasks").cloned().expect("the view pane came back");
        assert_eq!(pane.content(), Some(&Content::View { view: "tasks".into(), props }));
        assert!(pane.is_pane(), "a view pane splits, closes and moves like a terminal");
    }

    #[test]
    fn a_view_saved_before_props_still_loads() {
        let node: Node = serde_json::from_value(serde_json::json!({ "id": "b", "type": "block", "content": { "view": "sessions" } })).unwrap();
        assert_eq!(node.content(), Some(&Content::View { view: "sessions".into(), props: serde_json::Value::Null }));
        assert!(!serde_json::to_string(&node).unwrap().contains("props"), "no props written when there are none");
    }

    #[test]
    fn replacement_preserves_valid_view_and_falls_back_when_deleted() {
        let mut m = model();
        m.split("p", Axis::Row, "p2", "t2");
        let doc = Document::capture(&m, None);
        m.focus_pane("p");
        doc.replace(&mut m, None);
        assert_eq!(m.focused_pane().as_deref(), Some("p"));
        let mut other = model();
        other.remove_pane("p");
        Document::capture(&other, None).replace(&mut m, None);
        assert!(m.active_space().is_none());
    }
    /// t-939axdb7: another screen's write that drops the shown space, or any write while nothing is shown, never shows the
    /// first space in its place.
    #[test]
    fn a_reload_never_shows_a_space_the_person_did_not_pick() {
        let mut m = model();
        m.add_space("s2", "other", "/other", Tab::new("t2", "task", "p2", "t2"));
        let mut elsewhere = model();
        elsewhere.add_space("s2", "other", "/other", Tab::new("t2", "task", "p2", "t2"));
        elsewhere.remove_space("s2");
        elsewhere.add_space("s3", "third", "/third", Tab::new("t3", "task", "p3", "t3"));
        assert_eq!(m.active.as_deref(), Some("s2"));
        Document::capture(&elsewhere, None).replace(&mut m, None);
        assert_eq!(m.active, None, "the shown space went: nothing shows");
        Document::capture(&elsewhere, None).replace(&mut m, None);
        assert_eq!(m.active, None, "nothing shown stays nothing shown");
        m.active = Some("s".into());
        Document::capture(&elsewhere, None).replace(&mut m, None);
        assert_eq!(m.active.as_deref(), Some("s"));
    }
    #[test]
    fn late_remote_load_restores_only_that_machines_view() {
        let mut m = model();
        Document::capture(&m, None).replace(&mut m, Some("mac"));
        m.split("mac/p", Axis::Row, "mac/p2", "mac/t2");
        assert!(m.toggle_zoom("mac/p"));
        m.active = Some("mac/s".into());
        let saved = View::capture(&m);
        let doc = Document::capture(&m, Some("mac"));
        m.spaces.retain(|s| s.machine.is_none());
        m.active = Some("s".into());
        m.tab_mut("t").unwrap().settled = Some(42);
        doc.replace(&mut m, Some("mac"));
        saved.apply_machine(&mut m, Some("mac"));
        assert_eq!(m.tab("t").unwrap().settled, Some(42));
        assert_eq!(m.tab("mac/t").unwrap().zoomed.as_deref(), Some("mac/p"));
        assert_eq!(m.active.as_deref(), Some("mac/s"));
    }
    #[test]
    fn seen_attention_survives_a_screen_restart_but_not_a_new_word() {
        let mut m = model();
        m.set_word("t1", Some("done".into()), None, false);
        m.agents.get_mut("t1").unwrap().seen = false;
        let saved = View::capture(&m);
        m.agents.clear();
        saved.apply_machine(&mut m, None);
        assert!(!m.agents["t1"].seen);
        m.set_word("t1", Some("working".into()), None, false);
        saved.apply_machine(&mut m, None);
        assert!(m.agents["t1"].seen);
    }
    /// A newer build may add fields to a space or tab (#718's `floating`): this
    /// build writes them back as they were, so a mixed-version machine keeps them.
    #[test]
    fn unknown_space_and_tab_fields_survive_a_read_and_write() {
        let text = serde_json::json!({"spaces":[{"id":"s","name":"work","folder":"/w","color":"teal","tabs":[{"id":"t","name":"","root":
            {"id":"t","type":"row","children":[{"id":"p","type":"block","content":{"terminal":"t1"}}]},
            "floating":[{"pane":{"id":"q","type":"block","content":{"terminal":"t2"}},"rect":[0.2,0.2,0.6,0.6]}]}]}]});
        let read: Document = serde_json::from_value(text.clone()).unwrap();
        for machine in [None, Some("mac")] {
            let mut m = Model::default();
            read.replace(&mut m, machine);
            let id = |s: &str| qualify(s, machine);
            m.split(&id("p"), Axis::Row, &id("p2"), &id("t3"));
            let written = serde_json::to_value(Document::capture(&m, machine)).unwrap();
            assert_eq!(written["spaces"][0]["color"], "teal", "{machine:?}");
            assert_eq!(written["spaces"][0]["tabs"][0]["floating"], text["spaces"][0]["tabs"][0]["floating"], "{machine:?}");
        }
        // Read and written alone: the same document.
        let mut m = Model::default();
        read.replace(&mut m, None);
        assert_eq!(serde_json::to_value(Document::capture(&m, None)).unwrap(), text);
        assert!(!serde_json::to_string(&Document::capture(&model(), None)).unwrap().contains("rest"), "nothing extra: no field");
    }

    #[test]
    fn shared_fields_can_be_omitted() {
        let doc: Document = serde_json::from_value(serde_json::json!({"spaces":[{"id":"s","tabs":[{"id":"t"}]}]})).unwrap();
        assert_eq!(doc.spaces[0].name, "");
        assert_eq!(doc.spaces[0].folder, "");
        assert_eq!(doc.spaces[0].tabs[0].name, "");
        assert!(doc.spaces[0].tabs[0].root.children().is_empty());
        assert_eq!(serde_json::from_value::<Document>(serde_json::json!({})).unwrap(), Document::default());
    }
    #[test]
    fn machine_blocks_are_deterministic_and_moves_stay_inside_them() {
        let doc = Document::capture(&model(), None);
        let mut m = Model::default();
        doc.replace(&mut m, Some("z"));
        doc.replace(&mut m, Some("a"));
        doc.replace(&mut m, None);
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s", "a/s", "z/s"]);
        m.add_space("s2", "", "", Tab::new("t2", "", "p2", "t2"));
        m.order_spaces();
        assert!(m.move_space("s", usize::MAX));
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s", "a/s", "z/s"]);
        assert!(m.move_space("z/s", 1));
        assert_eq!(m.spaces.last().unwrap().id, "z/s");
        doc.replace(&mut m, Some("a"));
        assert_eq!(m.spaces.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s2", "s", "a/s", "z/s"]);
    }
    #[test]
    fn fresh_ids_are_not_a_per_screen_counter() {
        assert_ne!(Model::default().fresh_id("p"), Model::default().fresh_id("p"));
    }
}
