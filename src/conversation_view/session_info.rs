//! What the conversation pane says about its session, in the quiet line under the composer (Hayden's composer
//! reference, t-8v2ss51p, which took over the side card's place, t-vxhjrryp): the repo or workspace, the machine and
//! the conversation's subagents. The branch, its changes and the checkout folder are the status bar's (t-ab80b7bk).

use gpui::*;
use serde_json::Value;

use super::{ChipLook, ChipMenu, ConversationView, ToolKind, first_line, is_live, plural, tool_kind};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::RunStatus;
use crate::ui::{self, Icon, tokens};

const ICON: f32 = 13.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Run {
    Running,
    Done,
    Failed,
    /// It still ran when the agent's process ended, so nothing will finish it: the conversation is stopped, or the daemon
    /// read the call again from a transcript that never says how it ended (`lost`).
    Stopped,
}

impl Run {
    fn status(self) -> RunStatus {
        match self {
            Run::Running => RunStatus::Running,
            Run::Done => RunStatus::Succeeded,
            Run::Failed => RunStatus::Failed,
            Run::Stopped => RunStatus::Cancelled,
        }
    }
}

/// One subagent call of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subagent {
    pub id: String,
    pub title: String,
    /// Its kind (`Explore`, `general-purpose`), when the call names one.
    pub kind: Option<String>,
    /// What it did last: its newest tool call, in the words a tool card's title uses.
    pub newest: Option<String>,
    pub run: Run,
    /// The tokens it used so far, as the agent reports them.
    pub tokens: Option<u64>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    /// It ended inside the current turn window (`Window`), so the list still shows it.
    pub recent: bool,
}

/// Where the conversation's current turn window starts: the person's last message or `/clear`. A subagent or shell
/// that ended before it leaves the chip and its list (Hayden, t-uwym99oc: a chat read "24 subagents" with none
/// running); a running one stays whatever its age.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    at: usize,
    since: Option<u64>,
}

pub(super) fn window(items: &[Value]) -> Window {
    let opens = |i: &Value| (i["kind"] == "user" && i["parent"].is_null()) || (i["kind"] == "event" && i["event"]["kind"] == "cleared");
    items.iter().rposition(opens).map_or_else(Window::default, |at| Window { at, since: items[at]["started_at"].as_u64() })
}

impl Window {
    /// Whether something at `position` in the items that ended at `ended_at` belongs to the window: it sits after its
    /// start, or (a background one started in an earlier turn) it ended after the person last wrote. Items read back
    /// from the agent's history carry no times, so there only the position counts.
    pub(super) fn holds(self, position: usize, ended_at: Option<u64>) -> bool {
        position >= self.at || ended_at.zip(self.since).is_some_and(|(end, since)| end >= since)
    }
}

/// How many listed runs run, and how many of the window's ended ones failed or finished otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Tally {
    pub running: usize,
    pub failed: usize,
    pub ended: usize,
}

/// What a chip of running things says: "2 subagents running" while any runs, red "1 failed" after a failure in the
/// window, quiet "3 subagents done" for the window's others, and nothing (no chip) when the window has none. The
/// subagents and shells chips share it so the two behave alike.
pub(super) fn tally_face(tally: Tally, one: &str, many: &str, done: &str) -> Option<(String, Option<RunStatus>)> {
    if tally.running > 0 {
        Some((format!("{} running", plural(tally.running, one, many)), Some(RunStatus::Running)))
    } else if tally.failed > 0 {
        Some((format!("{} failed", plural(tally.failed, one, many)), Some(RunStatus::Failed)))
    } else if tally.ended > 0 {
        Some((format!("{} {done}", plural(tally.ended, one, many)), None))
    } else {
        None
    }
}

