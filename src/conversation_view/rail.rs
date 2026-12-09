//! The rail beside a wide conversation: the plan, the changes and the subagents at a glance.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::session_info::{Run, Subagent, how_it_went};
use super::{ConversationView, ConversationViewEvent, space};
use crate::daemon;
use crate::diff_view::data::{Changes, Target};
use crate::settings::{color as c, z};
use crate::status::FileChange;
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Load, Place, mono, sidebar_icons, tokens};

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
    todos.map(|todos| steps_of(todos)).unwrap_or_default()
}

/// A tool call's `todos` as the daemon wrote them (`text`, `status`).
pub(super) fn steps_of(todos: &[Value]) -> Vec<PlanStep> {
    todos.iter().map(|step| PlanStep { text: step["text"].as_str().unwrap_or_default().to_owned(), status: step["status"].as_str().unwrap_or("pending").to_owned() }).collect()
}

/// What an empty Plan section says: the agent may still send a plan, or it never does (the daemon's `no_plan`).
pub(super) fn plan_empty_hint(view: &Value) -> String {
    match view["agent"].as_str().filter(|agent| !agent.is_empty()) {
        Some(agent) if view["no_plan"] == true => format!("{agent} doesn't publish a plan"),
        _ => "No plan yet".into(),
    }
}

impl ConversationView {
    pub(super) fn plan_empty(&self) -> String {
        daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| plan_empty_hint(&c.view))).unwrap_or_else(|| plan_empty_hint(&Value::Null))
    }

    pub(super) fn plan_steps(&self) -> Vec<PlanStep> {
        daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| latest_plan(&c.items))).unwrap_or_default()
    }

    pub(super) fn subagents(&self) -> Vec<Subagent> {
        daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| super::session_info::lineage(&c.items).0)).unwrap_or_default()
    }
}

/// One changed file of the session, as the Changes section draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChangeRow {
    pub path: String,
    pub change: FileChange,
    /// `None` for a binary file, which has no line counts.
    pub counts: Option<(u32, u32)>,
}

/// The session's changed files in the daemon's order, or the reason there are none to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ChangeList {
    pub unavailable: Option<String>,
    pub rows: Vec<ChangeRow>,
}

impl ChangeList {
    pub(super) fn from_changes(changes: &Changes) -> Self {
        let rows = changes
            .files
            .iter()
            .map(|file| ChangeRow {
                path: file.path.clone(),
                change: FileChange::parse(file.letter()).unwrap_or(FileChange::Modified),
                counts: (!file.binary).then_some((file.additions, file.deletions)),
            })
            .collect();
        Self { unavailable: changes.unavailable.clone(), rows }
    }
}

/// Whether the rail reads the changes again: the first time, when the daemon reported the checkout moved, or after a
/// failed read on the next news.
pub(super) fn needs_read(seen: Option<u64>, now: u64, failed: bool, on_news: bool) -> bool {
    seen != Some(now) || (failed && on_news)
}

/// The state after a read: a failed read keeps the last good list, so a daemon hiccup does not empty the rail.
pub(super) fn settle(previous: Load<ChangeList>, result: Result<Changes, String>) -> Load<ChangeList> {
    match (result, previous) {
        (Ok(changes), _) => Load::Ready(ChangeList::from_changes(&changes)),
        (Err(_), ready @ Load::Ready(_)) => ready,
        (Err(error), _) => Load::Failed(error.into()),
    }
}

