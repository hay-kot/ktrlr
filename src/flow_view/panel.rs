//! The Workflows section of Code's sidebar: each machine as a label when more than one has rows, under it one row (`ui::tree::SESSIONS`, depth 0)
//! per workflow. The window draws the section heading, and this draws the rows under it. The panel only reads
//! `workflow.list`; opening, creating, refreshing and deleting go through the window's commands.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::inbox_view::panel::{MachineEntry, tag_slot};
use crate::new_session::machine_label;
use crate::run_view::text;
use crate::sessions::filter::{Filter, InboxFacts, Kind};
use crate::settings::{color as c, z};
use crate::sidebar_list::under_machines;
use crate::ui::section_meter::{SectionMeter, SectionPart};
use crate::ui::{self, time};

/// The hover group of a row: its menu button shows while the row is hovered, and the error mark gives it the place.
const ROW: &str = "workflows-panel-row";

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowEntry {
    /// `<machine>/<id>`.
    pub id: String,
    pub machine: String,
    pub title: String,
    /// Why the newest edit of the file was refused. The last good version keeps running.
    pub error: Option<String>,
    /// `<node>: <error>` for each node that has one: a failed poll, a deliver node with no inbox.
    pub node_errors: Vec<String>,
    /// The newest poll of any of its nodes, in milliseconds since the Unix epoch.
    pub last_poll_at: Option<i64>,
    /// The soonest due time of its `cron` sources, as the daemon writes it.
    pub next_due: Option<String>,
    /// The `chat` and `session` nodes a cron feeds, which Run now starts.
    pub run_nodes: Vec<String>,
    pub tags: Vec<String>,
    /// Why it starts nothing on its machine (off, new there, or its plugin stopped). None while it runs.
    pub off: Option<String>,
}

impl WorkflowEntry {
    fn passes(&self, filter: &Filter) -> bool {
        filter.matches_workflow(&self.machine, &self.tags, &self.title)
    }

    /// What the error mark says: the file's own error first, else the first node's with a count of the rest.
    pub fn problem(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        let (first, rest) = self.node_errors.split_first()?;
        Some(match rest.len() {
            0 => first.clone(),
            n => format!("{first} (and {n} more)"),
        })
    }

