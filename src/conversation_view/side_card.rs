//! The conversation pane's side card (T3 Code's right-hand card, t-zftkep7d): where the session runs, its checkout in
//! the person's editor, its branch and changes, and the conversation's subagents. Everything comes from the session
//! record, `diff.changes` and the conversation's own items.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::{ConversationView, ConversationViewEvent, ToolKind, first_line, is_live, plural, tool_kind};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::{AgentStatus, FileChange};
use crate::ui::side_width::{Side, Size, Spec};
use crate::ui::{self, Icon, sidebar_icons, tokens};

pub(super) const CARD: Spec = Spec { key: "conversation.card", side: Side::Right, default: Size::Px(260.0), min: 220.0, max_share: 0.4 };

/// The card lists this many subagents, newest first; the header still counts every running one.
const MAX_SUBAGENTS: usize = 8;
const ROW: f32 = tokens::size::MENU_ROW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Run {
    Running,
    Done,
    Failed,
}

/// One subagent call of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subagent {
    pub id: String,
    pub title: String,
    pub run: Run,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
}

/// The conversation's subagent calls (claude's Task or Agent tool), newest first, at most `MAX_SUBAGENTS`, and how
/// many of all of them run. A subagent's own nested calls are its records, not subagents of the conversation.
pub(super) fn lineage(items: &[Value]) -> (Vec<Subagent>, usize) {
    let calls: Vec<&Value> = items
        .iter()
        .filter(|i| i["kind"] == "tool" && i["parent"].is_null() && tool_kind(i["tool"]["name"].as_str().unwrap_or_default()) == ToolKind::Agent)
        .collect();
    let running = calls.iter().filter(|i| is_live(i)).count();
    let shown = calls
        .iter()
        .rev()
        .take(MAX_SUBAGENTS)
        .map(|i| {
            let input = &i["tool"]["input"];
            let title = [input["description"].as_str(), input["subagent_type"].as_str()].into_iter().flatten().map(first_line).find(|t| !t.trim().is_empty()).unwrap_or("Subagent");
            let run = if is_live(i) {
                Run::Running
            } else if i["tool"]["status"] == "failed" {
                Run::Failed
            } else {
                Run::Done
            };
            Subagent { id: i["id"].as_str().unwrap_or_default().to_owned(), title: title.trim().to_owned(), run, started_at: i["started_at"].as_u64(), ended_at: i["ended_at"].as_u64() }
        })
        .collect();
    (shown, running)
}

/// The changed lines and files of a `diff.changes` answer; None when it has no files to count (a chat, a folder that
/// is no repository).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Changes {
    pub added: u64,
    pub removed: u64,
    pub files: usize,
    /// The checked-out branch as git reads it now; None for a detached HEAD.
    pub branch: Option<String>,
}

pub(super) fn change_totals(answer: &Value) -> Option<Changes> {
    let files = answer["files"].as_array()?;
    if answer["unavailable"].is_string() {
        return None;
    }
    let branch = answer["branch"].as_str().filter(|b| !b.is_empty()).map(str::to_owned);
    let (added, removed) = files.iter().fold((0, 0), |(a, r), f| (a + f["additions"].as_u64().unwrap_or(0), r + f["deletions"].as_u64().unwrap_or(0)));
    Some(Changes { added, removed, files: files.len(), branch })
}