/// The conversation's subagent calls (claude's Task or Agent tool), newest first. A subagent's own nested calls are its
/// records, not subagents of the conversation. A background subagent outlives the turn that started it, so the list
/// spans every turn. `stopped`: the agent's process ended, and a call it left running is stopped, not running.
pub(super) fn lineage(items: &[Value], stopped: bool) -> Vec<Subagent> {
    let window = window(items);
    let calls = items.iter().enumerate().filter(|(_, i)| i["kind"] == "tool" && i["parent"].is_null() && tool_kind(&i["tool"]) == ToolKind::Agent);
    calls
        .rev()
        .map(|(position, i)| {
            let id = i["id"].as_str().unwrap_or_default();
            let input = &i["tool"]["input"];
            let kind = input["subagent_type"].as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned);
            let title = input["description"].as_str().map(first_line).map(str::trim).filter(|t| !t.is_empty()).or(kind.as_deref()).unwrap_or("Subagent");
            let run = match (is_live(i), stopped) {
                (true, false) => Run::Running,
                (true, true) => Run::Stopped,
                _ if i["tool"]["status"] == "lost" => Run::Stopped,
                _ if i["tool"]["status"] == "failed" => Run::Failed,
                _ => Run::Done,
            };
            let newest = items.iter().rev().find(|c| c["parent"] == id && c["kind"] == "tool").map(|c| super::tool_header(&c["tool"]).1.split_whitespace().collect::<Vec<_>>().join(" "));
            let ended_at = i["ended_at"].as_u64();
            let recent = window.holds(position, ended_at);
            Subagent { id: id.to_owned(), title: title.to_owned(), kind, newest, run, tokens: i["tool"]["tokens"].as_u64(), started_at: i["started_at"].as_u64(), ended_at, recent }
        })
        .collect()
}

/// The subagents the chip and its list show: every running one, then the ones that ended in the current window.
pub(super) fn shown(subagents: Vec<Subagent>) -> Vec<Subagent> {
    let (running, ended): (Vec<_>, Vec<_>) = subagents.into_iter().partition(|s| s.run == Run::Running);
    running.into_iter().chain(ended.into_iter().filter(|s| s.recent)).collect()
}

/// What the subagents chip says and how it looks, for the list `shown` gives (`tally_face`); None hides it.
pub(super) fn chip_face(subagents: &[Subagent]) -> Option<(String, Option<RunStatus>)> {
    let running = subagents.iter().filter(|s| s.run == Run::Running).count();
    let failed = subagents.iter().filter(|s| s.run == Run::Failed).count();
    tally_face(Tally { running, failed, ended: subagents.len() - running - failed }, "subagent", "subagents", "done")
}

/// The subagents popover: per subagent its mark, title, kind and time (a running one's clock counts on its own), with its
/// newest tool and its tokens under it; picking one shows its call in the feed.
pub(super) fn subagent_entries(subagents: Vec<Subagent>) -> Vec<ui::MenuEntry> {
    let split = subagents.iter().position(|s| s.run != Run::Running).filter(|at| *at > 0);
    let mut rows: Vec<ui::MenuEntry> = subagents
        .into_iter()
        .map(|s| {
            let mut entry = ui::MenuEntry::item(s.id.clone(), s.title.clone(), None, false).run(s.run.status());
            if let Some(kind) = s.kind.clone() {
                entry = entry.tag(kind);
            }
            entry = match (s.run, s.started_at) {
                (Run::Running, Some(start)) => entry.since(start),
                _ => match how_long(&s) {
                    Some(time) => entry.hint(time),
                    None => entry,
                },
            };
            let detail = [s.newest.clone(), s.tokens.map(token_words)].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
            if detail.is_empty() { entry } else { entry.detail(detail) }
        })
        .collect();
    if let Some(at) = split {
        rows.insert(at, ui::MenuEntry::Label("Finished".into()));
        rows.insert(0, ui::MenuEntry::Label("Running".into()));
    }
    rows
}

/// A finished subagent's duration, or why there is none.
fn how_long(s: &Subagent) -> Option<String> {
    match (s.run, s.started_at, s.ended_at) {
        (Run::Stopped, ..) => Some("Stopped".to_owned()),
        (Run::Done | Run::Failed, Some(start), Some(end)) => Some(super::duration_words(end.saturating_sub(start))),
        _ => None,
    }
}

