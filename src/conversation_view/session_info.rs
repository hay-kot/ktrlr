//! What the conversation pane says about its session, in the quiet line under the composer (Hayden's composer
//! reference, t-8v2ss51p, which took over the side card's place, t-vxhjrryp): the conversation's subagents and
//! shells, its context meter and its permission mode (t-du0xurze).

use std::collections::HashMap;

use gpui::*;
use serde_json::Value;

use super::{ChipLook, ChipMenu, ConversationView, ToolKind, first_line, is_live, plural, tool_kind};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::status::RunStatus;
use crate::ui::{self, tokens};

/// A composer chip's height, which the line under the composer keeps when it holds none.
const CHIP: f32 = 20.0;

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
    pub(super) fn status(self) -> RunStatus {
        match self {
            Run::Running => RunStatus::Running,
            Run::Done => RunStatus::Succeeded,
            Run::Failed => RunStatus::Failed,
            Run::Stopped => RunStatus::Cancelled,
        }
    }
}

/// One subagent of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subagent {
    /// Its row's id. `call_of` gives the call to show for it.
    pub id: String,
    pub title: String,
    /// Its kind (`Explore`, `general-purpose`), when the call names one.
    pub kind: Option<String>,
    /// What it did last, in the words a tool card's title uses, or why it failed when the agent says.
    pub newest: Option<String>,
    /// The model it runs on, when the agent reports it.
    pub model: Option<String>,
    pub run: Run,
    /// The tokens it used so far, as the agent reports them.
    pub tokens: Option<u64>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    /// It ended inside the current turn window (`Window`), so the list still shows it.
    pub recent: bool,
    pub stop: Option<Stop>,
    /// How its row stood at a click on a Stop (`Rows`), and stays. None: as its run says.
    pub kept: Option<Row>,
}

impl Subagent {
    fn listed_as_running(&self) -> bool {
        self.kept.map_or(self.run == Run::Running, |row| row.running)
    }