impl ConversationView {
    /// Reads the changes while the rail is drawn, never for a pane that does not show it.
    pub(super) fn sync_changes(&mut self, on_news: bool, cx: &mut Context<Self>) {
        let now = daemon::diff_changes(&self.session);
        if !self.railed || self.session.is_empty() || !needs_read(self.changes_seen, now, self.changes_failed, on_news) {
            return;
        }
        self.changes_seen = Some(now);
        self.changes_read += 1;
        let read = self.changes_read;
        let (source, session) = (self.diff_source.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move { source.changes(&session, &Target::default()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if read != this.changes_read {
                    return;
                }
                this.changes_failed = result.is_err();
                this.changes = settle(std::mem::take(&mut this.changes), result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

const SPEC: Spec = Spec { key: "conversation.rail", side: Side::Right, default: Size::Px(super::tier::RAIL_DEFAULT), min: 220.0, max_share: 0.4 };

pub(super) fn width() -> SideWidth {
    SideWidth::load(SPEC)
}

/// The key of the Changes list's scroll among the view's capped boxes.
pub(super) const CHANGES_SCROLL: &str = "rail-changes";
/// Changed files the rail lists before its list scrolls and offers the diff view (Hayden, t-faevrb1p: a long list
/// pushed Subagents out of the rail).
const CHANGES_SHOWN: usize = 10;
/// `CHANGES_SHOWN` rows of `change_row`, about 27 pt each.
pub(super) const CHANGES_CAP: f32 = 270.0;

pub(super) fn panel(
    side: &SideWidth,
    steps: Vec<PlanStep>,
    plan_empty: String,
    files: &Load<ChangeList>,
    scroll: &ScrollHandle,
    agents: Vec<Subagent>,
    cx: &mut Context<ConversationView>,
) -> Stateful<Div> {
    side.panel("conversation-rail-edge", |v: &mut ConversationView| &mut v.rail, cx).id("conversation-rail").debug_selector(|| "conversation-rail".into()).overflow_y_scroll().child(
        div()
            .flex()
            .flex_col()
            .gap(z(space::BLOCK))
            .px(z(space::BLOCK))
            .py(z(space::BLOCK))
            .child(plan(steps.iter().map(plan_row).collect(), plan_empty))
            .child(changes(files, scroll, cx))
            .child(subagents(agents, cx)),
    )
}

fn section(title: &'static str, rows: Vec<AnyElement>, empty: impl Into<SharedString>) -> Div {
    let body = if rows.is_empty() { ui::empty_hint(empty).into_any_element() } else { div().flex().flex_col().children(rows).into_any_element() };
    div().flex().flex_col().child(ui::section_label(title)).child(body)
}

fn plan(rows: Vec<AnyElement>, empty: String) -> Div {
    section("Plan", rows, empty)
}

fn changes(files: &Load<ChangeList>, scroll: &ScrollHandle, cx: &mut Context<ConversationView>) -> Div {
    let body = match files {
        Load::Ready(list) if list.unavailable.is_some() => ui::empty_hint(list.unavailable.clone().filter(|why| !why.is_empty()).unwrap_or_else(|| "No checkout".into())).into_any_element(),
        _ => match ui::load_note("conversation-changes-note", files, |list| list.rows.is_empty(), "No changes", Place::List) {
            Some(note) => note,
            None => match files {
                Load::Ready(list) => {
                    let rows = div().flex().flex_col().children(list.rows.iter().enumerate().map(|(ix, row)| change_row(ix, row, cx)));
                    let more = list.rows.len() > CHANGES_SHOWN;
                    div().flex().flex_col().child(super::capped_to(CHANGES_CAP, CHANGES_SCROLL, scroll, rows)).when(more, |d| d.child(open_all(list.rows.len(), cx))).into_any_element()
                }
                _ => div().into_any_element(),
            },
        },
    };
    div().flex().flex_col().child(ui::section_label("Changes")).child(body)
}

/// Under a list longer than the rail shows: the count and the way to the diff view, where every file has room.
fn open_all(files: usize, cx: &mut Context<ConversationView>) -> impl IntoElement {
    div()
        .id("conversation-changes-open-all")
        .debug_selector(|| "conversation-changes-open-all".into())
        .pt(z(space::TIGHT))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("muted"))
        .cursor_pointer()
        .hover(|s| s.text_color(c("foreground")))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::OpenDiff)))
        .child(format!("{files} files \u{b7} Open in diff view"))
}

fn change_row(ix: usize, row: &ChangeRow, cx: &mut Context<ConversationView>) -> AnyElement {
    let tone = c(row.change.token());
    let full = SharedString::from(row.path.clone());
    let counts = row.counts.map(|(added, removed)| {
        div()
            .flex()
            .flex_none()
            .gap(z(space::TIGHT))
            .font_family(mono())
            .text_size(z(tokens::text::DETAIL))
            .child(div().text_color(c(FileChange::Added.count_token(added))).child(format!("+{added}")))
            .child(div().text_color(c(FileChange::Deleted.count_token(removed))).child(format!("-{removed}")))
    });
    div()
        .id(("conversation-change", ix))
        .flex()
        .items_center()
        .gap(z(space::ROW))
        .py(z(space::TIGHT))
        .cursor_pointer()
        .tooltip(ui::tip(full))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::OpenDiff)))
        .child(div().flex_none().font_family(mono()).text_color(tone).child(row.change.letter()))
        // The cut follows the rail's width and drops the start, so the file name stays.
        .child(div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis_start().text_color(c("foreground")).child(row.path.clone()))
        .children(counts)
        .into_any_element()
}

fn subagents(agents: Vec<Subagent>, cx: &mut Context<ConversationView>) -> Div {
    section("Subagents", agents.iter().enumerate().map(|(ix, agent)| subagent_row(ix, agent, cx)).collect(), "No subagents")
}

