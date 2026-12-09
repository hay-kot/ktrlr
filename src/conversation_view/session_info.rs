//! What the conversation pane says about its session, in the quiet line under the composer (Hayden's composer
//! reference, t-8v2ss51p, which took over the side card's place, t-vxhjrryp): the repo or workspace, the machine, the
//! branch and its changes, the conversation's subagents and the working folder. Everything comes from the session
//! record, `diff.changes` and the conversation's own items.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::Value;

use super::{ChipMenu, ConversationView, ConversationViewEvent, ToolKind, first_line, is_live, plural, tool_kind};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::FileChange;
use crate::ui::{self, Icon, tokens};

const ICON: f32 = 13.0;
const BADGE: f32 = 14.0;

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

/// The conversation's subagent calls (claude's Task or Agent tool), newest first, and how many of them run. A
/// subagent's own nested calls are its records, not subagents of the conversation.
pub(super) fn lineage(items: &[Value]) -> (Vec<Subagent>, usize) {
    let calls: Vec<&Value> = items.iter().filter(|i| i["kind"] == "tool" && i["parent"].is_null() && tool_kind(&i["tool"]) == ToolKind::Agent).collect();
    let running = calls.iter().filter(|i| is_live(i)).count();
    let shown = calls
        .iter()
        .rev()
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

/// The subagents menu: one row per subagent with how it went; picking one shows its call in the feed.
pub(super) fn subagent_entries(items: &[Value]) -> Vec<ui::MenuEntry> {
    lineage(items)
        .0
        .into_iter()
        .map(|s| {
            let (icon, hint) = match (s.run, s.started_at, s.ended_at) {
                (Run::Running, ..) => (Icon::Clock, Some("Running".to_owned())),
                (Run::Failed, ..) => (Icon::Close, Some("Failed".to_owned())),
                (Run::Done, Some(start), Some(end)) => (Icon::Check, Some(super::duration_words(end.saturating_sub(start)))),
                (Run::Done, ..) => (Icon::Check, None),
            };
            let entry = ui::MenuEntry::item(s.id, s.title, Some(icon), false);
            match hint {
                Some(hint) => entry.hint(hint),
                None => entry,
            }
        })
        .collect()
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

    /// Scrolls the feed to a subagent's call and opens its run, so its records show.
    pub(super) fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        let found = daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| {
            c.and_then(|c| c.items.iter().position(|i| i["id"] == id).map(|ix| (ix, super::run_bounds(&c.items, ix), c.items.clone())))
        });
        let Some((ix, run, items)) = found else { return };
        let key = super::run_key(items[run.start]["id"].as_str().unwrap_or_default());
        self.open.insert(key);
        self.list.remeasure_items(run);
        self.list.scroll_to_reveal_item(ix);
        cx.notify();
    }

    /// The line under the composer: where the conversation runs on the left (its repo or workspace, its machine, the
    /// branch, the changes and the subagents, each only when there is one), its folder on the right, cut from the left
    /// so the folder's own name stays. The branch and the changes open the diff view, and the folder opens in the
    /// person's editor.
    pub(super) fn context_line(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let session = daemon::with_sessions(|d| d.items.get(&self.session).cloned()).unwrap_or_default();
        let machine = session["machine"].as_str().filter(|m| !m.is_empty()).unwrap_or(daemon::LOCAL_MACHINE).to_owned();
        let folder = session["path"].as_str().filter(|p| !p.is_empty()).map(str::to_owned);
        let shown_folder = folder.as_deref().map(|f| if machine == daemon::LOCAL_MACHINE { home_short(f, std::env::var_os("HOME").as_deref().and_then(|h| h.to_str())) } else { f.to_owned() });
        let changes = self.changes.clone().flatten().filter(|t| t.files > 0);
        let branch = self.changes.clone().flatten().and_then(|t| t.branch).or_else(|| session["branch"].as_str().filter(|b| !b.is_empty()).map(str::to_owned));
        let items = daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| c.items.clone())).unwrap_or_default();
        let (subagents, running) = lineage(&items);
        let opens_diff = |d: Stateful<Div>, tip: String| {
            d.cursor_pointer()
                .rounded(z(tokens::radius::SM))
                .hover(|s| s.text_color(c("foreground")))
                .tooltip(ui::tip(tip))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::OpenDiff)))
        };
        let left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(z(12.0))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(6.0))
                    .children(place(&session).map(|(name, full)| {
                        div()
                            .id("conversation-context-place")
                            .flex()
                            .flex_none()
                            .max_w(z(180.0))
                            .items_center()
                            .gap(z(6.0))
                            .tooltip(ui::tip(full))
                            .child(badge(&name))
                            .child(div().min_w_0().truncate().child(name))
                    }))
                    .child(div().flex_none().child("/"))
                    .child(div().flex().flex_none().items_center().gap(z(5.0)).child(ui::icon(Icon::Monitor, ICON, c("dim"))).child(if machine == daemon::LOCAL_MACHINE {
                        "Local".to_owned()
                    } else {
                        machine.clone()
                    })),
            )
            .when_some(branch, |d, b| {
                d.child(opens_diff(
                    div()
                        .id("conversation-context-branch")
                        .flex()
                        .flex_shrink_1()
                        .min_w(z(48.0))
                        .items_center()
                        .gap(z(5.0))
                        .child(ui::icon(Icon::GitBranch, ICON, c("dim")))
                        .child(div().min_w_0().truncate().child(b)),
                    "Open the diff view".to_owned(),
                ))
            })
            .when_some(changes, |d, t| {
                let counts = div()
                    .id("conversation-context-changes")
                    .flex()
                    .flex_none()
                    .gap(z(6.0))
                    .font_family(SharedString::from(crate::settings::get().font_family.clone()))
                    .child(div().text_color(c(FileChange::Added.token())).child(format!("+{}", t.added)))
                    .child(div().text_color(c(FileChange::Deleted.token())).child(format!("-{}", t.removed)));
                d.child(opens_diff(counts, format!("{} changed, against the branch's base: open the diff view", plural(t.files, "file", "files"))))
            })
            .when(!subagents.is_empty(), |d| {
                let label = if running > 0 { format!("{} \u{b7} {running} running", plural(subagents.len(), "subagent", "subagents")) } else { plural(subagents.len(), "subagent", "subagents") };
                d.child(self.chip(ChipMenu::Subagents, label, "The conversation's subagents: pick one to show it".to_owned(), false, true, cx))
            });
        div().id("conversation-context").flex().items_center().gap(z(12.0)).px(z(6.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(left).when_some(
            folder.zip(shown_folder),
            |d, (folder, shown)| {
                d.child(
                    div()
                        .id("conversation-context-folder")
                        .group("conversation-context-folder")
                        .flex()
                        .flex_shrink_1()
                        .min_w(z(60.0))
                        .max_w(relative(0.3))
                        .items_center()
                        .gap(z(5.0))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c("foreground")))
                        .tooltip(ui::tip(format!("{folder}\nOpen in your editor (settings.json editor)")))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ConversationViewEvent::EditCheckout)))
                        .child(ui::hover_only(div().flex_none().child(ui::icon(Icon::ExternalLink, ICON, c("dim"))), "conversation-context-folder"))
                        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_start().child(shown)),
                )
            },
        )
    }
}

