//! The rail beside a wide conversation: the plan, the changes and the subagents at a glance.

use gpui::*;
use serde_json::Value;

use super::{ConversationView, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, sidebar_icons};

/// One step of the agent's latest todo list, with its status word as the daemon wrote it (`pending`, `in_progress`
/// or `completed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlanStep {
    pub text: String,
    pub status: String,
}

impl PlanStep {
    pub(super) fn in_progress(&self) -> bool {
        self.status == "in_progress"
    }
}

/// The todo list of the conversation's newest tool call that has one. A later call replaces the list whole, so older
/// calls say nothing about the plan now. A subagent keeps a todo list of its own, which is not the conversation's plan.
pub(super) fn latest_plan(items: &[Value]) -> Vec<PlanStep> {
    let todos = items.iter().rev().filter(|item| !super::is_subagents(item)).filter_map(|item| item["tool"]["todos"].as_array()).find(|todos| !todos.is_empty());
    todos.into_iter().flatten().map(|step| PlanStep { text: step["text"].as_str().unwrap_or_default().to_owned(), status: step["status"].as_str().unwrap_or("pending").to_owned() }).collect()
}

impl ConversationView {
    pub(super) fn plan_steps(&self) -> Vec<PlanStep> {
        daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| latest_plan(&c.items))).unwrap_or_default()
    }
}

const SPEC: Spec = Spec { key: "conversation.rail", side: Side::Right, default: Size::Px(super::tier::RAIL_DEFAULT), min: 220.0, max_share: 0.4 };

pub(super) fn width() -> SideWidth {
    SideWidth::load(SPEC)
}

pub(super) fn panel(side: &SideWidth, steps: Vec<PlanStep>, cx: &mut Context<ConversationView>) -> Stateful<Div> {
    side.panel("conversation-rail-edge", |v: &mut ConversationView| &mut v.rail, cx).id("conversation-rail").debug_selector(|| "conversation-rail".into()).overflow_y_scroll().child(
        div().flex().flex_col().gap(z(space::BLOCK)).px(z(space::BLOCK)).py(z(space::BLOCK)).child(plan(steps.iter().map(plan_row).collect())).child(changes(Vec::new())).child(subagents(Vec::new())),
    )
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

fn plan_row(step: &PlanStep) -> AnyElement {
    let (icon, tone) = match step.status.as_str() {
        "completed" => (Icon::Check, c("dim")),
        "in_progress" => (Icon::StatusInProgress, c("foreground")),
        _ => (Icon::StatusOpen, c("muted")),
    };
    let text = div().min_w_0().text_color(tone).child(step.text.clone());
    let text = if step.in_progress() { text.font_weight(FontWeight::SEMIBOLD) } else { text };
    div().flex().items_start().gap(z(space::ROW)).py(z(space::TIGHT)).child(ui::icon(icon, sidebar_icons::ROW_ICON, tone)).child(text).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::latest_plan;
    use serde_json::json;

    fn call(id: &str, todos: serde_json::Value) -> serde_json::Value {
        json!({"id": id, "kind": "tool", "tool": {"name": "TodoWrite", "todos": todos}})
    }

    #[test]
    fn the_newest_todo_call_wins_and_calls_without_todos_are_skipped() {
        let items = vec![
            call("a", json!([{"text": "old", "status": "pending"}])),
            call("b", json!([{"text": "Read", "status": "completed"}, {"text": "Write", "status": "in_progress"}, {"text": "Test", "status": "pending"}])),
            json!({"id": "c", "kind": "tool", "tool": {"name": "Bash"}}),
            json!({"id": "d", "kind": "assistant", "text": "hi"}),
            json!({"id": "e", "kind": "tool", "parent": "t-agent", "tool": {"name": "TodoWrite", "todos": [{"text": "subagent's own", "status": "pending"}]}}),
        ];
        let plan = latest_plan(&items);
        assert_eq!(plan.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["Read", "Write", "Test"]);
        assert_eq!(plan.iter().position(|s| s.in_progress()), Some(1));
        assert!(latest_plan(&[json!({"id": "c", "kind": "tool", "tool": {"name": "Bash"}})]).is_empty());
    }
}