/// A click shows the subagent's call in the feed with its run open, as the context line's menu does.
fn subagent_row(ix: usize, agent: &Subagent, cx: &mut Context<ConversationView>) -> AnyElement {
    let (icon, hint) = how_it_went(agent);
    let running = agent.run == Run::Running;
    let tone = if running { c("foreground") } else { c("muted") };
    let id = agent.id.clone();
    div()
        .id(("conversation-rail-subagent", ix))
        .debug_selector(move || format!("conversation-rail-subagent-{ix}"))
        .flex()
        .items_center()
        .gap(z(space::ROW))
        .py(z(space::TIGHT))
        .cursor_pointer()
        .tooltip(ui::tip(agent.title.clone()))
        .on_click(cx.listener(move |this, _, _, cx| this.reveal(&id, cx)))
        .child(ui::icon(icon, sidebar_icons::ROW_ICON, tone))
        .child(div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis().text_color(tone).child(agent.title.clone()))
        .children(hint.map(|hint| div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(hint)))
        .into_any_element()
}

pub(super) fn plan_row(step: &PlanStep) -> AnyElement {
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
    use super::{ChangeList, latest_plan, needs_read, plan_empty_hint, settle, steps_of};
    use crate::diff_view::data::{ChangedFile, Changes};
    use crate::status::FileChange;
    use crate::ui::Load;
    use serde_json::{Value, json};

    fn file(path: &str, status: &str, additions: u32, deletions: u32, binary: bool) -> ChangedFile {
        ChangedFile { path: path.into(), old_path: None, status: status.into(), additions, deletions, binary }
    }

    #[test]
    fn rows_keep_the_order_and_a_binary_file_has_no_counts() {
        let changes = Changes { files: vec![file("z.rs", "modified", 3, 1, false), file("a.png", "added", 0, 0, true), file("m.rs", "deleted", 0, 9, false)], ..Changes::default() };
        let list = ChangeList::from_changes(&changes);
        assert_eq!(list.unavailable, None);
        assert_eq!(list.rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["z.rs", "a.png", "m.rs"]);
        assert_eq!(list.rows.iter().map(|r| r.counts).collect::<Vec<_>>(), [Some((3, 1)), None, Some((0, 9))]);
        assert_eq!(list.rows.iter().map(|r| r.change).collect::<Vec<_>>(), [FileChange::Modified, FileChange::Added, FileChange::Deleted]);
    }

    #[test]
    fn unavailable_carries_its_reason_and_no_files_gives_no_rows() {
        let changes = Changes { unavailable: Some("This chat has no checkout".into()), ..Changes::default() };
        let list = ChangeList::from_changes(&changes);
        assert_eq!(list.unavailable.as_deref(), Some("This chat has no checkout"));
        assert!(list.rows.is_empty());
        assert!(ChangeList::from_changes(&Changes::default()).rows.is_empty());
    }

    #[test]
    fn it_reads_first_then_when_the_count_moves_and_retries_a_failure_on_news() {
        assert!(needs_read(None, 0, false, false));
        assert!(!needs_read(Some(2), 2, false, true));
        assert!(needs_read(Some(2), 3, false, true));
        assert!(!needs_read(Some(2), 2, true, false), "a draw alone does not retry a failed read");
        assert!(needs_read(Some(2), 2, true, true));
    }

    #[test]
    fn a_failed_read_keeps_the_last_good_list() {
        let good = Load::Ready(ChangeList::from_changes(&Changes { files: vec![file("a.rs", "modified", 1, 1, false)], ..Changes::default() }));
        assert!(matches!(settle(good, Err("down".into())), Load::Ready(list) if list.rows.len() == 1));
        assert!(matches!(settle(Load::Loading, Err("down".into())), Load::Failed(_)));
        assert!(matches!(settle(Load::Loading, Ok(Changes::default())), Load::Ready(_)));
    }

    fn call(id: &str, todos: serde_json::Value) -> serde_json::Value {
        json!({"id": id, "kind": "tool", "tool": {"name": "TodoWrite", "todos": todos}})
    }

    /// The feed's todo card and the rail read the same daemon field, never an agent's own input.
    #[test]
    fn steps_come_from_the_daemons_todos_and_a_missing_status_is_pending() {
        let tool = json!({"name": "TodoWrite", "input": {"todos": [{"content": "agent's own shape"}]}, "todos": [{"text": "Read", "status": "completed"}, {"text": "Write"}]});
        let steps = steps_of(tool["todos"].as_array().unwrap());
        assert_eq!(steps.iter().map(|s| (s.text.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("Read", "completed"), ("Write", "pending")]);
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

    #[test]
    fn an_agent_without_plans_says_so_and_the_others_wait_for_one() {
        assert_eq!(plan_empty_hint(&json!({"agent": "pi", "no_plan": true})), "pi doesn't publish a plan");
        assert_eq!(plan_empty_hint(&json!({"agent": "codex"})), "No plan yet");
        assert_eq!(plan_empty_hint(&Value::Null), "No plan yet", "before the conversation is read");
    }
}