/// A folder under `home` as `~/...`. Only for this machine's sessions: another machine's home is not this one's.
fn home_short(folder: &str, home: Option<&str>) -> String {
    let canonical = |p: &str| p.strip_prefix("/private").filter(|_| cfg!(target_os = "macos")).unwrap_or(p).trim_end_matches('/').to_owned();
    let Some(home) = home.map(canonical).filter(|h| !h.is_empty()) else { return folder.to_owned() };
    match canonical(folder).strip_prefix(&home) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => folder.to_owned(),
    }
}

/// The conversation's repo or workspace: its name and the full name for the tooltip. A session in a plain folder shows
/// the folder's name.
fn place(session: &Value) -> Option<(String, String)> {
    if let Some(repo) = session["repo"].as_str().filter(|r| !r.is_empty()) {
        return Some((repo.rsplit('/').next().unwrap_or(repo).to_owned(), repo.to_owned()));
    }
    if let Some(id) = session["workspace"].as_str().filter(|w| !w.is_empty()) {
        let name = daemon::with_workspaces(|w| w.items.get(id).and_then(|w| w["name"].as_str().map(str::to_owned))).unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned());
        return Some((name.clone(), name));
    }
    let path = session["path"].as_str().filter(|p| !p.is_empty())?;
    Some((path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_owned(), path.to_owned()))
}

/// A small neutral square with the name's first letter. Groups take no colour (Hayden, t-qerkojzh).
fn badge(name: &str) -> Div {
    let letter = name.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
    div()
        .flex_none()
        .size(z(BADGE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(z(tokens::radius::SM))
        .bg(c("group_tile"))
        .text_color(c("group_tile_foreground"))
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::BOLD)
        .child(letter)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Changes, Run, change_totals, lineage, subagent_entries};
    use crate::ui::MenuEntry;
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
        assert_eq!(
            shown.iter().map(|s| (s.id.as_str(), s.title.as_str(), s.run)).collect::<Vec<_>>(),
            vec![("c", "Explore", Run::Running), ("b", "Share link tests", Run::Failed), ("a", "Find the limiter", Run::Done)]
        );
    }

    #[test]
    fn the_subagents_menu_says_how_each_went_and_picks_by_call_id() {
        let items = vec![agent("a", "Find the limiter", "completed", None), agent("b", "Share link tests", "failed", None), agent("c", "", "running", None)];
        let rows: Vec<(String, String, Option<String>)> = subagent_entries(&items)
            .into_iter()
            .map(|e| match e {
                MenuEntry::Item { id, label, hint, .. } => (id.to_string(), label.to_string(), hint.map(|h| h.to_string())),
                other => panic!("only items: {other:?}"),
            })
            .collect();
        let hint = |h: &str| Some(h.to_owned());
        assert_eq!(rows, vec![("c".into(), "Explore".into(), hint("Running")), ("b".into(), "Share link tests".into(), hint("Failed")), ("a".into(), "Find the limiter".into(), hint("3s"))]);
        assert!(subagent_entries(&[]).is_empty(), "no subagents, no rows: the chip does not show");
    }

    #[test]
    fn a_folder_under_home_shows_from_the_tilde() {
        assert_eq!(super::home_short("/Users/demo/code/api", Some("/Users/demo")), "~/code/api");
        assert_eq!(super::home_short("/Users/demo", Some("/Users/demo/")), "~");
        assert_eq!(super::home_short("/Users/demonstration/x", Some("/Users/demo")), "/Users/demonstration/x", "a longer name is not under home");
        assert_eq!(super::home_short("/srv/x", None), "/srv/x");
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