    /// The line under its title. A kept row has one or has none, as it did, so that it stays as high.
    fn detail(&self, parent: Option<&str>) -> Option<String> {
        let model = self.model.as_deref().filter(|model| parent.is_some_and(|p| p != *model)).map(|model| model.rsplit('/').next().unwrap_or(model).to_owned());
        let words = [self.newest.clone(), model, self.tokens.map(token_words)].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
        match self.kept {
            Some(row) => row.detailed.then(|| if words.is_empty() { "\u{a0}".to_owned() } else { words }),
            None => Some(words).filter(|words| !words.is_empty()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Row {
    /// It was among the running ones.
    running: bool,
    /// It had a second line.
    detailed: bool,
}

/// The rows of the list at a click on a Stop. The list keeps these as they stand and takes no new ones until it opens again: else
/// another subagent's Stop can move to where the pointer is.
#[derive(Default)]
pub(super) struct Rows(HashMap<String, Row>);

impl Rows {
    /// A later click changes nothing: the rows still stand as they did at the first.
    pub fn keep(&mut self, listed: &[Subagent], parent: Option<&str>) {
        if self.0.is_empty() {
            self.0 = listed.iter().map(|s| (s.id.clone(), Row { running: s.listed_as_running(), detailed: s.detail(parent).is_some() })).collect();
        }
    }

    pub fn of(&self, subagents: Vec<Subagent>) -> Vec<Subagent> {
        if self.0.is_empty() {
            return subagents;
        }
        subagents.into_iter().filter_map(|s| self.0.get(&s.id).map(|row| Subagent { kept: Some(*row), ..s })).collect()
    }
}

/// Whether a subagent at work can be stopped alone. None where the daemon says nothing of it: a claude subagent, or an older daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Can,
    Cannot(String),
}

impl Stop {
    pub fn of(child: &Value) -> Option<Stop> {
        match (child["can_stop"].as_bool(), child["stop_note"].as_str()) {
            (Some(true), _) => Some(Stop::Can),
            (_, note) => note.map(|note| Stop::Cannot(note.to_owned())),
        }
    }

    /// The one Stop for every subagent of a call: it can when one of them can.
    pub fn of_call(tool: &Value) -> Option<Stop> {
        let stops: Vec<Stop> = super::subagents_of(tool).iter().filter_map(Stop::of).collect();
        if stops.contains(&Stop::Can) { Some(Stop::Can) } else { stops.into_iter().next() }
    }
}

/// What the Stop for every subagent of a call says.
pub(super) fn stop_all_tip(tool: &Value) -> String {
    let left: Vec<String> = super::subagents_of(tool).iter().filter_map(Stop::of).filter_map(|stop| if let Stop::Cannot(why) = stop { Some(why) } else { None }).collect();
    match left.first() {
        None => "Stop the subagents of this call. The turn goes on.".to_owned(),
        Some(why) => format!("Stop the subagents of this call that can be stopped. {} {} on: {why}", left.len(), if left.len() == 1 { "goes" } else { "go" }),
    }
}

/// The id of the Stop button of a subagent's row. No row starts with the NUL that sets it apart, since each starts with a call's id.
fn stop_id(row: &str) -> String {
    format!("\u{0}{row}")
}

/// The call and the subagent that a Stop button's id names. None for a row's own id.
pub(super) fn stop_target(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix('\u{0}')?.split_once('\u{0}')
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

/// The call a subagent's row belongs to: a call that lists its children has several rows, each `<call>\0<child>`.
pub(super) fn call_of(row: &str) -> &str {
    row.split_once('\u{0}').map_or(row, |(call, _)| call)
}

/// The conversation's subagents, those of the newest call first: one per child that a call lists (`tool.subagents`), else the
/// call itself (claude's Task or Agent tool). A subagent's own nested calls are its records, not subagents of the
/// conversation. A background subagent outlives the turn that started it, so the list spans every turn. `stopped`: the
/// agent's process ended, and a call it left running is stopped, not running.
pub(super) fn lineage(items: &[Value], stopped: bool) -> Vec<Subagent> {
    let window = window(items);
    // In order, so a subagent's newest tool is the one that stays.
    let newest_tools: std::collections::HashMap<&str, &Value> = items.iter().filter(|c| c["kind"] == "tool").filter_map(|c| Some((c["parent"].as_str()?, c))).collect();
    let calls = items.iter().enumerate().filter(|(_, i)| i["kind"] == "tool" && i["parent"].is_null() && tool_kind(&i["tool"]) == ToolKind::Agent);
    calls
        .rev()
        .flat_map(|(position, i)| {
            let id = i["id"].as_str().unwrap_or_default();
            let children = super::subagents_of(&i["tool"]);
            if !children.is_empty() {
                return children.iter().map(|child| listed(id, child, stopped && is_live(i), window, position)).collect();
            }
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
            let newest = newest_tools.get(id).map(|c| super::tool_header(&c["tool"]).1.split_whitespace().collect::<Vec<_>>().join(" "));
            let ended_at = i["ended_at"].as_u64();
            let recent = window.holds(position, ended_at);
            vec![Subagent {
                id: id.to_owned(),
                title: title.to_owned(),
                kind,
                newest,
                model: None,
                run,
                tokens: i["tool"]["tokens"].as_u64(),
                started_at: i["started_at"].as_u64(),
                ended_at,
                recent,
                stop: None,
                kept: None,
            }]
        })
        .collect()
}

/// The row of `child`, one that the call `call` lists. `cut_off`: the agent's process ended while the call ran. A subagent in the
/// background can outlive that process, so for an ended call the subagent's own status decides.
fn listed(call: &str, child: &Value, cut_off: bool, window: Window, position: usize) -> Subagent {
    let word = |key: &str| child[key].as_str().map(str::to_owned);
    let run = match child["status"].as_str() {
        Some("done") => Run::Done,
        Some("failed") => Run::Failed,
        Some("stopped" | "lost") => Run::Stopped,
        _ if cut_off => Run::Stopped,
        _ => Run::Running,
    };
    let ended_at = child["ended_at"].as_u64();
    Subagent {
        id: format!("{call}\u{0}{}", child["id"].as_str().unwrap_or_default()),
        title: word("title").unwrap_or_else(|| "Subagent".to_owned()),
        kind: word("kind"),
        newest: word("error").filter(|_| run == Run::Failed).or_else(|| word("last")),
        model: word("model"),
        run,
        tokens: child["tokens"].as_u64(),
        started_at: child["started_at"].as_u64(),
        ended_at,
        recent: window.holds(position, ended_at),
        stop: Stop::of(child).filter(|_| run == Run::Running),
        kept: None,
    }
}

/// The subagent `child` that the call `call` lists, as its row in the call's card shows it. `cut_off`: as for `listed`.
pub(super) fn child_of(call: &str, child: &Value, cut_off: bool) -> Subagent {
    listed(call, child, cut_off, Window::default(), 0)
}

/// The subagents the chip and its list show: every running one, then the ones that ended in the current window.
pub(super) fn shown(subagents: Vec<Subagent>) -> Vec<Subagent> {
    let (running, ended): (Vec<_>, Vec<_>) = subagents.into_iter().partition(Subagent::listed_as_running);
    running.into_iter().chain(ended.into_iter().filter(|s| s.recent || s.kept.is_some())).collect()
}

/// What the subagents chip says and how it looks, for the list `shown` gives (`tally_face`); None hides it.
pub(super) fn chip_face(subagents: &[Subagent]) -> Option<(String, Option<RunStatus>)> {
    let running = subagents.iter().filter(|s| s.run == Run::Running).count();
    let failed = subagents.iter().filter(|s| s.run == Run::Failed).count();
    tally_face(Tally { running, failed, ended: subagents.len() - running - failed }, "subagent", "subagents", "done")
}

/// The subagents popover: per subagent its mark, title, kind and time (a running one's clock counts on its own), with its
/// newest tool and its tokens under it, and its model where it is not the conversation's own (`parent`); picking one shows
/// its call in the feed. One at work that the daemon can speak for has a Stop, faded with the reason when it cannot be stopped.
pub(super) fn subagent_entries(subagents: Vec<Subagent>, parent: Option<&str>) -> Vec<ui::MenuEntry> {
    let split = subagents.iter().position(|s| !s.listed_as_running()).filter(|at| *at > 0);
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
            entry = match &s.stop {
                None => entry,
                Some(stop) => {
                    let (tip, disabled) = match stop {
                        Stop::Can => ("Stop this subagent. The others and the turn go on.".to_owned(), false),
                        Stop::Cannot(why) => (why.clone(), true),
                    };
                    entry.action(ui::RowAction { id: stop_id(&s.id).into(), label: "Stop".into(), tip: tip.into(), disabled })
                }
            };
            match s.detail(parent) {
                Some(detail) => entry.detail(detail),
                None => entry,
            }
        })
        .collect();
    if let Some(at) = split {
        rows.insert(at, ui::MenuEntry::Label("Finished".into()));
        rows.insert(0, ui::MenuEntry::Label("Running".into()));
    }
    rows
}

/// A finished subagent's duration, or why there is none.
pub(super) fn how_long(s: &Subagent) -> Option<String> {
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
        let found = daemon::with_conversation(&self.session, &self.agent, |c| {
            let items = &c?.items;
            let ix = items.iter().position(|i| i["id"] == id)?;
            let run = super::run_bounds(items, ix);
            let key = super::run_key(items[run.start]["id"].as_str().unwrap_or_default());
            Some((ix, run, key))
        });
        let Some((ix, run, key)) = found else { return };
        self.open.insert(key);
        self.list.remeasure_items(run);
        let was = self.list.logical_scroll_top();
        self.list.scroll_to_reveal_item(ix);
        // The reveal alone does not stop the list from following its end, which would take the feed back there.
        let revealed = self.list.logical_scroll_top();
        if revealed != was {
            self.list.scroll_to(revealed);
        }
        cx.notify();
    }

    /// The line under the composer holds what belongs to the session, not to the next message (Hayden, t-du0xurze):
    /// its subagents, its shells and what its extensions show at the left, the context meter and the permission mode at the right. While the
    /// composer holds a `!` command the left says where it runs. The place and the machine are not here: the sidebar
    /// and the status bar show them, as they do the branch, the changes and the checkout folder (t-ab80b7bk).
    pub(super) fn context_line(&self, view: &Value, can_write: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let left: Vec<AnyElement> = if self.shell_mode {
            vec![self.shell_hint().into_any_element()]
        } else {
            let chip = chip_face(&self.facts.subagents).map(|(label, status)| {
                let look = status.map_or(ChipLook::Quiet, ChipLook::Status);
                let chip = self.chip(ChipMenu::Subagents, label, "The conversation's subagents: pick one to show it".to_owned(), look, true, cx);
                div().id("conversation-context-subagents").debug_selector(|| "conversation-context-subagents".into()).flex_none().child(chip).into_any_element()
            });
            let shells = self.shells_chip(cx).map(|chip| div().id("conversation-context-shells").debug_selector(|| "conversation-context-shells".into()).flex_none().child(chip).into_any_element());
            let widgets =
                self.widgets_chip(view, cx).map(|chip| div().id("conversation-context-widgets").debug_selector(|| "conversation-context-widgets".into()).flex_none().child(chip).into_any_element());
            // Last, so that a question moves no other chip.
            let questions =
                self.questions_chip(cx).map(|chip| div().id("conversation-context-questions").debug_selector(|| "conversation-context-questions".into()).flex_none().child(chip).into_any_element());
            chip.into_iter().chain(shells).chain(widgets).chain(questions).chain(super::extension_ui::status_line(view)).collect()
        };
        context_row(left, super::context_meter::meter(view), self.mode_chip(view, can_write, cx))
    }
}

/// The context line's layout: `left` from the left edge, the meter and the mode chip together at the right edge.
/// It keeps a chip's height when it holds nothing (pi before its first answer), so the composer never moves when the
/// meter arrives, and its parts wrap onto a second row in a narrow pane instead of running into each other.
pub(super) fn context_row(left: Vec<AnyElement>, meter: Option<AnyElement>, mode: Option<AnyElement>) -> Stateful<Div> {
    div()
        .id("conversation-context")
        .debug_selector(|| "conversation-context".into())
        .flex()
        .flex_wrap()
        .min_w_0()
        .min_h(z(CHIP))
        .items_center()
        .gap_x(z(8.0))
        .gap_y(z(4.0))
        .px(z(4.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .children(left)
        .child(div().id("conversation-context-session").debug_selector(|| "conversation-context-session".into()).flex().flex_none().items_center().gap(z(2.0)).ml_auto().children(meter).children(mode))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::{Rows, Run, Stop, call_of, chip_face, lineage, shown, stop_all_tip, stop_id, stop_target, subagent_entries};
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
        let rows: Vec<_> = subagent_entries(lineage(&items, false), None)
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
        assert!(subagent_entries(Vec::new(), None).is_empty(), "no subagents, no rows: the chip does not show");
        let lost = [agent("l", "Watch the deploy", "lost", None)];
        assert_eq!(lineage(&lost, false)[0].run, Run::Stopped, "read again with no end: stopped, not done (t-tjw6gzk0)");
    }

    /// One pi call with a child in each state, as the daemon sends it.
    fn parallel(status: &str) -> Value {
        let child = |id: &str, status: &str, more: Value| {
            let mut child = json!({"id": id, "title": format!("Child {id}"), "kind": "scout", "status": status, "model": "openai/gpt-x"});
            child.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            child
        };
        json!({"id": "call", "kind": "tool", "started_at": 1_000, "tool": {"name": "subagent", "kind": "agent", "status": status, "input": {"workflow": "parallel"}, "subagents": [
            child("a", "running", json!({"started_at": 1_000, "last": "bash: cargo test", "tokens": 950})),
            child("b", "queued", json!({})),
            child("c", "failed", json!({"started_at": 1_000, "ended_at": 4_000, "last": "read: a.rs", "error": "rate limited"})),
            child("d", "done", json!({"started_at": 1_000, "ended_at": 2_000, "model": "anthropic/opus"})),
            child("e", "stopped", json!({"started_at": 1_000, "ended_at": 2_000})),
            child("f", "lost", json!({"started_at": 1_000, "ended_at": 2_000})),
        ]}})
    }

    #[test]
    fn a_subagent_at_work_has_a_stop_or_the_reason_it_has_none() {
        let child = |id: &str, more: Value| {
            let mut child = json!({"id": id, "title": id, "status": "running"});
            child.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            child
        };
        let call = |children: Value| json!({"id": "call", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "status": "done", "input": {}, "subagents": children}});
        let children =
            json!([child("a", json!({"can_stop": true})), child("b", json!({"stop_note": "pi waits for it."})), child("older", json!({})), child("d", json!({"status": "stopped", "can_stop": true}))]);
        let actions = |stopped: bool| -> Vec<Option<(String, bool)>> {
            let entries = subagent_entries(lineage(&[call(children.clone())], stopped), None);
            entries.into_iter().filter_map(|e| if let MenuEntry::Item { action, .. } = e { Some(action.map(|a| (a.tip.to_string(), a.disabled))) } else { None }).collect()
        };
        let shown = actions(false);
        assert!(shown[0].as_ref().is_some_and(|(_, disabled)| !disabled), "{shown:?}");
        assert_eq!(shown[1..], [Some(("pi waits for it.".to_owned(), true)), None, None]);
        assert!(subagent_entries(lineage(&[agent("c", "Claude's", "running", None)], false), None).iter().all(|e| !matches!(e, MenuEntry::Item { action: Some(_), .. })));
        assert_eq!((stop_target(&stop_id("call\u{0}a")), stop_target("call\u{0}a"), stop_target("call")), (Some(("call", "a")), None, None));

        let whole = |children: Value| Stop::of_call(&call(children)["tool"]);
        assert_eq!(whole(json!([child("b", json!({"stop_note": "no"})), child("a", json!({"can_stop": true}))])), Some(Stop::Can));
        assert_eq!(whole(json!([child("b", json!({"stop_note": "no"})), child("c", json!({"stop_note": "nor this"}))])), Some(Stop::Cannot("no".into())));
        assert_eq!(whole(json!([child("d", json!({"status": "done"}))])), None);
        let tip = |children: Value| stop_all_tip(&call(children)["tool"]);
        assert_eq!(tip(json!([child("a", json!({"can_stop": true})), child("d", json!({"status": "done"}))])), "Stop the subagents of this call. The turn goes on.");
        let mixed = json!([child("a", json!({"can_stop": true})), child("b", json!({"stop_note": "It runs inside pi."}))]);
        assert_eq!(tip(mixed), "Stop the subagents of this call that can be stopped. 1 goes on: It runs inside pi.");
    }

    fn rows_ended(subagents: Vec<super::Subagent>) -> usize {
        shown(subagents).iter().filter(|s| s.run != Run::Running).count()
    }

    /// The first click on a Stop decides the rows, also for a second one and for a row that ended before the person's last message.
    #[test]
    fn the_rows_of_the_first_stop_stay_until_the_list_opens_again() {
        let list = |a: &str, b: &str| {
            let child = |id: &str, status: &str| json!({"id": id, "title": id, "status": status, "ended_at": 1});
            let call = json!({"id": "c", "kind": "tool", "tool": {"name": "subagent", "kind": "agent", "status": "done", "input": {}, "subagents": [child("a", a), child("b", b)]}});
            lineage(&[call, json!({"id": "u", "kind": "user", "text": "Next", "started_at": 5})], false)
        };
        let mut rows = Rows::default();
        rows.keep(&shown(list("running", "running")), None);
        for (a, b) in [("stopped", "running"), ("stopped", "stopped")] {
            let now = shown(rows.of(list(a, b)));
            assert_eq!(now.iter().map(|s| (s.title.as_str(), s.listed_as_running())).collect::<Vec<_>>(), [("a", true), ("b", true)]);
            rows.keep(&shown(list(a, b)), None);
        }
        assert!(shown(list("stopped", "stopped")).is_empty(), "they would leave the list");

        // One that had ended before the click, and then the person sends a message.
        let call = parallel("running");
        let ended = |items: &[Value]| rows_ended(lineage(items, false));
        let mut rows = Rows::default();
        rows.keep(&shown(lineage(std::slice::from_ref(&call), false)), None);
        let later = [call.clone(), json!({"id": "u", "kind": "user", "text": "Next", "started_at": 1_000_000})];
        assert!(ended(&[call]) > 0 && ended(&later) == 0);
        assert!(rows_ended(rows.of(lineage(&later, false))) > 0);
    }

    #[test]
    fn a_call_with_several_children_has_a_row_and_a_count_for_each() {
        let items = [said("u"), parallel("running")];
        let rows = lineage(&items, false);
        assert_eq!(
            rows.iter().map(|s| (s.title.as_str(), s.run)).collect::<Vec<_>>(),
            [("Child a", Run::Running), ("Child b", Run::Running), ("Child c", Run::Failed), ("Child d", Run::Done), ("Child e", Run::Stopped), ("Child f", Run::Stopped)]
        );
        assert!(rows.iter().all(|s| call_of(&s.id) == "call"), "a pick goes to the call");
        assert_eq!(rows.iter().map(|s| s.id.as_str()).collect::<std::collections::HashSet<_>>().len(), 6, "each row has an id of its own");
        assert_eq!(chip_face(&shown(rows)), Some(("2 subagents running".to_owned(), Some(RunStatus::Running))), "a queued one is not missing from the count");
        assert!(lineage(&items, true).iter().all(|s| s.run != Run::Running), "none outlives the agent's process while its call waits for it");
        let left = [said("u"), parallel("done")];
        assert_eq!(chip_face(&shown(lineage(&left, true))), Some(("2 subagents running".to_owned(), Some(RunStatus::Running))), "one in the background outlives it, and the daemon says when it ends");
        assert_eq!(call_of("toolu_1"), "toolu_1", "claude's call is its own row");
    }

    #[test]
    fn a_childs_row_says_why_it_failed_and_its_model_only_where_it_is_not_the_parents() {
        let details = |parent: Option<&str>| -> Vec<Option<String>> {
            let entries = subagent_entries(lineage(&[parallel("running")], false), parent);
            entries.into_iter().filter_map(|e| if let MenuEntry::Item { detail, .. } = e { Some(detail.map(|d| d.to_string())) } else { None }).collect()
        };
        let s = |t: &str| Some(t.to_owned());
        assert_eq!(details(Some("openai/gpt-x")), [s("bash: cargo test \u{b7} 950 tokens"), None, s("rate limited"), s("opus"), None, None]);
        assert_eq!(details(None)[3], None, "with no parent model known there is nothing to compare");
    }

    #[test]
    fn tokens_read_short() {
        assert_eq!([950, 17_790, 22_000, 1_240_000].map(super::token_words), ["950 tokens", "17.8k tokens", "22k tokens", "1.2M tokens"]);
    }

    struct Narrow;

    impl gpui::Render for Narrow {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, px};
            let part = |name: &'static str, width: f32| div().debug_selector(move || name.into()).flex_none().w(px(width)).h(px(20.0)).into_any_element();
            div().w(px(300.0)).child(super::context_row(vec![part("subagents", 150.0), part("shells", 120.0)], Some(part("meter", 50.0)), Some(part("mode", 140.0))))
        }
    }

    /// t-ab80b7bk: at about 310 pt the line ran into itself. At 300 its parts wrap and none of them overlap or spill,
    /// and the meter and the mode stay together at the right edge (t-du0xurze).
    #[gpui::test]
    fn a_narrow_context_line_wraps_without_overlapping(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, _| Narrow);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx.debug_bounds("conversation-context").expect("the line drawn");
        let parts: Vec<_> = ["subagents", "shells", "meter", "mode"].iter().map(|id| (*id, cx.debug_bounds(id).expect("each part drawn"))).collect();
        for (id, b) in &parts {
            assert!(b.left() >= row.left() && b.right() <= row.right() + gpui::px(0.5), "{id} stays inside the 300 pt line: {b:?} in {row:?}");
        }
        for (i, (a, ab)) in parts.iter().enumerate() {
            for (b, bb) in &parts[i + 1..] {
                assert!(!ab.intersects(bb), "{a} and {b} overlap: {ab:?} {bb:?}");
            }
        }
        let (shells, meter, mode) = (parts[1].1, parts[2].1, parts[3].1);
        assert!(meter.top() >= shells.bottom(), "the session's side wraps under the chips");
        assert_eq!(meter.top(), mode.top(), "the meter and the mode stay on one row");
        assert!(row.right() - mode.right() <= gpui::px(4.5), "the mode sits at the line's right edge: {mode:?} in {row:?}");
    }

    struct Bare;

    impl gpui::Render for Bare {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _, div, px};
            div().w(px(300.0)).child(super::context_row(Vec::new(), None, None))
        }
    }

    /// An agent with no modes and no usage report yet (pi) leaves the line empty: it keeps its height, so the
    /// composer does not move when the meter arrives.
    #[gpui::test]
    fn an_empty_context_line_keeps_a_chips_height(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, _| Bare);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.debug_bounds("conversation-context").expect("the line drawn").size.height, gpui::px(super::CHIP));
    }
}