    /// The row's tooltip: why it is off, then the problem, else when it last polled and when a cron is next due. None for a running
    /// workflow that never polled and has no cron, so a new workflow's row has no tooltip.
    pub fn note(&self, now_ms: i64) -> Option<String> {
        let note = self.problem().or_else(|| {
            let polled = self.last_poll_at.map(|polled| match time::ago_at(polled.div_euclid(1000), now_ms.div_euclid(1000)).as_str() {
                "now" => "Last polled just now".to_owned(),
                ago => format!("Last polled {ago} ago"),
            });
            let next = self.next_due.as_deref().map(|at| format!("Next due {}", time::local_date_time(at)));
            let lines: Vec<String> = polled.into_iter().chain(next).collect();
            (!lines.is_empty()).then(|| lines.join("\n"))
        });
        match (&self.off, note) {
            (Some(off), Some(note)) => Some(format!("{off}\n{note}")),
            (Some(off), None) => Some(off.clone()),
            (None, note) => note,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub machines: Vec<MachineEntry>,
    pub workflows: Vec<WorkflowEntry>,
}

impl Listing {
    pub fn from_reply(reply: &Value) -> Listing {
        let non_empty = |v: &Value, key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let list = |key: &str| reply[key].as_array().into_iter().flatten().collect::<Vec<_>>();
        let sources = list("sources");
        Listing {
            machines: MachineEntry::list(reply),
            workflows: list("workflows")
                .into_iter()
                .map(|w| {
                    let machine = text(w, "machine").to_owned();
                    // A source names its workflow without the machine, and its machine beside it.
                    let id = text(w, "id").to_owned();
                    let bare = id.rsplit('/').next().unwrap_or(&id).to_owned();
                    let mine: Vec<&&Value> = sources.iter().filter(|s| text(s, "machine") == machine && text(s, "workflow") == bare).collect();
                    WorkflowEntry {
                        title: non_empty(w, "title").unwrap_or_else(|| bare.clone()),
                        error: non_empty(w, "error"),
                        node_errors: mine.iter().filter_map(|s| Some(format!("{}: {}", text(s, "node"), non_empty(s, "error")?))).collect(),
                        last_poll_at: mine.iter().filter_map(|s| s["last_poll_at"].as_i64()).max(),
                        // RFC 3339 UTC stamps order as text.
                        next_due: mine.iter().filter_map(|s| s["next"][0].as_str()).min().map(str::to_owned),
                        run_nodes: mine.iter().filter(|s| s["runs_now"].as_bool() == Some(true)).map(|s| text(s, "node").to_owned()).collect(),
                        tags: crate::session_tags::tags_of(&w["tags"]),
                        off: crate::sidebar_list::off_reason_of(&machine, w),
                        id: if id.contains('/') { id } else { format!("{machine}/{id}") },
                        machine,
                    }
                })
                .collect(),
        }
    }

    /// The connection strip's lines, one per machine that gives no live rows.
    pub fn strip_lines(&self) -> Vec<String> {
        MachineEntry::strip_lines(&self.machines)
    }

    /// Every workflow, for the Filter dropdown's counts.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.workflows.iter().map(|w| InboxFacts { machine: w.machine.clone(), tags: w.tags.clone() }).collect()
    }

    /// The tags on every workflow, each once, for tag suggestions.
    fn known_tags(&self) -> Vec<String> {
        let mut known: Vec<String> = Vec::new();
        for tag in self.workflows.iter().flat_map(|w| w.tags.iter()) {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(tag)) {
                known.push(tag.clone());
            }
        }
        known
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelRow {
    /// `unreachable` dims the label; the reason is in the connection strip.
    Machine {
        name: String,
        unreachable: bool,
    },
    Workflow(WorkflowEntry),
}

/// The rows top to bottom: per machine its label (only when more than one machine has rows, `under_machines`), then its workflows by
/// title. Beside others with rows, a machine that does not answer keeps its label, so the strip's reason has a place to point at. A
/// machine that `machines` does not list still shows when it has rows. With a filter, only the workflows it matches show; an
/// unreachable machine stays while its machine and the workflow kind pass, because hiding it would hide why a workflow is missing.
pub fn rows(listing: &Listing, filter: &Filter) -> Vec<PanelRow> {
    let filtering = !filter.is_empty();
    let mut names: Vec<&str> = listing.machines.iter().map(|m| m.name.as_str()).collect();
    for machine in listing.workflows.iter().map(|w| w.machine.as_str()) {
        if !names.contains(&machine) {
            names.push(machine);
        }
    }
    let mut groups = Vec::new();
    for name in names.into_iter().filter(|n| filter.in_scope(n)) {
        let unreachable = listing.machines.iter().find(|m| m.name == name).and_then(MachineEntry::problem).is_some();
        let mut mine: Vec<&WorkflowEntry> = listing.workflows.iter().filter(|w| w.machine == name && w.passes(filter)).collect();
        let keeps_problem = unreachable && (!filtering || (filter.shows(Kind::Workflow) && filter.shows_machine(Some(name))));
        if mine.is_empty() && !keeps_problem {
            continue;
        }
        mine.sort_by_cached_key(|w| (w.title.to_lowercase(), w.id.clone()));
        groups.push(((name, unreachable), mine.into_iter().cloned().map(PanelRow::Workflow).collect()));
    }
    under_machines(groups, filter.one_machine(), |(name, unreachable)| PanelRow::Machine { name: name.to_owned(), unreachable })
}

pub enum PanelEvent {
    Open {
        workflow: String,
    },
    /// The row's menu. `anchor` is its menu button, which the menu hangs from; None for a right-click, which opens at the pointer.
    Menu {
        workflow: String,
        anchor: Option<Bounds<Pixels>>,
    },
}

impl EventEmitter<PanelEvent> for WorkflowsPanel {}

pub struct WorkflowsPanel {
    listing: Option<Listing>,
    filter: Filter,
    error: Option<String>,
    selected: Option<String>,
    events_seen: u64,
    anchors: ui::Anchors,
    meter: SectionMeter,
    _watch: Task<()>,
}

impl WorkflowsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
        });
        let panel = WorkflowsPanel {
            listing: None,
            filter: Filter::default(),
            error: None,
            selected: None,
            events_seen: daemon::inbox_changes(),
            anchors: ui::Anchors::default(),
            meter: SectionMeter::default(),
            _watch: watch,
        };
        panel.load(cx);
        panel
    }

    /// The section the window draws this in, which takes the heights it reports.
    pub fn set_meter(&mut self, meter: SectionMeter) {
        self.meter = meter;
    }

    pub fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { daemon::call("workflow.list", json!({})) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result.map(|r| Listing::from_reply(&r)).map_err(|e| e.message), cx));
        })
        .detach();
    }

    /// `workflow.changed` and every `inbox.*` event move the counter, since a poll's result changes a row's mark and
    /// tooltip. Any news reads again while the last read failed (`daemon::read_again`).
    fn read_again(&mut self) -> bool {
        daemon::read_again(&mut self.events_seen, daemon::inbox_changes(), self.error.is_some())
    }

    /// Takes the reply of a read. A failed read keeps the last list, faded under the error.
    pub fn apply(&mut self, result: Result<Listing, String>, cx: &mut Context<Self>) {
        match result {
            Ok(listing) => {
                self.error = None;
                daemon::set_workflow_tags(listing.known_tags());
                self.listing = Some(listing);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// How many workflows the filter lets through.
    pub fn count(&self) -> usize {
        self.listing.as_ref().map_or(0, |l| l.workflows.iter().filter(|w| w.passes(&self.filter)).count())
    }

    /// The first workflow `filter` lists, in the panel's order: None before the first read, Some(None) when it lists none.
    pub fn first(&self, filter: &Filter) -> Option<Option<String>> {
        let listing = self.listing.as_ref()?;
        Some(rows(listing, filter).into_iter().find_map(|row| match row {
            PanelRow::Workflow(w) => Some(w.id),
            _ => None,
        }))
    }

    /// The Code tab's filter, which decides which workflows the panel lists.
    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// Every workflow as the Filter dropdown counts it.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.listing.as_ref().map(Listing::facts).unwrap_or_default()
    }

    /// A workflow's tags now, for the Edit dialog.
    pub fn tags_of(&self, workflow: &str) -> Vec<String> {
        self.listing.as_ref().and_then(|l| l.workflows.iter().find(|w| w.id == workflow)).map(|w| w.tags.clone()).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, workflow: Option<String>, cx: &mut Context<Self>) {
        if self.selected != workflow {
            self.selected = workflow;
            cx.notify();
        }
    }

    pub fn title_of(&self, workflow: &str) -> Option<String> {
        self.listing.as_ref()?.workflows.iter().find(|w| w.id == workflow).map(|w| w.title.clone())
    }

    /// The nodes of `workflow` that Run now starts.
    pub fn run_nodes_of(&self, workflow: &str) -> Vec<String> {
        self.listing.as_ref().and_then(|listing| listing.workflows.iter().find(|w| w.id == workflow)).map(|w| w.run_nodes.clone()).unwrap_or_default()
    }

    /// The strip's lines: the machines that do not answer, or the whole call's failure when no machine answered.
    fn strip_lines(&self) -> Vec<String> {
        if let Some(error) = &self.error {
            return vec![ui::connection_strip::line("Workflows", error)];
        }
        self.listing.as_ref().map(Listing::strip_lines).unwrap_or_default()
    }

    fn row(&self, row: PanelRow, cx: &mut Context<Self>) -> AnyElement {
        match row {
            // The machine is a label over its tree, not a level of it (t-dalo9ohv).
            PanelRow::Machine { name, unreachable } => div()
                .flex_none()
                .px(z(16.0))
                .pt(z(10.0))
                .pb(z(4.0))
                .when(unreachable, |d| d.opacity(tokens::fade::INACTIVE))
                .child(ui::section_label(machine_label(&name).to_owned()))
                .into_any_element(),
            PanelRow::Workflow(workflow) => {
                let selected = self.selected.as_deref() == Some(workflow.id.as_str());
                let selector = format!("workflows-panel-row-{}", workflow.id);
                let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
                let note = workflow.note(now_ms);
                let id = workflow.id.clone();
                let el = ui::tree::SESSIONS
                    .row(0, None, ui::icon(ui::Icon::GitBranch, ui::sidebar_icons::ROW_ICON, c("dim")), workflow.title.clone())
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .group(ROW)
                    .cursor_pointer()
                    .when(workflow.off.is_some(), |d| d.opacity(tokens::fade::INACTIVE))
                    .when_some(note, |d, note| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(note.clone().into())).into()));
                let el = if selected { ui::quiet_selection(el) } else { el.hover(|s| s.bg(c("hover"))) };
                let (open, menu, button) = (id.clone(), id.clone(), id.clone());
                let anchors = self.anchors.clone();
                let anchor = format!("workflows-more-{id}");
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(open.clone());
                    cx.emit(PanelEvent::Open { workflow: open.clone() });
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(PanelEvent::Menu { workflow: menu.clone(), anchor: None });
                    }),
                )
                // The marks keep their places whether or not there are tags or an error, and give them to the menu button while the row is hovered.
                .child(ui::hidden_on_hover(
                    div().flex_none().flex().items_center().gap(z(6.0)).child(tag_slot(&workflow.tags)).child(
                        div().flex_none().size(z(ui::sidebar_icons::ROW_ICON)).when(workflow.problem().is_some(), |d| d.child(ui::icon(ui::Icon::Alert, ui::sidebar_icons::ROW_ICON, c("danger")))),
                    ),
                    ROW,
                ))
                .child(ui::hover_only(
                    div().absolute().right(z(8.0)).top_0().bottom_0().flex().items_center().child(
                        ui::sidebar_icons::row_button(SharedString::from(anchor.clone()), ui::Icon::MoreVertical)
                            .child(self.anchors.track(anchor.clone()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(PanelEvent::Menu { workflow: button.clone(), anchor: anchors.bounds(&anchor) });
                            })),
                    ),
                    ROW,
                ))
                .into_any_element()
            }
        }
    }
}

