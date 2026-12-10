//! An agent's todo list as the feed's todo card draws it.

use gpui::*;
use serde_json::Value;

use super::space;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, sidebar_icons};

/// One step of a todo list, with its status word as the daemon wrote it (`pending`, `in_progress` or `completed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlanStep {
    pub text: String,
    pub status: String,
}

/// A tool call's `todos` as the daemon wrote them (`text`, `status`).
pub(super) fn steps_of(todos: &[Value]) -> Vec<PlanStep> {
    todos.iter().map(|step| PlanStep { text: step["text"].as_str().unwrap_or_default().to_owned(), status: step["status"].as_str().unwrap_or("pending").to_owned() }).collect()
}

pub(super) fn plan_row(step: &PlanStep) -> AnyElement {
    let (icon, tone) = match step.status.as_str() {
        "completed" => (Icon::Check, c("dim")),
        "in_progress" => (Icon::StatusInProgress, c("foreground")),
        _ => (Icon::StatusOpen, c("muted")),
    };
    let text = div().min_w_0().text_color(tone).child(step.text.clone());
    let text = if step.status == "in_progress" { text.font_weight(FontWeight::SEMIBOLD) } else { text };
    div().flex().items_start().gap(z(space::ROW)).py(z(space::TIGHT)).child(ui::icon(icon, sidebar_icons::ROW_ICON, tone)).child(text).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::steps_of;
    use serde_json::json;

    /// The todo card reads the daemon's field, never an agent's own input.
    #[test]
    fn steps_come_from_the_daemons_todos_and_a_missing_status_is_pending() {
        let tool = json!({"name": "TodoWrite", "input": {"todos": [{"content": "agent's own shape"}]}, "todos": [{"text": "Read", "status": "completed"}, {"text": "Write"}]});
        let steps = steps_of(tool["todos"].as_array().unwrap());
        assert_eq!(steps.iter().map(|s| (s.text.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("Read", "completed"), ("Write", "pending")]);
    }
}
