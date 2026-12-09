//! The rail beside a wide conversation: the plan, the changes and the subagents at a glance.

use gpui::*;

use super::{ConversationView, space};
use crate::settings::z;
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self};

const SPEC: Spec = Spec { key: "conversation.rail", side: Side::Right, default: Size::Px(super::tier::RAIL_DEFAULT), min: 220.0, max_share: 0.4 };

pub(super) fn width() -> SideWidth {
    SideWidth::load(SPEC)
}

pub(super) fn panel(side: &SideWidth, cx: &mut Context<ConversationView>) -> Stateful<Div> {
    side.panel("conversation-rail-edge", |v: &mut ConversationView| &mut v.rail, cx)
        .id("conversation-rail")
        .debug_selector(|| "conversation-rail".into())
        .overflow_y_scroll()
        .child(div().flex().flex_col().gap(z(space::BLOCK)).px(z(space::BLOCK)).py(z(space::BLOCK)).child(plan(Vec::new())).child(changes(Vec::new())).child(subagents(Vec::new())))
}

fn section(title: &'static str, rows: Vec<AnyElement>, empty: &'static str) -> Div {
    let body = if rows.is_empty() { ui::empty_hint(empty).into_any_element() } else { div().flex().flex_col().children(rows).into_any_element() };
    div().flex().flex_col().child(ui::section_label(title)).child(body)
}

fn plan(rows: Vec<AnyElement>) -> Div {
    section("Plan", rows, "No plan yet")
}

fn changes(rows: Vec<AnyElement>) -> Div {
    section("Changes", rows, "No changes")
}

fn subagents(rows: Vec<AnyElement>) -> Div {
    section("Subagents", rows, "No subagents")
}