impl Render for WorkflowsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.listing.as_ref().map(|l| rows(l, &self.filter)).unwrap_or_default();
        let filtered_out = self.listing.as_ref().is_some_and(|l| !l.workflows.is_empty()) && !self.filter.is_empty() && !rows.iter().any(|r| matches!(r, PanelRow::Workflow(_)));
        let empty = if filtered_out {
            Some("No workflow matches the filter.")
        } else {
            self.listing.as_ref().is_some_and(|l| l.workflows.is_empty() && l.strip_lines().is_empty()).then_some("No workflows yet. Make one with the + button, or with ktrl workflow create.")
        };
        let stale = self.error.is_some();
        let lines = self.strip_lines();
        let rows: Vec<AnyElement> = rows.into_iter().map(|r| self.row(r, cx)).collect();
        div()
            .id("workflows-panel")
            .size_full()
            .flex()
            .flex_col()
            .child(self.meter.measure(SectionPart::Note, div().when_some(empty, |d, t| d.child(ui::empty_hint(t).debug_selector(|| "workflows-panel-empty".into())))))
            .child(
                div()
                    .id("workflows-panel-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(if empty.is_some() { tokens::size::SECTION_HINT_END } else { tokens::size::SECTION_ROWS_END }))
                    .when(stale, |d| d.opacity(tokens::fade::INACTIVE))
                    .children(rows)
                    .children(self.meter.rows_marks()),
            )
            .child(self.meter.measure(SectionPart::Foot, div().children(ui::connection_strip::strip("workflows-panel-error", lines))))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{Listing, PanelRow, WorkflowEntry, WorkflowsPanel, rows};
    use crate::inbox_view::panel::MachineEntry;
    use crate::sessions::filter::Filter;
    use serde_json::Value;

    pub(crate) fn reply() -> Value {
        // Raw JSON, like the inbox panel's tests: a json! literal this deep passes the macro recursion limit of the test harness.
        serde_json::from_str(
            r#"{
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}, {"name": "gone", "state": "offline", "error": "ssh timed out"}],
            "workflows": [
                {"id": "local/wf-triage", "machine": "local", "title": "Triage", "error": null, "tags": ["project/demo", "ci"]},
                {"id": "local/wf-alpha", "machine": "local", "title": "alpha", "error": "bad wire"},
                {"id": "local/wf-polls", "machine": "local", "title": "Polls", "error": null},
                {"id": "box/wf-nightly", "machine": "box", "title": "Nightly", "error": null}],
            "sources": [
                {"id": "local/wf-triage/prs", "machine": "local", "workflow": "wf-triage", "node": "prs", "kind": "github", "last_poll_at": 1000, "error": null},
                {"id": "local/wf-triage/mine", "machine": "local", "workflow": "wf-triage", "node": "mine", "kind": "github", "last_poll_at": 5000, "error": null},
                {"id": "local/wf-polls/prs", "machine": "local", "workflow": "wf-polls", "node": "prs", "kind": "github", "last_poll_at": 2000, "error": "rate limited"},
                {"id": "local/wf-polls/out", "machine": "local", "workflow": "wf-polls", "node": "out", "kind": "deliver", "last_poll_at": null, "error": "no inbox `in-x` on this machine"},
                {"id": "box/wf-nightly/prs", "machine": "box", "workflow": "wf-nightly", "node": "prs", "kind": "github", "last_poll_at": 9000, "error": null}]
        }"#,
        )
        .unwrap()
    }

    fn at(row: &PanelRow) -> String {
        match row {
            PanelRow::Machine { name, .. } => format!("machine {name}"),
            PanelRow::Workflow(w) => w.id.clone(),
        }
    }

    fn entry<'a>(listing: &'a Listing, id: &str) -> &'a WorkflowEntry {
        listing.workflows.iter().find(|w| w.id == id).unwrap_or_else(|| panic!("no {id}"))
    }

    #[test]
    fn the_list_reads_each_workflow_with_its_nodes_errors_and_newest_poll() {
        let listing = Listing::from_reply(&reply());
        let triage = entry(&listing, "local/wf-triage");
        assert_eq!((triage.error.clone(), triage.node_errors.clone(), triage.last_poll_at), (None, vec![], Some(5000)), "the newest poll of its nodes");
        let polls = entry(&listing, "local/wf-polls");
        assert_eq!(polls.node_errors, ["prs: rate limited", "out: no inbox `in-x` on this machine"]);
        assert_eq!(polls.problem().as_deref(), Some("prs: rate limited (and 1 more)"));
        let alpha = entry(&listing, "local/wf-alpha");
        assert_eq!(alpha.problem().as_deref(), Some("bad wire"), "the file's own error comes first");
        assert_eq!(alpha.last_poll_at, None);
        assert_eq!(entry(&listing, "box/wf-nightly").last_poll_at, Some(9000), "a node of another machine's workflow of the same name is not mixed in");
    }

    #[test]
    fn a_workflow_without_a_title_shows_its_id_and_a_bare_id_gets_its_machine() {
        let reply: Value = serde_json::from_str(r#"{"machines": [], "workflows": [{"id": "wf-a", "machine": "local", "title": "", "error": null}], "sources": []}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!((listing.workflows[0].id.as_str(), listing.workflows[0].title.as_str()), ("local/wf-a", "wf-a"));
    }

    #[test]
    fn the_list_reads_each_workflows_tags_and_a_row_without_them_has_none() {
        let listing = Listing::from_reply(&reply());
        assert_eq!(entry(&listing, "local/wf-triage").tags, ["project/demo", "ci"]);
        assert!(entry(&listing, "box/wf-nightly").tags.is_empty(), "an older daemon sends no tags");
        assert_eq!(listing.known_tags(), ["project/demo", "ci"]);
        assert_eq!(listing.facts().iter().map(|f| f.tags.len()).sum::<usize>(), 2);
    }

    #[test]
    fn the_filter_keeps_the_workflows_it_matches_and_drops_machines_with_none_left() {
        let listing = Listing::from_reply(&reply());
        let shown = |q: &str| rows(&listing, &Filter::parse(q)).iter().map(at).collect::<Vec<_>>();
        assert_eq!(shown("tag:project/demo"), ["local/wf-triage"], "one machine with a match needs no label, and one that is down shows in the strip");
        assert_eq!(shown("kind:workflow machine:box"), ["box/wf-nightly"]);
        assert_eq!(shown("nightly"), ["box/wf-nightly"], "words match the title");
        assert_eq!(shown("kind:inbox"), Vec::<String>::new(), "another kind hides every workflow");
        assert_eq!(shown("machine:gone"), Vec::<String>::new(), "only the strip speaks for a machine that is down");
        assert_eq!(rows(&listing, &Filter::default()).len(), 7, "an empty filter lists everything");
    }

    #[test]
    fn a_cron_workflow_lists_its_run_now_nodes_and_its_soonest_due_time() {
        let reply: Value = serde_json::from_str(
            r#"{"machines": [], "workflows": [{"id": "box/wf-m", "machine": "box", "title": "Mornings", "error": null}], "sources": [
                {"id": "box/wf-m/late", "machine": "box", "workflow": "wf-m", "node": "late", "kind": "cron", "last_poll_at": null, "error": null, "next": ["2026-12-08T17:00:00Z"]},
                {"id": "box/wf-m/early", "machine": "box", "workflow": "wf-m", "node": "early", "kind": "cron", "last_poll_at": null, "error": null, "next": ["2026-12-08T15:00:00Z", "2026-12-09T15:00:00Z"]},
                {"id": "box/wf-m/triage", "machine": "box", "workflow": "wf-m", "node": "triage", "kind": "chat", "last_poll_at": null, "error": null, "runs_now": true},
                {"id": "box/wf-m/log", "machine": "box", "workflow": "wf-m", "node": "log", "kind": "deliver", "last_poll_at": null, "error": null}]}"#,
        )
        .unwrap();
        let listing = Listing::from_reply(&reply);
        let mornings = entry(&listing, "box/wf-m");
        assert_eq!((mornings.run_nodes.clone(), mornings.next_due.as_deref()), (vec!["triage".to_owned()], Some("2026-12-08T15:00:00Z")));
        let note = mornings.note(0).unwrap();
        assert!(note.starts_with("Next due ") && !note.contains("Last polled"), "a cron before its first poll still says when it is due: {note}");
        let plain = entry(&Listing::from_reply(&super::tests::reply()), "local/wf-triage").clone();
        assert!(plain.run_nodes.is_empty() && plain.next_due.is_none(), "a workflow without a cron has neither");
    }

    #[test]
    fn the_tooltip_says_the_error_else_the_last_poll() {
        let listing = Listing::from_reply(&reply());
        let now = 5000 + 3 * 60_000;
        assert_eq!(entry(&listing, "local/wf-triage").note(now).as_deref(), Some("Last polled 3m ago"));
        assert_eq!(entry(&listing, "local/wf-triage").note(5000 + 10_000).as_deref(), Some("Last polled just now"));
        assert_eq!(entry(&listing, "local/wf-alpha").note(now).as_deref(), Some("bad wire"));
        let fresh = WorkflowEntry {
            id: "local/wf-new".into(),
            machine: "local".into(),
            title: "New".into(),
            error: None,
            node_errors: vec![],
            last_poll_at: None,
            next_due: None,
            run_nodes: vec![],
            tags: vec![],
            off: None,
        };
        assert_eq!(fresh.note(now), None, "a workflow that never polled has no tooltip");
    }

    #[test]
    fn a_workflow_that_is_off_on_its_machine_says_why_first_in_its_tooltip() {
        let listing = Listing::from_reply(&serde_json::json!({ "workflows": [
            {"id": "local/wf-on", "machine": "local", "title": "On", "on": true, "new": false},
            {"id": "local/wf-off", "machine": "local", "title": "Off", "on": false, "new": false, "stopped": "it is switched off on this machine"},
            {"id": "box/wf-new", "machine": "box", "title": "New", "on": false, "new": true, "stopped": "it is new on this machine and not switched on here"},
            {"id": "box/wf-plugin", "machine": "box", "title": "Plugin", "on": true, "new": false, "stopped": "plugin ops is disabled on this machine", "error": "bad wire"},
            {"id": "box/wf-old", "machine": "box", "title": "Old"}] }));
        let off = |id: &str| entry(&listing, id).off.clone();
        assert_eq!(off("local/wf-on"), None);
        assert_eq!(off("local/wf-off").as_deref(), Some("Off on this computer"));
        assert_eq!(off("box/wf-new").as_deref(), Some("New: off until you turn it on"));
        assert_eq!(off("box/wf-plugin").as_deref(), Some("Stopped: plugin ops is disabled on this machine"));
        assert_eq!(off("box/wf-old"), None, "a row with no job state is not dimmed");
        assert_eq!(entry(&listing, "box/wf-plugin").note(0).as_deref(), Some("Stopped: plugin ops is disabled on this machine\nbad wire"));
        assert_eq!(entry(&listing, "local/wf-off").note(0).as_deref(), Some("Off on this computer"));
    }

    #[test]
    fn the_panel_lists_each_machine_then_its_workflows_by_title() {
        let shown: Vec<String> = rows(&Listing::from_reply(&reply()), &Filter::default()).iter().map(at).collect();
        assert_eq!(
            shown,
            ["machine local", "local/wf-alpha", "local/wf-polls", "local/wf-triage", "machine box", "box/wf-nightly", "machine gone"],
            "titles sort without case, and a machine that is down keeps its label"
        );
    }

    #[test]
    fn an_answering_machine_without_workflows_has_no_label() {
        let mut listing = Listing::from_reply(&reply());
        listing.workflows.retain(|w| w.machine != "box");
        let shown: Vec<String> = rows(&listing, &Filter::default()).iter().map(at).collect();
        assert_eq!(shown, ["local/wf-alpha", "local/wf-polls", "local/wf-triage"], "one machine with rows takes no label, not this computer's either");
        assert_eq!(listing.strip_lines(), ["Couldn't connect to gone: ssh timed out"]);
        let down: Vec<bool> =
            rows(&Listing::from_reply(&reply()), &Filter::default()).into_iter().filter_map(|r| if let PanelRow::Machine { unreachable, .. } = r { Some(unreachable) } else { None }).collect();
        assert_eq!(down, [false, false, true], "beside two machines with rows, the one that is down keeps its label");
        assert_eq!(MachineEntry { name: "x".into(), state: "connected".into(), error: None }.problem(), None);
    }

    #[gpui::test]
    fn a_failed_read_says_so_and_keeps_the_last_list(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| WorkflowsPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(Listing::from_reply(&reply())), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("workflows-panel-row-local/wf-triage").is_some());
        assert!(visual.debug_bounds("workflows-panel-row-box/wf-nightly").is_some());
        panel.update(visual, |p, cx| p.apply(Err("connection refused".into()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("workflows-panel-error").is_some(), "the message shows");
        panel.update(visual, |p, _| assert!(p.read_again(), "a failed read tries again on the next news"));
        assert!(visual.debug_bounds("workflows-panel-row-local/wf-triage").is_some(), "the last list stays");
        panel.read_with(visual, |p, _| assert_eq!(p.strip_lines(), ["Couldn't connect to Workflows: connection refused"]));
    }
}
