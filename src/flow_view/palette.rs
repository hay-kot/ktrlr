//! The node palette: a docked panel on the canvas's left that lists the node types the workflow's machine runs
//! (`workflow.node_types`), grouped, with a filter. A row drags onto the canvas to add a node there; a double-click
//! adds one in the middle of the view. The view sends the change (`workflow.change`) and keeps how to undo it.

use std::collections::HashSet;

use gpui::*;
use gpui_base::input::InputState;
use serde_json::{Value, json};

use super::graph::Kind;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

/// One node type as the palette lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeType {
    pub kind: String,
    pub label: String,
    pub icon: Icon,
    pub group: String,
    pub about: String,
    /// The tint of its nodes: a source, a script or a sink.
    pub role: Kind,
}

impl NodeType {
    pub fn list_from_reply(reply: &Value) -> Vec<NodeType> {
        let text = |t: &Value, key: &str| t[key].as_str().unwrap_or_default().to_owned();
        reply["types"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let card = super::graph::Card { icon: text(t, "icon"), ..Default::default() };
                let role = match (t["inputs"].as_u64(), text(t, "group").as_str()) {
                    (Some(0), _) => Kind::Source,
                    (_, "Logic") => Kind::Script,
                    _ => Kind::Sink,
                };
                NodeType { kind: text(t, "type"), label: text(t, "label"), icon: card.icon(), group: text(t, "group"), about: text(t, "about"), role }
            })
            .filter(|t| !t.kind.is_empty())
            .collect()
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty() || [&self.label, &self.kind, &self.group].iter().any(|s| s.to_lowercase().contains(&query))
    }
}

/// A line of the palette: a group's header, or a type by its index.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Group { name: String, count: usize, folded: bool },
    Type(usize),
}

/// The palette's lines: each group that has a type matching `query`, in the daemon's order, with its types unless it is
/// folded. A filter opens every group, so a match never hides.
pub fn lines(types: &[NodeType], query: &str, folded: &HashSet<String>) -> Vec<Line> {
    let mut groups: Vec<&str> = Vec::new();
    for t in types {
        if !groups.contains(&t.group.as_str()) {
            groups.push(&t.group);
        }
    }
    let filtering = !query.trim().is_empty();
    let mut lines = Vec::new();
    for group in groups {
        let matching: Vec<usize> = (0..types.len()).filter(|&i| types[i].group == group && types[i].matches(query)).collect();
        if matching.is_empty() {
            continue;
        }
        let folded = !filtering && folded.contains(group);
        lines.push(Line::Group { name: group.to_owned(), count: matching.len(), folded });
        if !folded {
            lines.extend(matching.into_iter().map(Line::Type));
        }
    }
    lines
}

/// The changes that undo `changes`, last first. `added` holds the ids the daemon gave the nodes `add_node` made, in order.
pub fn inverse(changes: &[Value], added: &[String]) -> Vec<Value> {
    let mut ids = added.iter();
    let mut undo: Vec<Value> = changes
        .iter()
        .filter_map(|change| match change["op"].as_str() {
            Some("add_node") => ids.next().map(|id| json!({ "op": "remove_node", "id": id })),
            Some("add_wire") => Some(json!({ "op": "remove_wire", "from": change["from"], "out": change["out"].as_u64().unwrap_or(0), "to": change["to"] })),
            _ => None,
        })
        .collect();
    undo.reverse();
    undo
}

/// A row in hand: the row itself, lifted (`ui::lifted_row`).
#[derive(Clone, Debug)]
pub struct PaletteDrag {
    pub kind: String,
    label: String,
    icon: Icon,
    role: Kind,
    width: f32,
}

impl Render for PaletteDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::lifted_row(row_body(&self.label, self.icon, self.role).w(z(self.width)).rounded(z(tokens::radius::MD)))
    }
}

pub const ROW_TILE: f32 = 20.0;

fn row_body(label: &str, icon: Icon, role: Kind) -> Div {
    let tint = c(role.token());
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .h(z(tokens::size::MENU_ROW))
        .px(z(12.0))
        .child(div().flex_none().size(z(ROW_TILE)).rounded(z(tokens::radius::SM)).bg(tokens::tint(tint, tokens::Tint::Fill)).flex().items_center().justify_center().child(ui::icon(icon, 12.0, tint)))
        .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).child(label.to_owned()))
}

/// What the palette shows while its list is not there.
pub enum Types {
    Loading,
    Ready(Vec<NodeType>),
    Failed(String),
}

pub struct Palette {
    pub types: Types,
    pub filter: Option<Entity<InputState>>,
    pub folded: HashSet<String>,
}

impl Palette {
    pub fn new() -> Self {
        Palette { types: Types::Loading, filter: None, folded: HashSet::new() }
    }

    pub fn query(&self, cx: &App) -> String {
        self.filter.as_ref().map(|f| f.read(cx).value().to_string()).unwrap_or_default()
    }

    pub fn ready(&self) -> &[NodeType] {
        match &self.types {
            Types::Ready(types) => types,
            _ => &[],
        }
    }

    /// The first type the filter leaves, for Enter in the filter.
    pub fn first(&self, cx: &App) -> Option<&NodeType> {
        let types = self.ready();
        lines(types, &self.query(cx), &HashSet::new()).into_iter().find_map(|line| match line {
            Line::Type(i) => Some(&types[i]),
            Line::Group { .. } => None,
        })
    }
}