/// "950 tokens", "17.8k tokens", "1.2M tokens".
fn token_words(tokens: u64) -> String {
    match tokens {
        0..1_000 => format!("{tokens} tokens"),
        1_000..1_000_000 => format!("{:.1}k tokens", tokens as f64 / 1_000.0).replace(".0k", "k"),
        _ => format!("{:.1}M tokens", tokens as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

/// Whether the agent's process ended, as `conversation.show` says.
pub(super) fn stopped(view: &Value) -> bool {
    view["status"] == "stopped"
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
        let (items, view) = daemon::with_conversation(&self.session, self.terminal.as_deref(), |c| c.map(|c| (c.items.clone(), c.view.clone()))).unwrap_or_default();
        let subagents = shown(lineage(&items, stopped(&view)));
        let chip = chip_face(&subagents).map(|(label, status)| {
            let look = status.map_or(ChipLook::Quiet, ChipLook::Status);
            self.chip(ChipMenu::Subagents, label, "The conversation's subagents: pick one to show it".to_owned(), look, true, cx).into_any_element()
        });
        context_row(facts, chip, self.shells_chip(cx))
    }
}

/// The context line's layout. Its parts wrap onto a second row in a narrow pane instead of running into each other,
/// and a long repo name is cut, never the machine.
pub(super) fn context_row(facts: ContextFacts, subagents: Option<AnyElement>, shells: Option<AnyElement>) -> Stateful<Div> {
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
        .children(shells.map(|chip| div().id("conversation-context-shells").debug_selector(|| "conversation-context-shells".into()).flex_none().child(chip)))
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
    use super::{ContextFacts, Run, chip_face, context_facts, lineage, shown, subagent_entries};
    use crate::status::RunStatus;
    use crate::ui::MenuEntry;
    use serde_json::{Value, json};

    fn agent(id: &str, description: &str, status: &str, parent: Option<&str>) -> Value {
        json!({"id": id, "kind": "tool", "parent": parent, "started_at": 1_000, "ended_at": if status == "running" { Value::Null } else { json!(4_000) },
               "tool": {"name": "Task", "status": status, "input": {"description": description, "subagent_type": "Explore"}}})
    }

    fn said(id: &str) -> Value {
        json!({"id": id, "kind": "user", "text": "go on"})
    }

    #[test]
    fn lineage_lists_the_conversations_subagents_newest_first_with_what_each_did_last() {
        let items = vec![
            agent("a", "Find the limiter", "done", None),
            json!({"id": "t", "kind": "tool", "tool": {"name": "Bash", "status": "done", "input": {}}}),
            agent("b", "Share link tests", "failed", None),
            agent("c", "", "running", None),
            json!({"id": "g", "kind": "tool", "parent": "c", "tool": {"name": "Grep", "status": "done", "input": {"pattern": "rateLimit", "path": "src/"}}}),
            agent("n", "nested", "running", Some("c")),
        ];
        let shown = lineage(&items, false);
        assert_eq!(
            shown.iter().map(|s| (s.id.as_str(), s.title.as_str(), s.kind.as_deref(), s.run)).collect::<Vec<_>>(),
            vec![("c", "Explore", Some("Explore"), Run::Running), ("b", "Share link tests", Some("Explore"), Run::Failed), ("a", "Find the limiter", Some("Explore"), Run::Done)],
            "a subagent's own calls are not the conversation's"
        );
        assert_eq!(shown[0].newest.as_deref(), Some("Subagent nested"), "its newest call, in a tool card's words");
        assert_eq!(shown[2].newest, None);
        assert_eq!(lineage(&items, true)[0].run, Run::Stopped, "the process ended: nothing will finish it");
    }

    /// t-hzkephj5, Hayden's option D: live while any runs, in any turn; red after a failure in the window. t-uwym99oc:
    /// ended ones count only in the turn window, so the chip goes once the person writes again.
    #[test]
    fn the_chip_counts_running_subagents_across_turns_and_ended_ones_only_in_the_turn_window() {
        let face = |items: &[Value]| chip_face(&shown(lineage(items, false)));
        let background = vec![agent("bg", "Watch the deploy", "running", None), said("u2"), json!({"id": "r", "kind": "assistant", "text": "Done."})];
        assert_eq!(face(&background), Some(("1 subagent running".to_owned(), Some(RunStatus::Running))), "a turn later");

        let failed = vec![said("u1"), agent("a", "Find", "done", None), agent("b", "Test", "failed", None)];
        assert_eq!(face(&failed), Some(("1 subagent failed".to_owned(), Some(RunStatus::Failed))));
        let done = vec![said("u1"), agent("a", "Find", "done", None), agent("c", "Read", "done", None)];
        assert_eq!(face(&done), Some(("2 subagents done".to_owned(), None)));

        let next = [failed.clone(), vec![said("u2")]].concat();
        assert_eq!(face(&next), None, "the person wrote again: nothing runs, so no chip (24 subagents read before)");
        assert!(shown(lineage(&next, false)).is_empty());
    }

    /// The window after a daemon restart (items read back with no times: only their place counts), after /clear, and
    /// for a background subagent that ended after the person wrote.
    #[test]
    fn the_turn_window_holds_by_place_or_by_an_end_after_the_last_message() {
        let mut late = agent("late", "Watch", "done", None);
        late["ended_at"] = json!(9_000);
        let mut u2 = said("u2");
        u2["started_at"] = json!(5_000);
        let items = vec![agent("old", "Find", "done", None), late, u2];
        assert_eq!(shown(lineage(&items, false)).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["late"]);

        let replayed: Vec<Value> = [agent("a", "Find", "done", None), said("u2"), agent("b", "Read", "lost", None)]
            .into_iter()
            .map(|mut i| {
                i.as_object_mut().unwrap().retain(|k, _| k != "started_at" && k != "ended_at");
                i
            })
            .collect();
        let after_restart = shown(lineage(&replayed, false));
        assert_eq!(after_restart.iter().map(|s| (s.id.as_str(), s.run)).collect::<Vec<_>>(), [("b", Run::Stopped)], "lost in this turn: listed as stopped, not running");
        assert_eq!(chip_face(&after_restart), Some(("1 subagent done".to_owned(), None)));

        let cleared = vec![agent("a", "Find", "done", None), json!({"id": "c", "kind": "event", "event": {"kind": "cleared"}})];
        assert_eq!(chip_face(&shown(lineage(&cleared, false))), None, "/clear opens a new window");
    }

    #[test]
    fn the_popover_rows_carry_the_mark_kind_time_and_newest_tool_and_pick_by_call_id() {
        let items = vec![
            agent("a", "Find the limiter", "done", None),
            agent("b", "Share link tests", "failed", None),
            agent("c", "", "running", None),
            json!({"id": "x", "kind": "tool", "parent": "c", "tool": {"name": "Bash", "status": "running", "input": {"command": "bun test login"}}}),
        ];
        let mut items = items;
        items[2]["tool"]["tokens"] = json!(17_790);
        let rows: Vec<_> = subagent_entries(lineage(&items, false))
            .into_iter()
            .map(|e| match e {
                MenuEntry::Item { id, label, hint, detail, tag, run, since, .. } => {
                    let time = hint.map(|h| h.to_string()).or(since.map(|s| format!("since {s}")));
                    (id.to_string(), label.to_string(), run, tag.map(|t| t.to_string()), time, detail.map(|d| d.to_string()))
                }
                MenuEntry::Label(text) => (format!("# {text}"), String::new(), None, None, None, None),
                other => panic!("only items and section labels: {other:?}"),
            })
            .collect();
        let s = |t: &str| Some(t.to_owned());
        assert_eq!(
            rows,
            vec![
                ("# Running".into(), String::new(), None, None, None, None),
                ("c".into(), "Explore".into(), Some(RunStatus::Running), s("Explore"), s("since 1000"), s("bun test login \u{b7} 17.8k tokens")),
                ("# Finished".into(), String::new(), None, None, None, None),
                ("b".into(), "Share link tests".into(), Some(RunStatus::Failed), s("Explore"), s("3s"), None),
                ("a".into(), "Find the limiter".into(), Some(RunStatus::Succeeded), s("Explore"), s("3s"), None),
            ]
        );
        assert!(subagent_entries(Vec::new()).is_empty(), "no subagents, no rows: the chip does not show");
        let lost = [agent("l", "Watch the deploy", "lost", None)];
        assert_eq!(lineage(&lost, false)[0].run, Run::Stopped, "read again with no end: stopped, not done (t-tjw6gzk0)");
    }

    #[test]
    fn tokens_read_short() {
        assert_eq!([950, 17_790, 22_000, 1_240_000].map(super::token_words), ["950 tokens", "17.8k tokens", "22k tokens", "1.2M tokens"]);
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
            div().w(px(300.0)).child(super::context_row(facts, Some(chip), None))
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
