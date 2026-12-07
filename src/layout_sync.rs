//! Layout clicks live apart from the layout file in layouts/.state/.

use crate::layout::{
    Align, Background, Content, Edge, Kind, Line, Node, PaneFrame, Size, ThemeChoice,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

// ---- clicks ------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub nodes: BTreeMap<String, NodeState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub floats: BTreeMap<String, FloatState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeChoice>,
    /// The layout file as it was when these clicks were saved: a field the
    /// file changed since (an edit while the app was closed, an update)
    /// drops its click on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    /// A stack's shown child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneClick>,
    /// Moved to the start or the end of its row or column (a sidebar put on
    /// the other side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
    /// The ids of its children in the order someone put them (sidebar sections dragged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    Start,
    End,
}

/// Which end of its parent a node sits at, among two or more children.
pub fn end_of(root: &Node, id: &str) -> Option<End> {
    let siblings = root.parent_of(id)?.children();
    if siblings.len() < 2 {
        return None;
    }
    if siblings.first().is_some_and(|c| c.id == id) {
        Some(End::Start)
    } else if siblings.last().is_some_and(|c| c.id == id) {
        Some(End::End)
    } else {
        None
    }
}

fn child_ids(n: &Node) -> Vec<String> {
    n.children().iter().map(|c| c.id.clone()).collect()
}

/// Puts `id` at index `to` among its parent's children (clamped).
pub fn move_to(root: &mut Node, id: &str, to: usize) -> bool {
    let Some(parent) = root.parent_of(id).map(|p| p.id.clone()) else {
        return false;
    };
    let Some(children) = root.find_mut(&parent).and_then(Node::children_mut) else {
        return false;
    };
    let Some(at) = children.iter().position(|c| c.id == id) else {
        return false;
    };
    let node = children.remove(at);
    children.insert(to.min(children.len()), node);
    true
}

/// Sorts a node's children by `order`. Children it doesn't name (added to
/// the file since) go last, in their own order.
fn reorder(n: &mut Node, order: &[String]) {
    if let Some(children) = n.children_mut() {
        children.sort_by_key(|c| {
            order
                .iter()
                .position(|id| *id == c.id)
                .unwrap_or(usize::MAX)
        });
    }
}