impl ConversationView {
    /// Reads the session's changes when the daemon says its diff moved, and again after a read that failed (the first
    /// one can run before the app has reached its daemon). One read at a time.
    pub(super) fn read_changes(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.session.is_empty() || self.changes_reading || !daemon::read_again(&mut self.changes_seen, daemon::diff_changes(&self.session), self.changes.is_none()) {
            return;
        }
        self.changes_reading = true;
        let params = serde_json::json!({ "session": self.session });
        cx.spawn(async move |this, cx| {
            let reply = cx.background_executor().spawn(async move { daemon::call("diff.changes", params) }).await;
            let _ = this.update(cx, |this, cx| {
                this.changes_reading = false;
                let totals = reply.ok().map(|answer| change_totals(&answer));
                if this.changes != totals {
                    this.changes = totals;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_card(&mut self, cx: &mut Context<Self>) {
        self.side.toggle();
        cx.notify();
    }

    /// Scrolls the feed to a subagent's call and opens its run, so its records show.
    fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        let found = daemon::with_conversation(&self.session, |c| c.and_then(|c| c.items.iter().position(|i| i["id"] == id).map(|ix| (ix, super::run_bounds(&c.items, ix), c.items.clone()))));
        let Some((ix, run, items)) = found else { return };
        let key = super::run_key(items[run.start]["id"].as_str().unwrap_or_default());
        self.open.insert(key);
        self.list.remeasure_items(run);
        self.list.scroll_to_reveal_item(ix);
        cx.notify();
    }

    pub(super) fn side_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = daemon::with_sessions(|d| d.items.get(&self.session).cloned()).unwrap_or_default();
        let machine = session["machine"].as_str().unwrap_or(daemon::LOCAL_MACHINE).to_owned();
        let has_folder = session["path"].as_str().is_some_and(|p| !p.is_empty());
        let changes = self.changes.clone().flatten();
        let branch = changes.as_ref().and_then(|c| c.branch.clone()).or_else(|| session["branch"].as_str().filter(|b| !b.is_empty()).map(str::to_owned));
        let items = daemon::with_conversation(&self.session, |c| c.map(|c| c.items.clone())).unwrap_or_default();
        let (subagents, running) = lineage(&items);

        let place = section()
            .child(row("conversation-card-machine", Icon::Terminal, crate::new_session::machine_label(&machine).to_owned(), None))
            .when(has_folder, |d| {
                d.child(
                    row("conversation-card-editor", Icon::ExternalLink, "Open in editor".to_owned(), None)
                        .cursor_pointer()
                        .hover(|s| s.bg(c("hover")))
                        .tooltip(ui::tip("Open the checkout in your editor (settings.json editor)"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::EditCheckout))),
                )
            });
        let code = (branch.is_some() || changes.is_some()).then(|| {
            section()
                .when_some(branch, |d, b| d.child(row("conversation-card-branch", Icon::GitBranch, b, None)))
                .when_some(changes.clone(), |d, t| {
                    let counts = div()
                        .flex()
                        .flex_none()
                        .gap(z(6.0))
                        .font_family(SharedString::from(crate::settings::get().font_family.clone()))
                        .text_size(z(tokens::text::DETAIL))
                        .child(div().text_color(c(FileChange::Added.token())).child(format!("+{}", t.added)))
                        .child(div().text_color(c(FileChange::Deleted.token())).child(format!("-{}", t.removed)));
                    d.child(
                        row("conversation-card-changes", Icon::Document, "Changes".to_owned(), Some(counts.into_any_element()))
                            .cursor_pointer()
                            .hover(|s| s.bg(c("hover")))
                            .tooltip(ui::tip(format!("{} changed, against the branch's base: open the diff view", plural(t.files, "file", "files"))))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::OpenDiff))),
                    )
                })
        });
        let heading = if running > 0 { format!("Subagents \u{b7} {running} running") } else { "Subagents".to_owned() };
        let lineage_rows: Vec<AnyElement> = subagents.iter().map(|s| self.subagent_row(s, cx)).collect();
        let lineage = div()
            .flex()
            .flex_col()
            .px(z(6.0))
            .py(z(6.0))
            .child(div().px(z(8.0)).pb(z(4.0)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(heading))
            .when(lineage_rows.is_empty(), |d| d.child(div().px(z(8.0)).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child("No subagents in this conversation")))
            .children(lineage_rows);

        self.side
            .panel("conversation-card-edge", |v: &mut ConversationView| &mut v.side, cx)
            .h_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .child(place)
            .children(code)
            .child(lineage)
            .into_any_element()
    }

    fn subagent_row(&self, s: &Subagent, cx: &mut Context<Self>) -> AnyElement {
        let mark = match s.run {
            Run::Running => ui::status_mark(AgentStatus::Working, sidebar_icons::ROW_ICON).into_any_element(),
            Run::Failed => ui::icon(Icon::Close, sidebar_icons::ROW_ICON, ui::danger()).into_any_element(),
            Run::Done => ui::icon(Icon::Check, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
        };
        let time: Option<AnyElement> = match (s.run, s.started_at, s.ended_at) {
            (Run::Running, Some(start), _) => Some(super::turn_clock(SharedString::from(format!("conversation-card-clock-{}", s.id)), start).into_any_element()),
            (_, Some(start), Some(end)) => Some(div().child(super::duration_words(end.saturating_sub(start))).into_any_element()),
            _ => None,
        };
        let id = s.id.clone();
        div()
            .id(SharedString::from(format!("conversation-card-subagent-{}", s.id)))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(ROW))
            .px(z(8.0))
            .rounded(z(tokens::radius::CONTROL))
            .cursor_pointer()
            .hover(|d| d.bg(c("hover")))
            .text_size(z(tokens::text::BODY))
            .child(div().flex_none().child(mark))
            .child(div().flex_1().min_w_0().truncate().text_color(c("foreground")).child(s.title.clone()))
            .when_some(time, |d, t| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(t)))
            .tooltip(ui::tip("Show it in the conversation"))
            .on_click(cx.listener(move |this, _, _, cx| this.reveal(&id, cx)))
            .into_any_element()
    }
}

