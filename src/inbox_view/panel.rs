//! The inbox section of Code's sidebar: each machine as a group, under it the sheets as headings, the
//! folders a sheet gives its inboxes, then the inboxes with their unread counts. The window draws the
//! section heading (so it looks like the others) and this draws the rows under it.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::unread_label;
use crate::daemon;
use crate::new_session::machine_label;
use crate::run_view::text;
use crate::settings::{color as c, z};
use crate::ui;

const ROW_HEIGHT: f32 = 30.0;
const INDENT: f32 = 14.0;

#[derive(Clone, Debug, PartialEq)]
pub struct MachineEntry {
    pub name: String,
    pub state: String,
    pub error: Option<String>,
}

impl MachineEntry {
    /// Why the machine gave no live rows, as the group says it. None while it answers.
    pub fn problem(&self) -> Option<String> {
        if self.error.is_none() && self.state == "connected" {
            return None;
        }
        let why = self.error.clone().unwrap_or_else(|| self.state.replace('_', " "));
        Some(format!("Inbox on {} is not reachable: {why}", machine_label(&self.name)))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SheetEntry {
    pub id: String,
    pub machine: String,
    pub name: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxEntry {
    /// `<machine>/<sheet>/<node>`.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub title: String,
    pub folder: Option<String>,
    pub unread: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub machines: Vec<MachineEntry>,
    pub sheets: Vec<SheetEntry>,
    pub inboxes: Vec<InboxEntry>,
}

impl Listing {
    pub fn from_reply(reply: &Value) -> Listing {
        let non_empty = |v: &Value, key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let list = |key: &str| reply[key].as_array().into_iter().flatten().collect::<Vec<_>>();
        Listing {
            machines: list("machines").into_iter().map(|m| MachineEntry { name: text(m, "name").to_owned(), state: text(m, "state").to_owned(), error: non_empty(m, "error") }).collect(),
            sheets: list("sheets")
                .into_iter()
                .map(|s| SheetEntry { id: text(s, "id").to_owned(), machine: text(s, "machine").to_owned(), name: non_empty(s, "name").unwrap_or_else(|| text(s, "id").to_owned()), error: non_empty(s, "error") })
                .collect(),
            inboxes: list("inboxes")
                .into_iter()
                .map(|i| InboxEntry {
                    id: text(i, "id").to_owned(),
                    machine: text(i, "machine").to_owned(),
                    sheet: text(i, "sheet").to_owned(),
                    title: non_empty(i, "title").unwrap_or_else(|| text(i, "node").to_owned()),
                    folder: non_empty(i, "folder"),
                    unread: i["unread"].as_u64().unwrap_or(0),
                })
                .collect(),
        }
    }

    pub fn total_unread(&self) -> u64 {
        self.inboxes.iter().map(|i| i.unread).sum()
    }

    /// Every sheet as `<machine>/<sheet>`, the target `inbox.refresh` takes.
    pub fn sheet_ids(&self) -> Vec<String> {
        self.sheets.iter().map(|s| format!("{}/{}", s.machine, s.id)).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelRow {
    Machine { name: String, problem: Option<String> },
    Sheet { name: String, error: Option<String> },
    Folder(String),
    Inbox { id: String, title: String, unread: u64, depth: usize },
}

/// The rows top to bottom: per machine its heading, then per sheet its heading, the inboxes with no
/// folder, then each folder with its inboxes. A machine with rows that `machines` does not list still shows.
pub fn rows(listing: &Listing) -> Vec<PanelRow> {
    let mut names: Vec<&str> = listing.machines.iter().map(|m| m.name.as_str()).collect();
    for machine in listing.sheets.iter().map(|s| s.machine.as_str()).chain(listing.inboxes.iter().map(|i| i.machine.as_str())) {
        if !names.contains(&machine) {
            names.push(machine);
        }
    }
    let mut out = Vec::new();
    for name in names {
        let problem = listing.machines.iter().find(|m| m.name == name).and_then(MachineEntry::problem);
        out.push(PanelRow::Machine { name: name.to_owned(), problem });
        for sheet in listing.sheets.iter().filter(|s| s.machine == name) {
            out.push(PanelRow::Sheet { name: sheet.name.clone(), error: sheet.error.clone() });
            let mine: Vec<&InboxEntry> = listing.inboxes.iter().filter(|i| i.machine == name && i.sheet == sheet.id).collect();
            let inbox = |i: &InboxEntry, depth| PanelRow::Inbox { id: i.id.clone(), title: i.title.clone(), unread: i.unread, depth };
            out.extend(mine.iter().filter(|i| i.folder.is_none()).map(|i| inbox(i, 2)));
            let mut folders: Vec<&str> = Vec::new();
            for folder in mine.iter().filter_map(|i| i.folder.as_deref()) {
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
            }
            for folder in folders {
                out.push(PanelRow::Folder(folder.to_owned()));
                out.extend(mine.iter().filter(|i| i.folder.as_deref() == Some(folder)).map(|i| inbox(i, 3)));
            }
        }
    }
    out
}

pub enum PanelEvent {
    Open { inbox: String },
}

impl EventEmitter<PanelEvent> for InboxPanel {}

pub struct InboxPanel {
    listing: Option<Listing>,
    error: Option<String>,
    selected: Option<String>,
    events_seen: u64,
    _watch: Task<()>,
}

impl InboxPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // A watcher outlives the test that made it, and the next test that changes daemon state wakes its task from another thread.
        let changes = (!cfg!(test)).then(daemon::watch);
        let watch = cx.spawn(async move |this, cx| {
            let Some(changes) = changes else { return };
            while changes.recv().await.is_ok() {
                let moved = this.update(cx, |this, cx| {
                    let now = daemon::inbox_changes();
                    if now != this.events_seen {
                        this.events_seen = now;
                        this.load(cx);
                    }
                });
                if moved.is_err() {
                    break;
                }
            }
        });
        let panel = InboxPanel { listing: None, error: None, selected: None, events_seen: daemon::inbox_changes(), _watch: watch };
        panel.load(cx);
        panel
    }

    pub fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { daemon::call("inbox.list", json!({})) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result.map(|r| Listing::from_reply(&r)).map_err(|e| e.message), cx));
        })
        .detach();
    }

    /// Takes the reply of a read. A failed read keeps the last list, faded under the error.
    pub fn apply(&mut self, result: Result<Listing, String>, cx: &mut Context<Self>) {
        match result {
            Ok(listing) => {
                self.error = None;
                self.listing = Some(listing);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    pub fn total_unread(&self) -> u64 {
        self.listing.as_ref().map_or(0, Listing::total_unread)
    }

    pub fn select(&mut self, inbox: Option<String>, cx: &mut Context<Self>) {
        self.selected = inbox;
        cx.notify();
    }

    /// The inbox `inbox.open` shows without a name: the selected one, else the first in the panel's order.
    pub fn default_inbox(&self) -> Option<String> {
        let listing = self.listing.as_ref()?;
        self.selected.clone().filter(|id| listing.inboxes.iter().any(|i| &i.id == id)).or_else(|| {
            rows(listing).into_iter().find_map(|row| match row {
                PanelRow::Inbox { id, .. } => Some(id),
                _ => None,
            })
        })
    }

    /// The sheets of every machine, as `<machine>/<sheet>`.
    pub fn sheet_ids(&self) -> Vec<String> {
        self.listing.as_ref().map(Listing::sheet_ids).unwrap_or_default()
    }

    pub fn title_of(&self, inbox: &str) -> Option<String> {
        self.listing.as_ref()?.inboxes.iter().find(|i| i.id == inbox).map(|i| i.title.clone())
    }

    /// The whole call failed: no machine answered, so there is no machine to name.
    fn unreachable_text(&self) -> Option<String> {
        Some(format!("Inbox is not reachable: {}", self.error.as_ref()?))
    }

    fn row(&self, row: PanelRow, cx: &mut Context<Self>) -> AnyElement {
        match row {
            PanelRow::Machine { name, problem } => div()
                .flex()
                .flex_col()
                .flex_none()
                .px(z(16.0))
                .pt(z(10.0))
                .pb(z(2.0))
                .child(div().text_size(z(12.5)).text_color(c("foreground")).child(machine_label(&name).to_owned()))
                .when_some(problem, |d, p| d.child(div().text_size(z(11.5)).line_height(z(16.0)).text_color(c("dim")).opacity(0.8).whitespace_normal().child(p)))
                .into_any_element(),
            PanelRow::Sheet { name, error } => div()
                .flex()
                .flex_col()
                .flex_none()
                .pl(z(16.0 + INDENT))
                .pr(z(16.0))
                .pt(z(6.0))
                .pb(z(2.0))
                .child(ui::section_label(name))
                .when_some(error, |d, e| d.child(div().text_size(z(11.5)).line_height(z(16.0)).text_color(c("dim")).opacity(0.8).whitespace_normal().child(e)))
                .into_any_element(),
            PanelRow::Folder(name) => div().flex_none().h(z(24.0)).flex().items_center().pl(z(16.0 + INDENT * 2.0)).pr(z(12.0)).text_size(z(12.0)).text_color(c("muted")).child(div().truncate().child(name)).into_any_element(),
            PanelRow::Inbox { id, title, unread, depth } => {
                let selected = self.selected.as_deref() == Some(id.as_str());
                let selector = format!("inbox-panel-row-{id}");
                let el = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(8.0))
                    .h(z(ROW_HEIGHT))
                    .pl(z(16.0 + INDENT * depth as f32))
                    .pr(z(14.0))
                    .text_size(z(13.0))
                    .cursor_pointer();
                let el = if selected { ui::quiet_selection(el) } else { el.hover(|s| s.bg(c("hover"))) };
                let open = id.clone();
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(open.clone());
                    cx.emit(PanelEvent::Open { inbox: open.clone() });
                    cx.notify();
                }))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(unread_label(unread)))
                .into_any_element()
            }
        }
    }
}