/// Moves a node to the start or the end of its parent's children.
pub fn move_to_end(root: &mut Node, id: &str, end: End) {
    let Some(parent) = root.parent_of(id).map(|p| p.id.clone()) else {
        return;
    };
    let Some(children) = root.find_mut(&parent).and_then(Node::children_mut) else {
        return;
    };
    let Some(at) = children.iter().position(|c| c.id == id) else {
        return;
    };
    let node = children.remove(at);
    match end {
        End::Start => children.insert(0, node),
        End::End => children.push(node),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneClick {
    pub header_height: Option<f32>,
    pub border: Option<Line>,
    pub focus: Option<Line>,
}

fn pane(n: &Node) -> Option<&PaneFrame> {
    match n.content() {
        Some(Content::Context { pane, .. }) => pane.as_ref(),
        _ => None,
    }
}

fn pane_mut(n: &mut Node) -> Option<&mut PaneFrame> {
    match &mut n.kind {
        Kind::Block {
            content: Content::Context { pane, .. },
        } => pane.as_mut(),
        _ => None,
    }
}

impl PaneClick {
    fn of(n: &Node) -> Option<Self> {
        let p = pane(n)?;
        Some(Self {
            header_height: p.header.as_ref().and_then(|h| h.height),
            border: p.border.clone(),
            focus: p.focus.clone(),
        })
    }

    fn apply(&self, n: &mut Node) {
        if let Some(p) = pane_mut(n) {
            if let Some(h) = &mut p.header {
                h.height = self.header_height;
            }
            p.border = self.border.clone();
            p.focus = self.focus.clone();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FloatState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<Edge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

impl NodeState {
    fn is_empty(&self) -> bool {
        self.size.is_none()
            && self.hidden.is_none()
            && self.collapsed.is_none()
            && self.auto.is_none()
            && self.active.is_none()
            && self.background.is_none()
            && self.font_size.is_none()
            && self.pane.is_none()
            && self.end.is_none()
            && self.order.is_none()
    }
}

impl FloatState {
    fn is_empty(&self) -> bool {
        self.edge.is_none() && self.align.is_none() && self.hidden.is_none()
    }
}

fn active(n: &Node) -> Option<&String> {
    match &n.kind {
        crate::layout::Kind::Stack { active, .. } => active.as_ref(),
        _ => None,
    }
}

fn set_active(n: &mut Node, to: Option<String>) {
    if let crate::layout::Kind::Stack { active, .. } = &mut n.kind {
        *active = to;
    }
}

impl State {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.floats.is_empty() && self.theme.is_none()
    }

    /// Drops the clicks on fields `file` changed since they were saved.
    pub fn forget_since_saved(&mut self, file: &Node) {
        if let Some(then) = self
            .file
            .take()
            .and_then(|v| serde_json::from_value::<Node>(v).ok())
        {
            self.forget_edited(&then, file);
        }
    }

    /// The clicks: where `now` differs from `file` in the fields clicks change.
    pub fn between(file: &Node, now: &Node) -> State {
        let mut s = State::default();
        for n in now.walk() {
            let Some(f) = file.find(&n.id) else { continue };
            let mut ns = NodeState::default();
            if n.size != f.size {
                ns.size = n.size;
            }
            if n.hidden != f.hidden {
                ns.hidden = Some(n.hidden);
            }
            if n.collapsed != f.collapsed {
                ns.collapsed = Some(n.collapsed);
            }
            if n.auto != f.auto {
                ns.auto = Some(n.auto);
            }
            if active(n) != active(f) {
                ns.active = active(n).cloned();
            }
            if n.background != f.background {
                ns.background = n.background.clone();
            }
            if n.look.font_size != f.look.font_size {
                ns.font_size = n.look.font_size;
            }
            if PaneClick::of(n) != PaneClick::of(f) {
                ns.pane = PaneClick::of(n);
            }
            let end = end_of(now, &n.id);
            if end.is_some() && end != end_of(file, &n.id) {
                ns.end = end;
            }
            let order = child_ids(n);
            let mut file_order = child_ids(f);
            file_order.retain(|id| order.contains(id));
            if order.len() > 1
                && order
                    .iter()
                    .filter(|id| file_order.contains(id))
                    .ne(file_order.iter())
            {
                ns.order = Some(order);
            }
            if !ns.is_empty() {
                s.nodes.insert(n.id.clone(), ns);
            }
            for fl in &n.floating {
                let Some(ff) = f.floating.iter().find(|x| x.id == fl.id) else {
                    continue;
                };
                let fs = FloatState {
                    edge: (fl.edge != ff.edge).then_some(fl.edge),
                    align: (fl.align != ff.align).then_some(fl.align),
                    hidden: (fl.hidden != ff.hidden).then_some(fl.hidden),
                };
                if !fs.is_empty() {
                    s.floats.insert(fl.id.clone(), fs);
                }
            }
        }
        if now.look.theme != file.look.theme {
            s.theme = now.look.theme.clone();
        }
        s
    }

    /// Puts the clicks onto a tree (ids it doesn't have are left alone).
    pub fn apply(&self, root: &mut Node) {
        for (id, ns) in &self.nodes {
            // A size saved before its row was locked (a page bar dragged taller)
            // must not come back: only a resizable parent takes a saved size.
            let sizable = root.parent_of(id).is_none_or(Node::resizable);
            let Some(n) = root.find_mut(id) else { continue };
            if let Some(sz) = ns.size.filter(|_| sizable) {
                n.size = Some(sz);
            }
            if let Some(h) = ns.hidden {
                n.hidden = h;
            }
            if let Some(c) = ns.collapsed {
                n.collapsed = c;
            }
            if let Some(auto) = ns.auto {
                n.auto = auto;
            }
            if let Some(background) = &ns.background {
                n.background = Some(background.clone());
            }
            if let Some(font_size) = ns.font_size {
                n.look.font_size = Some(font_size);
            }
            if let Some(pane) = &ns.pane {
                pane.apply(n);
            }
            if let Some(a) = &ns.active
                && n.children().iter().any(|c| &c.id == a)
            {
                set_active(n, Some(a.clone()));
            }
        }
        for (id, ns) in &self.nodes {
            if let (Some(order), Some(n)) = (&ns.order, root.find_mut(id)) {
                reorder(n, order);
            }
        }
        for (id, ns) in &self.nodes {
            if let Some(end) = ns.end {
                move_to_end(root, id, end);
            }
        }
        for (id, fs) in &self.floats {
            let Some(f) = root.find_float_mut(id) else {
                continue;
            };
            if let Some(e) = fs.edge {
                f.edge = e;
            }
            if let Some(a) = fs.align {
                f.align = a;
            }
            if let Some(h) = fs.hidden {
                f.hidden = h;
            }
        }
        if let Some(t) = &self.theme {
            root.look.theme = Some(t.clone());
        }
    }

    /// The file changed from `old` to `new`: a field it now sets on purpose
    /// wins over the click on that field.
    pub fn forget_edited(&mut self, old: &Node, new: &Node) {
        // A start or end click is a place among the siblings, like the parent's order: when the
        // file changes the siblings (a new sidebar section), neither holds, and the file's order wins.
        let regrouped: Vec<String> = new
            .walk()
            .into_iter()
            .filter(|n| {
                old.find(&n.id)
                    .is_some_and(|o| child_ids(o) != child_ids(n))
            })
            .flat_map(child_ids)
            .collect();
        for (id, ns) in self.nodes.iter_mut() {
            let (Some(o), Some(n)) = (old.find(id), new.find(id)) else {
                continue;
            };
            if regrouped.contains(id) {
                ns.end = None;
            }
            if o.size != n.size {
                ns.size = None;
            }
            if o.hidden != n.hidden {
                ns.hidden = None;
            }
            if o.collapsed != n.collapsed {
                ns.collapsed = None;
            }
            if o.auto != n.auto {
                ns.auto = None;
            }
            if active(o) != active(n) {
                ns.active = None;
            }
            if o.background != n.background {
                ns.background = None;
            }
            if o.look.font_size != n.look.font_size {
                ns.font_size = None;
            }
            if PaneClick::of(o) != PaneClick::of(n) {
                ns.pane = None;
            }
            if end_of(old, id) != end_of(new, id) {
                ns.end = None;
            }
            if child_ids(o) != child_ids(n) {
                ns.order = None;
            }
        }
        self.nodes.retain(|_, ns| !ns.is_empty());
        let floats = |root: &Node| {
            root.walk()
                .into_iter()
                .flat_map(|n| n.floating.clone())
                .collect::<Vec<_>>()
        };
        let (of, nf) = (floats(old), floats(new));
        for (id, fs) in self.floats.iter_mut() {
            let (Some(o), Some(n)) = (
                of.iter().find(|f| &f.id == id),
                nf.iter().find(|f| &f.id == id),
            ) else {
                continue;
            };
            if o.edge != n.edge {
                fs.edge = None;
            }
            if o.align != n.align {
                fs.align = None;
            }
            if o.hidden != n.hidden {
                fs.hidden = None;
            }
        }
        self.floats.retain(|_, fs| !fs.is_empty());
        if old.look.theme != new.look.theme {
            self.theme = None;
        }
    }
}

/// `now` with the click fields put back as `file` has them: what's left
/// differs from `file` only by deliberate changes (a mod docked, `layout.set`).
pub fn without_clicks(file: &Node, now: &Node) -> Node {
    let mut out = now.clone();
    let ids: Vec<String> = out.walk().iter().map(|n| n.id.clone()).collect();
    for id in ids {
        let (Some(f), Some(n)) = (file.find(&id), out.find_mut(&id)) else {
            continue;
        };
        n.size = f.size;
        n.hidden = f.hidden;
        n.collapsed = f.collapsed;
        n.auto = f.auto;
        n.background = f.background.clone();
        n.look.font_size = f.look.font_size;
        if let Some(pane) = PaneClick::of(f) {
            pane.apply(n);
        }
        let a = active(f).cloned();
        set_active(n, a);
        let ff = f.floating.clone();
        for fl in n.floating.iter_mut() {
            if let Some(o) = ff.iter().find(|x| x.id == fl.id) {
                fl.edge = o.edge;
                fl.align = o.align;
                fl.hidden = o.hidden;
            }
        }
    }
    for n in file.walk() {
        if let Some(o) = out.find_mut(&n.id) {
            reorder(o, &child_ids(n));
        }
    }
    for n in file.walk() {
        if let Some(end) = end_of(file, &n.id)
            && end_of(&out, &n.id) != Some(end)
        {
            move_to_end(&mut out, &n.id, end);
        }
    }
    out.look.theme = file.look.theme.clone();
    out
}

// ---- updates -----------------------------------------------------------

/// Whole numbers written as `268.0` (the app's own saves) read as `268`, so
/// a number nobody changed never counts as a change.
pub fn normalize(v: &mut Value) {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e15)
                && n.as_i64().is_none()
            {
                *v = Value::from(f as i64);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize),
        Value::Object(m) => m.values_mut().for_each(normalize),
        _ => {}
    }
}

/// A layout as its file holds it: pretty, whole numbers without `.0`.
pub fn text_of(n: &Node) -> String {
    let mut v = serde_json::to_value(n).unwrap_or_default();
    normalize(&mut v);
    serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(j: Value) -> Node {
        serde_json::from_value(j).unwrap()
    }

    #[test]
    fn a_sidebar_moved_to_the_other_side_is_a_click() {
        let file = node(json!({"id":"root","type":"row","children":[
            {"id":"sidebar","type":"column","size":{"px":268},"children":[]},
            {"id":"work","type":"column","children":[]}]}));
        let mut now = file.clone();
        move_to_end(&mut now, "sidebar", End::End);
        let ids = |n: &Node| {
            n.children()
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&now), ["work", "sidebar"]);
        let clicks = State::between(&file, &now);
        assert_eq!(clicks.nodes["sidebar"].end, Some(End::End));
        assert_eq!(
            text_of(&without_clicks(&file, &now)),
            text_of(&file),
            "the move is not a structure edit"
        );
        let mut again = file.clone();
        clicks.apply(&mut again);
        assert_eq!(ids(&again), ["work", "sidebar"]);
        let mut moved_back = clicks.clone();
        let edited = node(json!({"id":"root","type":"row","children":[
            {"id":"work","type":"column","children":[]},
            {"id":"sidebar","type":"column","children":[]}]}));
        moved_back.forget_edited(&file, &edited);
        assert!(
            moved_back
                .nodes
                .get("sidebar")
                .is_none_or(|ns| ns.end.is_none()),
            "the file moving it wins"
        );
    }

    #[test]
    fn sections_put_in_another_order_are_a_click_per_page() {
        let file = node(json!({"id":"lists","type":"column","children":[
            {"id":"sessions","type":"column","children":[]},
            {"id":"terminals","type":"column","children":[]},
            {"id":"agents","type":"column","children":[]}]}));
        let mut now = file.clone();
        assert!(move_to(&mut now, "terminals", 0));
        assert_eq!(child_ids(&now), ["terminals", "sessions", "agents"]);
        let clicks = State::between(&file, &now);
        assert_eq!(
            clicks.nodes["lists"].order.as_deref(),
            Some(&["terminals".to_owned(), "sessions".into(), "agents".into()][..])
        );
        assert_eq!(
            text_of(&without_clicks(&file, &now)),
            text_of(&file),
            "a move is not a structure edit"
        );
        let mut again = file.clone();
        clicks.apply(&mut again);
        assert_eq!(child_ids(&again), ["terminals", "sessions", "agents"]);
        let grown = node(json!({"id":"lists","type":"column","children":[
            {"id":"sessions","type":"column","children":[]},
            {"id":"terminals","type":"column","children":[]},
            {"id":"agents","type":"column","children":[]},
            {"id":"chats","type":"column","children":[]}]}));
        let mut kept = clicks.clone();
        kept.forget_edited(&file, &file);
        let mut on_grown = grown.clone();
        kept.apply(&mut on_grown);
        assert_eq!(
            child_ids(&on_grown),
            ["terminals", "sessions", "agents", "chats"],
            "a section the file adds goes last"
        );
        let mut forgotten = clicks.clone();
        forgotten.forget_edited(&file, &grown);
        assert!(
            forgotten
                .nodes
                .get("lists")
                .is_none_or(|ns| ns.order.is_none()),
            "the file changing its children wins"
        );
        assert!(State::between(&file, &file.clone()).nodes.is_empty());
    }

    #[test]
    fn a_folded_section_is_a_click() {
        let file = node(
            json!({"id":"lists","type":"column","children":[{"id":"terminals","type":"column","children":[]}]}),
        );
        let mut now = file.clone();
        now.find_mut("terminals").unwrap().collapsed = true;
        let clicks = State::between(&file, &now);
        assert_eq!(clicks.nodes["terminals"].collapsed, Some(true));
        assert_eq!(without_clicks(&file, &now), file);
        let mut again = file.clone();
        clicks.apply(&mut again);
        assert!(again.find("terminals").unwrap().collapsed);
    }

    #[test]
    fn auto_height_is_a_click_that_a_file_edit_of_the_field_overrides() {
        let file = node(json!({"id":"lists","type":"column","children":[
            {"id":"terminals","type":"column","auto":true,"children":[]},
            {"id":"agents","type":"column","children":[]}]}));
        let mut now = file.clone();
        now.find_mut("terminals").unwrap().auto = false;
        now.find_mut("agents").unwrap().auto = true;
        let clicks = State::between(&file, &now);
        assert_eq!(
            clicks.nodes["terminals"].auto,
            Some(false),
            "turning off a shipped auto is saved too"
        );
        assert_eq!(clicks.nodes["agents"].auto, Some(true));
        assert_eq!(without_clicks(&file, &now), file);
        let mut again = file.clone();
        clicks.apply(&mut again);
        assert_eq!(again, now);

        let mut edited = file.clone();
        edited.find_mut("terminals").unwrap().auto = false;
        let mut forgotten = clicks.clone();
        forgotten.forget_edited(&file, &edited);
        assert!(
            !forgotten.nodes.contains_key("terminals"),
            "the file now sets it on purpose"
        );
        assert_eq!(forgotten.nodes["agents"].auto, Some(true));
    }

    #[test]
    fn the_sections_someone_reordered_take_the_shipped_order_once_it_changes() {
        let text = std::fs::read_to_string(format!(
            "{}/defaults/layouts/code.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let shipped = node(serde_json::from_str(&text).unwrap());
        let ids = |root: &Node| child_ids(root.find("sidebar-lists").unwrap());
        assert_eq!(
            ids(&shipped),
            [
                "pinned",
                "agents",
                "terminals",
                "sessions",
                "spaces",
                "inbox",
                "workflows",
                "tasks",
                "schedules",
                "runs",
                "drive",
                "chats"
            ]
        );

        // The order the file had before: Sessions second, Agents after Spaces.
        let mut before = shipped.clone();
        let old_order = [
            "pinned",
            "sessions",
            "terminals",
            "spaces",
            "agents",
            "inbox",
            "workflows",
            "tasks",
            "schedules",
            "runs",
            "drive",
            "chats",
        ]
        .map(String::from)
        .to_vec();
        reorder(before.find_mut("sidebar-lists").unwrap(), &old_order);
        let mut reordered = before.clone();
        assert!(move_to(&mut reordered, "chats", 0));
        let mut saved = State::between(&before, &reordered);
        saved.file = serde_json::to_value(&before).ok();

        let mut loaded = saved.clone();
        loaded.forget_since_saved(&shipped);
        let mut shown = shipped.clone();
        loaded.apply(&mut shown);
        assert_eq!(
            ids(&shown),
            ids(&shipped),
            "the shipped order wins over the saved one, one time"
        );

        let mut again = State::between(&shipped, &shown);
        again.file = serde_json::to_value(&shipped).ok();
        let mut next = shipped.clone();
        move_to(&mut next, "chats", 0);
        let mut moved = State::between(&shipped, &next);
        moved.file = serde_json::to_value(&shipped).ok();
        moved.forget_since_saved(&shipped);
        let mut shown = shipped.clone();
        moved.apply(&mut shown);
        assert_eq!(
            ids(&shown).first().map(String::as_str),
            Some("chats"),
            "a move made on the new order is kept"
        );
        assert!(again.nodes.is_empty());
    }

    #[test]
    fn desktop_wallpaper_and_pixel_fit_are_clicks_not_structure_edits() {
        let file = node(json!({
            "id":"root", "type":"column", "font_size":16, "background":"#008080",
            "children":[{"id":"main", "type":"block", "content":{"tab":"active","pane":{
                "header":{"content":{"mod":"win98"},"height":18},
                "border":{"width":3,"color":"#c0c0c0"}, "focus":{"width":3,"color":"#c0c0c0"}
            }}}]
        }));
        let mut now = file.clone();
        now.background = Some(Background::Color("#123456".into()));
        now.look.font_size = Some(20.0);
        let p = pane_mut(now.find_mut("main").unwrap()).unwrap();
        p.header.as_mut().unwrap().height = Some(25.0);
        p.border.as_mut().unwrap().width = 4.0;
        p.focus.as_mut().unwrap().width = 4.0;
        assert_eq!(without_clicks(&file, &now), file);
        let state = State::between(&file, &now);
        let mut shown = file.clone();
        state.apply(&mut shown);
        assert_eq!(shown, now);
        shown.find_mut("main").unwrap().kind = Kind::Block {
            content: Content::Mod {
                name: "other".into(),
                props: Value::Null,
            },
        };
        assert_ne!(without_clicks(&file, &shown), file);
    }

    #[test]
    fn clicks_are_kept_apart_and_an_edit_wins() {
        let file = node(json!({ "id": "root", "type": "row", "children": [
            { "id": "side", "type": "block", "size": { "px": 240 }, "content": { "mod": "spaces" } },
            { "id": "panel", "type": "stack", "hidden": true, "active": "a", "children": [
                { "id": "a", "type": "block", "content": { "mod": "files" } },
                { "id": "b", "type": "block", "content": { "mod": "changes" } } ] } ] }));
        let mut now = file.clone();
        now.find_mut("side").unwrap().size = Some(Size::Px { px: 300.0 });
        now.find_mut("panel").unwrap().hidden = false;
        assert!(now.select("panel", "b"));
        let s = State::between(&file, &now);
        assert_eq!(s.nodes.len(), 2);
        assert_eq!(without_clicks(&file, &now), file);
        let mut again = file.clone();
        s.apply(&mut again);
        assert_eq!(again, now);
        // The file now sets the sidebar's width itself: that wins.
        let mut edited = file.clone();
        edited.find_mut("side").unwrap().size = Some(Size::Px { px: 200.0 });
        let mut s2 = s.clone();
        s2.forget_edited(&file, &edited);
        assert!(s2.nodes.get("side").is_none());
        assert!(s2.nodes.get("panel").is_some());
    }

    #[test]
    fn an_edit_made_while_closed_beats_an_older_click() {
        let file = node(json!({ "id": "root", "type": "row", "children": [
            { "id": "side", "type": "block", "size": { "px": 240 }, "content": { "mod": "spaces" } },
            { "id": "main", "type": "block", "size": { "px": 500 }, "content": { "tab": "active" } } ] }));
        let mut now = file.clone();
        now.find_mut("side").unwrap().size = Some(Size::Px { px: 300.0 });
        now.find_mut("main").unwrap().size = Some(Size::Px { px: 600.0 });
        let mut s = State::between(&file, &now);
        s.file = serde_json::to_value(&file).ok();
        // Quit; someone sets the sidebar to 200 in the file; start.
        let mut edited = file.clone();
        edited.find_mut("side").unwrap().size = Some(Size::Px { px: 200.0 });
        s.forget_since_saved(&edited);
        let mut shown = edited.clone();
        s.apply(&mut shown);
        assert_eq!(
            shown.find("side").unwrap().size,
            Some(Size::Px { px: 200.0 })
        );
        assert_eq!(
            shown.find("main").unwrap().size,
            Some(Size::Px { px: 600.0 })
        );
    }

    #[test]
    fn a_saved_size_in_a_locked_column_is_ignored() {
        let file = node(
            json!({ "id": "root", "type": "column", "resizable": false, "children": [
            { "id": "topbar", "type": "block", "size": { "px": 40 }, "content": { "mod": "page-bar" } },
            { "id": "page", "type": "row", "children": [
                { "id": "side", "type": "block", "size": { "px": 240 }, "content": { "mod": "spaces" } },
                { "id": "main", "type": "block", "content": { "tab": "active" } } ] } ] }),
        );
        let mut s = State::default();
        s.nodes.insert(
            "topbar".into(),
            NodeState {
                size: Some(Size::Px { px: 90.0 }),
                ..Default::default()
            },
        );
        s.nodes.insert(
            "side".into(),
            NodeState {
                size: Some(Size::Px { px: 300.0 }),
                ..Default::default()
            },
        );
        let mut shown = file.clone();
        s.apply(&mut shown);
        assert_eq!(
            shown.find("topbar").unwrap().size,
            Some(Size::Px { px: 40.0 })
        );
        assert_eq!(
            shown.find("side").unwrap().size,
            Some(Size::Px { px: 300.0 })
        );
    }

    #[test]
    fn the_code_page_keeps_its_agents_section() {
        let text = std::fs::read_to_string(format!(
            "{}/defaults/layouts/code.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let root = node(serde_json::from_str(&text).unwrap());
        let lists = root
            .find("sidebar-lists")
            .expect("the Code page's sidebar sections");
        let agents = lists
            .children()
            .iter()
            .find(|n| n.id == "agents")
            .expect("an Agents section");
        assert!(!agents.hidden);
        assert!(
            matches!(agents.content(), Some(Content::Mod { name, props }) if name == "sheet-side" && props["part"] == "agents")
        );
    }

    #[test]
    fn pinned_shows_first_for_someone_who_had_reordered_the_sidebar_sections() {
        let text = std::fs::read_to_string(format!(
            "{}/defaults/layouts/code.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let shipped = node(serde_json::from_str(&text).unwrap());
        let ids = |root: &Node| child_ids(root.find("sidebar-lists").unwrap());
        assert_eq!(
            ids(&shipped).first().map(String::as_str),
            Some("pinned"),
            "the shipped Code page lists Pinned first"
        );

        // The file as it was before Pinned, and the person's order saved on it.
        let mut before = shipped.clone();
        before
            .find_mut("sidebar-lists")
            .unwrap()
            .children_mut()
            .unwrap()
            .retain(|c| c.id != "pinned");
        let mut reordered = before.clone();
        assert!(move_to(&mut reordered, "chats", 0));
        let mut saved = State::between(&before, &reordered);
        saved.file = serde_json::to_value(&before).ok();
        assert_eq!(
            saved.nodes["sidebar-lists"]
                .order
                .as_deref()
                .map(<[String]>::len),
            Some(before.find("sidebar-lists").unwrap().children().len())
        );

        let mut loaded = saved.clone();
        loaded.forget_since_saved(&shipped);
        let mut shown = shipped.clone();
        loaded.apply(&mut shown);
        assert_eq!(
            ids(&shown),
            ids(&shipped),
            "the file adding a section wins over the saved order, so Pinned is first"
        );

        let mut unversioned = saved;
        unversioned.file = None;
        let mut shown = shipped.clone();
        unversioned.apply(&mut shown);
        assert_ne!(
            ids(&shown).first().map(String::as_str),
            Some("pinned"),
            "clicks saved without the file they were made on cannot tell a new section from an old one: it goes after the named ones"
        );
    }

    #[test]
    fn chats_shows_last_for_someone_who_had_reordered_the_sidebar_sections() {
        let text = std::fs::read_to_string(format!(
            "{}/defaults/layouts/code.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let shipped = node(serde_json::from_str(&text).unwrap());
        let ids = |root: &Node| child_ids(root.find("sidebar-lists").unwrap());
        assert_eq!(
            ids(&shipped).last().map(String::as_str),
            Some("chats"),
            "the shipped Code page lists Chats last"
        );
        assert!(
            shipped.find("chats").unwrap().collapsed,
            "the library starts folded"
        );

        let mut before = shipped.clone();
        before
            .find_mut("sidebar-lists")
            .unwrap()
            .children_mut()
            .unwrap()
            .retain(|c| c.id != "chats");
        let mut reordered = before.clone();
        assert!(move_to(&mut reordered, "agents", 0));
        let mut saved = State::between(&before, &reordered);
        saved.file = serde_json::to_value(&before).ok();

        saved.forget_since_saved(&shipped);
        let mut shown = shipped.clone();
        saved.apply(&mut shown);
        assert_eq!(
            ids(&shown),
            ids(&shipped),
            "the file adding a section wins over the saved order, so Chats is last"
        );
    }

    #[test]
    fn shipped_page_bars_cannot_be_resized() {
        for name in ["code", "tasks", "terminals"] {
            let text = std::fs::read_to_string(format!(
                "{}/defaults/layouts/{name}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            let root = node(serde_json::from_str(&text).unwrap());
            assert!(!root.resizable(), "{name}: its top row would drag taller");
        }
    }

    #[test]
    fn shipped_layouts_name_every_node() {
        fn missing(v: &Value, at: &str, out: &mut Vec<String>) {
            if v.get("id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                out.push(at.to_owned());
            }
            for (k, list) in [
                ("children", v.get("children")),
                ("floating", v.get("floating")),
            ] {
                for (i, c) in list
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    missing(c, &format!("{at}/{k}[{i}]"), out);
                }
            }
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/layouts");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let mut out = vec![];
            missing(&v, "root", &mut out);
            assert!(
                out.is_empty(),
                "{}: nodes without an id: {out:?}",
                path.display()
            );
        }
    }
}
