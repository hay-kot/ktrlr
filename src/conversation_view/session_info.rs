//! What the conversation pane says about its session, in the quiet line under the composer (Hayden's composer
//! reference, t-8v2ss51p, which took over the side card's place, t-vxhjrryp): the repo or workspace, the machine and
//! the conversation's subagents. The branch, its changes and the checkout folder are the status bar's (t-ab80b7bk).

use gpui::*;
use serde_json::Value;

use super::{ChipMenu, ConversationView, ToolKind, first_line, is_live, plural, tool_kind};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

const ICON: f32 = 13.0;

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

/// The subagents menu: one row per subagent with how it went; picking one shows its call in the feed.
pub(super) fn subagent_entries(items: &[Value]) -> Vec<ui::MenuEntry> {
    lineage(items)
        .0
        .into_iter()
        .map(|s| {
            let (icon, hint) = how_it_went(&s);
            let entry = ui::MenuEntry::item(s.id, s.title, Some(icon), false);
            match hint {
                Some(hint) => entry.hint(hint),
                None => entry,
            }
        })
        .collect()
}

/// A subagent's mark and a word on how it went, the same in the menu and the rail.
pub(super) fn how_it_went(s: &Subagent) -> (Icon, Option<String>) {
    match (s.run, s.started_at, s.ended_at) {
        (Run::Running, ..) => (Icon::Clock, Some("Running".to_owned())),
        (Run::Failed, ..) => (Icon::Close, Some("Failed".to_owned())),
        (Run::Done, Some(start), Some(end)) => (Icon::Check, Some(super::duration_words(end.saturating_sub(start)))),
        (Run::Done, ..) => (Icon::Check, None),
    }
}

impl ConversationView {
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

    /// The line under the composer: where the conversation runs (its repo or workspace, its machine) and its subagents.
    /// The branch, the changes and the checkout folder are the status bar's (Hayden, t-ab80b7bk).
    pub(super) fn context_line(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let session = daemon::with_sessions(|d| d.items.get(&self.session).cloned()).unwrap_or_default();
        let facts = context_facts(&session);
        let items = daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| c.items.clone())).unwrap_or_default();
        let (subagents, running) = lineage(&items);
        let chip = (!subagents.is_empty()).then(|| {
            let label = if running > 0 { format!("{} \u{b7} {running} running", plural(subagents.len(), "subagent", "subagents")) } else { plural(subagents.len(), "subagent", "subagents") };
            self.chip(ChipMenu::Subagents, label, "The conversation's subagents: pick one to show it".to_owned(), false, true, cx).into_any_element()
        });
        context_row(facts, chip)
    }
}

/// The context line's layout. Its parts wrap onto a second row in a narrow pane instead of running into each other,
/// and a long repo name is cut, never the machine.
pub(super) fn context_row(facts: ContextFacts, subagents: Option<AnyElement>) -> Stateful<Div> {
    div()
        .id("conversation-context")
        .debug_selector(|| "conversation-context".into())
        .flex()
        .flex_wrap()
        .min_w_0()
        .items_center()
        .gap_x(z(12.0))
        .gap_y(z(4.0))
        .px(z(6.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(
            div()
                .flex()
                .min_w_0()
                .max_w_full()
                .items_center()
                .gap(z(6.0))
                .children(facts.place.map(|(name, full)| {
                    div().id("conversation-context-place").debug_selector(|| "conversation-context-place".into()).min_w_0().max_w(z(180.0)).truncate().tooltip(ui::tip(full)).child(name)
                }))
                .child(div().flex_none().child("/"))
                .child(
                    div()
                        .id("conversation-context-machine")
                        .debug_selector(|| "conversation-context-machine".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(z(5.0))
                        .child(ui::icon(Icon::Monitor, ICON, c("dim")))
                        .child(facts.machine),
                ),
        )
        .children(subagents.map(|chip| div().id("conversation-context-subagents").debug_selector(|| "conversation-context-subagents".into()).flex_none().child(chip)))
}

/// What the line under the composer says about the session: its repo or workspace (name and full name) and its machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ContextFacts {
    pub place: Option<(String, String)>,
    pub machine: String,
}

pub(super) fn context_facts(session: &Value) -> ContextFacts {
    let machine = session["machine"].as_str().filter(|m| !m.is_empty() && *m != daemon::LOCAL_MACHINE).map_or_else(|| "Local".to_owned(), str::to_owned);
    ContextFacts { place: place(session), machine }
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

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{ContextFacts, Run, context_facts, lineage, subagent_entries};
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

    /// t-ab80b7bk: the branch, the changes and the checkout folder are the status bar's; the line keeps the place and
    /// the machine, with no letter badge.
    #[test]
    fn the_context_line_names_the_place_and_machine_only() {
        let session = json!({"repo": "demo/api", "machine": "box", "branch": "feat/x", "path": "/home/demo/code/api"});
        assert_eq!(context_facts(&session), ContextFacts { place: Some(("api".to_owned(), "demo/api".to_owned())), machine: "box".to_owned() });
        let local = json!({"path": "/Users/demo/notes/", "machine": "local"});
        assert_eq!(context_facts(&local), ContextFacts { place: Some(("notes".to_owned(), "/Users/demo/notes/".to_owned())), machine: "Local".to_owned() });
        assert_eq!(context_facts(&json!({})), ContextFacts { place: None, machine: "Local".to_owned() });
    }

    struct Narrow;

    impl gpui::Render for Narrow {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, px};
            let facts = ContextFacts { place: Some(("a-repository-with-a-very-long-name".to_owned(), "demo/a-repository-with-a-very-long-name".to_owned())), machine: "build-box-east".to_owned() };
            let chip = div().debug_selector(|| "subagents-chip".into()).w(px(150.0)).h(px(20.0)).into_any_element();
            div().w(px(300.0)).child(super::context_row(facts, Some(chip)))
        }
    }

    /// t-ab80b7bk: at about 310 pt the line ran into itself. At 300 its parts wrap and none of them overlap or spill.
    #[gpui::test]
    fn a_narrow_context_line_wraps_without_overlapping(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, _| Narrow);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx.debug_bounds("conversation-context").expect("the line drawn");
        let parts: Vec<_> =
            ["conversation-context-place", "conversation-context-machine", "conversation-context-subagents"].iter().map(|id| (*id, cx.debug_bounds(id).expect("each part drawn"))).collect();
        for (id, b) in &parts {
            assert!(b.left() >= row.left() && b.right() <= row.right() + gpui::px(0.5), "{id} stays inside the 300 pt line: {b:?} in {row:?}");
        }
        for (i, (a, ab)) in parts.iter().enumerate() {
            for (b, bb) in &parts[i + 1..] {
                assert!(!ab.intersects(bb), "{a} and {b} overlap: {ab:?} {bb:?}");
            }
        }
        let (machine, chip) = (parts[1].1, parts[2].1);
        assert!(chip.top() >= machine.bottom(), "the subagents chip wraps under the place and machine");
    }
}