fn section() -> Div {
    div().flex().flex_col().px(z(6.0)).py(z(6.0)).border_b_1().border_color(c("border"))
}

/// A card row: an icon, its words and, at the right, `trailing`.
fn row(id: &'static str, icon: Icon, words: String, trailing: Option<AnyElement>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(z(8.0))
        .h(z(ROW))
        .px(z(8.0))
        .rounded(z(tokens::radius::CONTROL))
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .child(ui::icon(icon, sidebar_icons::ROW_ICON, c("dim")))
        .child(div().flex_1().min_w_0().truncate().child(words))
        .children(trailing)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Changes, Run, change_totals, lineage};
    use serde_json::{Value, json};

    fn agent(id: &str, description: &str, status: &str, parent: Option<&str>) -> Value {
        json!({"id": id, "kind": "tool", "parent": parent, "started_at": 1_000, "ended_at": if status == "running" { Value::Null } else { json!(4_000) },
               "tool": {"name": "Task", "status": status, "input": {"description": description, "subagent_type": "Explore"}}})
    }

    #[test]
    fn lineage_lists_the_conversations_subagents_newest_first_and_counts_the_running_ones() {
        let items = vec![
            agent("a", "Find the limiter", "completed", None),
            json!({"id": "t", "kind": "tool", "tool": {"name": "Bash", "status": "completed", "input": {}}}),
            agent("b", "Share link tests", "failed", None),
            agent("c", "", "running", None),
            agent("n", "nested", "running", Some("c")),
        ];
        let (shown, running) = lineage(&items);
        assert_eq!(running, 1, "a subagent's own call is not the conversation's");
        assert_eq!(shown.iter().map(|s| (s.id.as_str(), s.title.as_str(), s.run)).collect::<Vec<_>>(), vec![("c", "Explore", Run::Running), ("b", "Share link tests", Run::Failed), ("a", "Find the limiter", Run::Done)]);
    }

    #[test]
    fn changes_add_up_and_an_unavailable_read_has_none() {
        let answer = json!({"files": [{"path": "a", "additions": 3, "deletions": 1}, {"path": "b", "additions": 2, "deletions": 0}]});
        assert_eq!(change_totals(&answer), Some(Changes { added: 5, removed: 1, files: 2, branch: None }));
        assert_eq!(change_totals(&json!({"files": [], "branch": "feat/x"})).and_then(|c| c.branch).as_deref(), Some("feat/x"));
        assert_eq!(change_totals(&json!({"files": [], "unavailable": "a chat has no checkout"})), None);
        assert_eq!(change_totals(&json!({})), None);
    }
}