impl Render for InboxPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.listing.as_ref().map(rows).unwrap_or_default();
        let empty = self.listing.as_ref().is_some_and(|l| l.sheets.is_empty() && l.inboxes.is_empty() && l.machines.iter().all(|m| m.problem().is_none())).then_some("No inboxes yet. A sheet is a YAML file in the inbox folder of a machine's config.");
        let stale = self.error.is_some();
        let message = self.unreachable_text();
        let rows: Vec<AnyElement> = rows.into_iter().map(|r| self.row(r, cx)).collect();
        div()
            .id("inbox-panel")
            .size_full()
            .flex()
            .flex_col()
            .when_some(message, |d, m| d.child(ui::empty_hint(m).debug_selector(|| "inbox-panel-error".into())))
            .child(div().id("inbox-panel-rows").flex_1().min_h_0().overflow_y_scroll().pb(z(8.0)).when(stale, |d| d.opacity(0.55)).children(rows))
            .when_some(empty, |d, t| d.child(ui::empty_hint(t).debug_selector(|| "inbox-panel-empty".into())))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{InboxEntry, InboxPanel, Listing, MachineEntry, PanelRow, SheetEntry, rows};
    use gpui::AppContext as _;
    use serde_json::Value;

    fn inbox(machine: &str, sheet: &str, node: &str, title: &str, folder: Option<&str>, unread: u64) -> InboxEntry {
        InboxEntry { id: format!("{machine}/{sheet}/{node}"), machine: machine.into(), sheet: sheet.into(), title: title.into(), folder: folder.map(str::to_owned), unread }
    }

    fn machine(name: &str, state: &str, error: Option<&str>) -> MachineEntry {
        MachineEntry { name: name.into(), state: state.into(), error: error.map(str::to_owned) }
    }

    fn sheet(machine: &str, id: &str, name: &str, error: Option<&str>) -> SheetEntry {
        SheetEntry { id: id.into(), machine: machine.into(), name: name.into(), error: error.map(str::to_owned) }
    }

    fn listing() -> Listing {
        Listing {
            machines: vec![machine("local", "connected", None), machine("box", "connected", None), machine("gone", "offline", Some("ssh timed out"))],
            sheets: vec![sheet("local", "work", "Work", None), sheet("local", "bad", "bad", Some("wire to nowhere")), sheet("box", "work", "Work", None)],
            inboxes: vec![
                inbox("local", "work", "review", "Review me", Some("Pull requests"), 3),
                inbox("local", "work", "mine", "Mine", None, 0),
                inbox("local", "work", "team", "Team", Some("Pull requests"), 120),
                inbox("box", "work", "mine", "Mine", None, 4),
            ],
        }
    }

    #[test]
    fn the_daemons_list_reads_into_entries() {
        // Raw JSON: a json! literal this deep passes the macro recursion limit of the test harness.
        let reply: Value = serde_json::from_str(r#"{"machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "offline", "error": "down"}], "sheets": [{"id": "work", "machine": "local", "name": "", "error": "bad"}], "inboxes": [{"id": "local/work/a", "machine": "local", "sheet": "work", "node": "a", "title": "", "folder": null, "unread": 2}]}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!(listing.machines, [machine("local", "connected", None), machine("box", "offline", Some("down"))]);
        assert_eq!(listing.sheets, [sheet("local", "work", "work", Some("bad"))]);
        assert_eq!(listing.inboxes, [inbox("local", "work", "a", "a", None, 2)]);
        assert_eq!(listing.sheet_ids(), ["local/work"]);
    }

    #[test]
    fn the_panel_groups_by_machine_then_sheet_then_folder() {
        let rows = rows(&listing());
        let at = |row: &PanelRow| match row {
            PanelRow::Machine { name, .. } => format!("machine {name}"),
            PanelRow::Sheet { name, .. } => format!("sheet {name}"),
            PanelRow::Folder(name) => format!("folder {name}"),
            PanelRow::Inbox { id, depth, .. } => format!("{depth} {id}"),
        };
        let shown: Vec<String> = rows.iter().map(at).collect();
        assert_eq!(
            shown,
            ["machine local", "sheet Work", "2 local/work/mine", "folder Pull requests", "3 local/work/review", "3 local/work/team", "sheet bad", "machine box", "sheet Work", "2 box/work/mine", "machine gone"]
        );
        assert!(matches!(&rows[6], PanelRow::Sheet { error: Some(e), .. } if e == "wire to nowhere"), "a sheet's error shows under its heading");
    }

    #[test]
    fn only_the_machine_that_does_not_answer_says_so() {
        let problems: Vec<Option<String>> = rows(&listing()).into_iter().filter_map(|r| if let PanelRow::Machine { problem, .. } = r { Some(problem) } else { None }).collect();
        assert_eq!(problems, [None, None, Some("Inbox on gone is not reachable: ssh timed out".to_owned())]);
        assert_eq!(machine("box", "offline", None).problem().as_deref(), Some("Inbox on box is not reachable: offline"));
        assert_eq!(machine("local", "connected", None).problem(), None);
    }

    #[test]
    fn the_heading_counts_every_unread_item() {
        assert_eq!(listing().total_unread(), 127);
        assert_eq!(Listing::default().total_unread(), 0);
    }

    #[gpui::test]
    fn a_failed_read_says_so_and_keeps_the_last_list(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(listing()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-row-local/work/mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-row-box/work/mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-error").is_none());
        panel.update(visual, |p, cx| p.apply(Err("connection refused".into()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-error").is_some(), "the message shows");
        assert!(visual.debug_bounds("inbox-panel-row-local/work/mine").is_some(), "the last list stays");
        panel.read_with(visual, |p, _| {
            assert_eq!(p.unreachable_text().as_deref(), Some("Inbox is not reachable: connection refused"));
            assert_eq!(p.default_inbox().as_deref(), Some("local/work/mine"), "the first inbox in the panel's order");
        });
    }
}