/// The palette's body: the filter, then the groups. `add` adds a type in the middle of the view; `fold` opens or closes a group.
pub fn body<V: 'static>(
    palette: &Palette,
    width: f32,
    add: impl Fn(&mut V, &str, &mut Context<V>) + Clone + 'static,
    fold: impl Fn(&mut V, &str, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let filter_row = div().flex_none().p(z(8.0)).border_b_1().border_color(c("border")).children(palette.filter.as_ref().map(ui::search_field));
    let list = div().id("flow-palette-list").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().py(z(4.0));
    let list = match &palette.types {
        Types::Loading => list.child(ui::empty_hint("Reading the node types")),
        Types::Failed(e) => list.child(ui::empty_hint(format!("Couldn't read the node types: {e}"))),
        Types::Ready(types) => {
            let query = palette.query(cx);
            let lines = lines(types, &query, &palette.folded);
            if lines.is_empty() {
                list.child(ui::empty_hint(format!("No node type matches \"{}\"", query.trim())))
            } else {
                list.children(lines.into_iter().map(|line| match line {
                    Line::Group { name, count, folded } => {
                        let fold = fold.clone();
                        let key = name.clone();
                        div()
                            .id(SharedString::from(format!("flow-palette-group-{name}")))
                            .debug_selector(move || format!("flow-palette-group-{key}"))
                            .flex()
                            .items_center()
                            .gap(z(6.0))
                            .h(z(tokens::size::MENU_ROW))
                            .mt(z(4.0))
                            .px(z(12.0))
                            .cursor_pointer()
                            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child(name.clone()))
                            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(count.to_string()))
                            .child(ui::icon(if folded { Icon::ChevronRight } else { Icon::ChevronDown }, tokens::size::CHEVRON, c("dim")))
                            .on_click(cx.listener(move |this, _, _, cx| fold(this, &name, cx)))
                            .into_any_element()
                    }
                    Line::Type(i) => {
                        let t = &types[i];
                        let add = add.clone();
                        let kind = t.kind.clone();
                        let selector = format!("flow-palette-{}", t.kind);
                        let drag = PaletteDrag { kind: t.kind.clone(), label: t.label.clone(), icon: t.icon, role: t.role, width: width - 16.0 };
                        let about: SharedString = format!("{} Drag it onto the graph, or double-click to add it in the middle.", t.about).into();
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector.clone())
                            .mx(z(8.0))
                            .rounded(z(tokens::radius::MD))
                            .cursor(CursorStyle::OpenHand)
                            .hover(|s| s.bg(c("hover")))
                            .child(row_body(&t.label, t.icon, t.role))
                            .tooltip(move |_, cx| cx.new(|_| ui::Tip(about.clone())).into())
                            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                if event.click_count() == 2 {
                                    add(this, &kind, cx);
                                }
                            }))
                            .into_any_element()
                    }
                }))
            }
        }
    };
    div().size_full().flex().flex_col().child(filter_row).child(list)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{HashSet, Icon, Kind, Line, NodeType, inverse, lines};
    use serde_json::json;

    fn types() -> Vec<NodeType> {
        NodeType::list_from_reply(&json!({ "machine": "local", "types": [
            { "type": "github", "label": "GitHub search", "icon": "pull-request", "group": "Sources", "about": "Polls.", "inputs": 0, "fields": {} },
            { "type": "cron", "label": "Schedule", "icon": "clock", "group": "Sources", "about": "Due.", "inputs": 0, "fields": {} },
            { "type": "script", "label": "Script", "icon": "code", "group": "Logic", "about": "JS.", "inputs": 1, "fields": {} },
            { "type": "notify", "label": "Notification", "icon": "bell", "group": "Deliver", "about": "Rings.", "inputs": 1, "fields": {} }
        ] }))
    }

    #[test]
    fn types_come_from_the_daemon_with_their_role_and_icon() {
        let types = types();
        assert_eq!(types.iter().map(|t| t.role).collect::<Vec<_>>(), [Kind::Source, Kind::Source, Kind::Script, Kind::Sink]);
        assert_eq!(types[3].icon, Icon::Bell);
    }

    #[test]
    fn groups_keep_the_daemons_order_fold_and_a_filter_opens_them() {
        let types = types();
        let none = HashSet::new();
        let group = |name: &str, count: usize, folded: bool| Line::Group { name: name.into(), count, folded };
        assert_eq!(lines(&types, "", &none), [group("Sources", 2, false), Line::Type(0), Line::Type(1), group("Logic", 1, false), Line::Type(2), group("Deliver", 1, false), Line::Type(3)]);
        let folded: HashSet<String> = ["Sources".to_owned()].into();
        assert_eq!(lines(&types, "", &folded)[..2], [group("Sources", 2, true), group("Logic", 1, false)]);
        assert_eq!(lines(&types, "sched", &folded), [group("Sources", 1, false), Line::Type(1)], "a match shows inside a folded group");
        assert_eq!(lines(&types, "logic", &none), [group("Logic", 1, false), Line::Type(2)], "the group name matches too");
        assert!(lines(&types, "nothing", &none).is_empty());
    }

    #[test]
    fn undo_removes_what_a_change_added_last_first() {
        let changes = [json!({ "op": "add_node", "type": "notify", "pos": [0, 0] }), json!({ "op": "add_wire", "from": "prs", "out": 1, "to": "notify-1" })];
        assert_eq!(inverse(&changes, &["notify-1".to_owned()]), [json!({ "op": "remove_wire", "from": "prs", "out": 1, "to": "notify-1" }), json!({ "op": "remove_node", "id": "notify-1" })]);
        assert!(inverse(&[json!({ "op": "move_node", "id": "a", "pos": [0, 0] })], &[]).is_empty());
    }
}
