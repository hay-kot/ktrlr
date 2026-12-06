//! The inbox section of Code's sidebar: each machine as a group, under it the sheets as headings, the
//! folders a sheet gives its inboxes, then the inboxes with their unread counts. The window draws the
//! section heading (so it looks like the others) and this draws the rows under it.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::unread_label;
use crate::daemon;
use crate::sessions::filter::{Filter, InboxFacts, Kind};
use crate::new_session::machine_label;
use crate::run_view::text;
use crate::settings::{color as c, z};
use crate::ui;

const TAG: &[u8] = include_bytes!("../../assets/sessions/tag.svg");
const ROW_HEIGHT: f32 = 30.0;
const INDENT: f32 = 14.0;

#[derive(Clone, Debug, PartialEq)]
pub struct MachineEntry {
    pub name: String,
    pub state: String,
    pub error: Option<String>,
}

impl MachineEntry {
    /// Why the machine gave no live rows, for the connection strip. None while it answers.
    pub fn problem(&self) -> Option<String> {
        if self.error.is_none() && self.state == "connected" {
            return None;
        }
        Some(self.error.clone().unwrap_or_else(|| self.state.replace('_', " ")))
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
    pub tags: Vec<String>,
    pub folder_tags: Vec<String>,
}

impl InboxEntry {
    /// The inbox's own tags, then its folder's that it does not repeat: what `tag:` matches.
    pub fn all_tags(&self) -> Vec<String> {
        let mut all = self.tags.clone();
        for tag in &self.folder_tags {
            if !all.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                all.push(tag.clone());
            }
        }
        all
    }

    fn passes(&self, filter: &Filter) -> bool {
        filter.matches_inbox(&self.machine, &self.all_tags(), &self.title)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderEntry {
    /// `<machine>/<sheet>/<folder>`, the id `tag.edit` takes.
    pub id: String,
    pub machine: String,
    pub sheet: String,
    pub name: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub machines: Vec<MachineEntry>,
    pub sheets: Vec<SheetEntry>,
    pub inboxes: Vec<InboxEntry>,
    pub folders: Vec<FolderEntry>,
}

impl Listing {
    pub fn from_reply(reply: &Value) -> Listing {
        let non_empty = |v: &Value, key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let list = |key: &str| reply[key].as_array().into_iter().flatten().collect::<Vec<_>>();
        let tags = |v: &Value| crate::session_tags::tags_of(&v["tags"]);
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
                    tags: tags(i),
                    folder_tags: crate::session_tags::tags_of(&i["folder_tags"]),
                })
                .collect(),
            folders: list("folders").into_iter().map(|f| FolderEntry { id: text(f, "id").to_owned(), machine: text(f, "machine").to_owned(), sheet: text(f, "sheet").to_owned(), name: text(f, "name").to_owned(), tags: tags(f) }).collect(),
        }
    }

    /// The connection strip's lines, one per machine that gives no live rows.
    pub fn strip_lines(&self) -> Vec<String> {
        self.machines.iter().filter_map(|m| m.problem().map(|why| ui::connection_strip::line(&machine_label(&m.name), &why))).collect()
    }

    /// The unread items of the inboxes `filter` lets through.
    pub fn total_unread(&self, filter: &Filter) -> u64 {
        self.inboxes.iter().filter(|i| i.passes(filter)).map(|i| i.unread).sum()
    }

    /// Every inbox, for the Filter dropdown's counts: whatever the filter says now.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.inboxes.iter().map(|i| InboxFacts { machine: i.machine.clone(), tags: i.all_tags() }).collect()
    }

    /// The tags on every inbox and folder, each once, for tag suggestions.
    fn known_tags(&self) -> Vec<String> {
        let mut known: Vec<String> = Vec::new();
        for tag in self.inboxes.iter().flat_map(|i| i.tags.iter()).chain(self.folders.iter().flat_map(|f| f.tags.iter())) {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(tag)) {
                known.push(tag.clone());
            }
        }
        known
    }

    /// Every sheet as `<machine>/<sheet>`, the target `inbox.refresh` takes.
    pub fn sheet_ids(&self) -> Vec<String> {
        self.sheets.iter().map(|s| format!("{}/{}", s.machine, s.id)).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelRow {
    /// `unreachable` dims the heading; the reason is in the connection strip.
    Machine { name: String, unreachable: bool },
    /// `id` is `<machine>/<sheet>`, which `flow.open` takes.
    Sheet { id: String, name: String, error: Option<String> },
    Folder { name: String, id: Option<String>, tags: Vec<String> },
    Inbox { id: String, title: String, unread: u64, depth: usize, tags: Vec<String> },
}

/// The rows top to bottom: per machine its heading, then per sheet its heading, the inboxes with no
/// folder, then each folder with its inboxes. A machine with rows that `machines` does not list still shows.
///
/// With a filter, only the inboxes it matches show, and a heading with none of them left goes too. A problem
/// (an unreachable machine, a sheet that does not read) stays while its machine and the inbox kind pass,
/// because hiding it would hide why an inbox is missing.
pub fn rows(listing: &Listing, filter: &Filter) -> Vec<PanelRow> {
    let filtering = !filter.is_empty();
    let problems_show = |machine: &str| filter.shows(Kind::Inbox) && filter.shows_machine(Some(machine));
    let mut names: Vec<&str> = listing.machines.iter().map(|m| m.name.as_str()).collect();
    for machine in listing.sheets.iter().map(|s| s.machine.as_str()).chain(listing.inboxes.iter().map(|i| i.machine.as_str())) {
        if !names.contains(&machine) {
            names.push(machine);
        }
    }
    let mut out = Vec::new();
    for name in names {
        let problem = listing.machines.iter().find(|m| m.name == name).and_then(MachineEntry::problem);
        let unreachable = problem.is_some();
        let has_match = listing.inboxes.iter().any(|i| i.machine == name && i.passes(filter));
        let sheet_problems = listing.sheets.iter().any(|s| s.machine == name && s.error.is_some());
        if filtering && !has_match && !((problem.is_some() || sheet_problems) && problems_show(name)) {
            continue;
        }
        out.push(PanelRow::Machine { name: name.to_owned(), unreachable });
        for sheet in listing.sheets.iter().filter(|s| s.machine == name) {
            let mine: Vec<&InboxEntry> = listing.inboxes.iter().filter(|i| i.machine == name && i.sheet == sheet.id && i.passes(filter)).collect();
            if filtering && mine.is_empty() && !(sheet.error.is_some() && problems_show(name)) {
                continue;
            }
            out.push(PanelRow::Sheet { id: format!("{name}/{}", sheet.id), name: sheet.name.clone(), error: sheet.error.clone() });
            let inbox = |i: &InboxEntry, depth| PanelRow::Inbox { id: i.id.clone(), title: i.title.clone(), unread: i.unread, depth, tags: i.all_tags() };
            out.extend(mine.iter().filter(|i| i.folder.is_none()).map(|i| inbox(i, 2)));
            let mut folders: Vec<&str> = Vec::new();
            for folder in mine.iter().filter_map(|i| i.folder.as_deref()) {
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
            }
            for folder in folders {
                let entry = listing.folders.iter().find(|f| f.machine == name && f.sheet == sheet.id && f.name == folder);
                out.push(PanelRow::Folder { name: folder.to_owned(), id: entry.map(|f| f.id.clone()), tags: entry.map(|f| f.tags.clone()).unwrap_or_default() });
                out.extend(mine.iter().filter(|i| i.folder.as_deref() == Some(folder)).map(|i| inbox(i, 3)));
            }
        }
    }
    out
}

pub enum PanelEvent {
    Open { inbox: String },
    /// A click on a sheet's heading: its flow, by `<machine>/<sheet>`.
    OpenSheet { sheet: String },
    /// A right-click on an inbox (`kind` "inbox") or a folder heading ("folder"), by the id `tag.edit` takes.
    Menu { kind: &'static str, id: String },
}

impl EventEmitter<PanelEvent> for InboxPanel {}

pub struct InboxPanel {
    listing: Option<Listing>,
    filter: Filter,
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
        let panel = InboxPanel { listing: None, filter: Filter::default(), error: None, selected: None, events_seen: daemon::inbox_changes(), _watch: watch };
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
                daemon::set_inbox_tags(listing.known_tags());
                self.listing = Some(listing);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    pub fn total_unread(&self) -> u64 {
        self.listing.as_ref().map_or(0, |l| l.total_unread(&self.filter))
    }

    /// The Code tab's filter, which decides which inboxes the panel lists.
    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// Every inbox as the Filter dropdown counts it.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.listing.as_ref().map(Listing::facts).unwrap_or_default()
    }

    /// An inbox's or a folder's tags now, for the Edit dialog.
    pub fn tags_of(&self, kind: &str, id: &str) -> Vec<String> {
        let Some(listing) = &self.listing else { return Vec::new() };
        match kind {
            "folder" => listing.folders.iter().find(|f| f.id == id).map(|f| f.tags.clone()).unwrap_or_default(),
            _ => listing.inboxes.iter().find(|i| i.id == id).map(|i| i.tags.clone()).unwrap_or_default(),
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, inbox: Option<String>, cx: &mut Context<Self>) {
        self.selected = inbox;
        cx.notify();
    }

    /// The inbox `inbox.open` shows without a name: the selected one, else the first in the panel's order.
    pub fn default_inbox(&self) -> Option<String> {
        let listing = self.listing.as_ref()?;
        self.selected.clone().filter(|id| listing.inboxes.iter().any(|i| &i.id == id)).or_else(|| {
            rows(listing, &self.filter).into_iter().find_map(|row| match row {
                PanelRow::Inbox { id, .. } => Some(id),
                _ => None,
            })
        })
    }

    /// The sheets of every machine, as `<machine>/<sheet>`.
    pub fn sheet_ids(&self) -> Vec<String> {
        self.listing.as_ref().map(Listing::sheet_ids).unwrap_or_default()
    }

    /// A sheet's name from the listing, for `<machine>/<sheet>`.
    pub fn sheet_name_of(&self, sheet: &str) -> Option<String> {
        self.listing.as_ref()?.sheets.iter().find(|s| format!("{}/{}", s.machine, s.id) == sheet).map(|s| s.name.clone()).filter(|n| !n.is_empty())
    }

    pub fn title_of(&self, inbox: &str) -> Option<String> {
        self.listing.as_ref()?.inboxes.iter().find(|i| i.id == inbox).map(|i| i.title.clone())
    }

    /// The strip's lines: the machines that do not answer, or the whole call's failure when no machine answered.
    fn strip_lines(&self) -> Vec<String> {
        if let Some(error) = &self.error {
            return vec![ui::connection_strip::line("Inbox", error)];
        }
        self.listing.as_ref().map(Listing::strip_lines).unwrap_or_default()
    }

    fn row(&self, row: PanelRow, cx: &mut Context<Self>) -> AnyElement {
        match row {
            PanelRow::Machine { name, unreachable } => div()
                .flex()
                .flex_col()
                .flex_none()
                .px(z(16.0))
                .pt(z(10.0))
                .pb(z(2.0))
                .child(div().text_size(z(12.5)).text_color(if unreachable { c("dim") } else { c("foreground") }).child(machine_label(&name).to_owned()))
                .into_any_element(),
            PanelRow::Sheet { id, name, error } => div()
                .id(SharedString::from(format!("inbox-panel-sheet-{id}")))
                .flex()
                .flex_col()
                .flex_none()
                .pl(z(16.0 + INDENT))
                .pr(z(16.0))
                .pt(z(6.0))
                .pb(z(2.0))
                .cursor_pointer()
                .hover(|s| s.bg(c("row_step")))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PanelEvent::OpenSheet { sheet: id.clone() })))
                .child(ui::section_label(name))
                .when_some(error, |d, e| d.child(div().text_size(z(11.5)).line_height(z(16.0)).text_color(c("dim")).opacity(0.8).whitespace_normal().child(e)))
                .into_any_element(),
            PanelRow::Folder { name, id, tags } => {
                let selector = format!("inbox-panel-folder-{}", id.as_deref().unwrap_or(&name));
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex_none()
                    .h(z(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .pl(z(16.0 + INDENT * 2.0))
                    .pr(z(14.0))
                    .text_size(z(12.0))
                    .text_color(c("muted"))
                    .when_some(id, |d, id| {
                        d.on_mouse_down(MouseButton::Right, cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(PanelEvent::Menu { kind: "folder", id: id.clone() });
                        }))
                    })
                    .child(ui::icon(ui::Icon::Folder, ui::sidebar_icons::ROW_ICON, c("dim")))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(tag_slot(&tags))
                    .into_any_element()
            }
            PanelRow::Inbox { id, title, unread, depth, tags } => {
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
                let menu = id.clone();
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(open.clone());
                    cx.emit(PanelEvent::Open { inbox: open.clone() });
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(PanelEvent::Menu { kind: "inbox", id: menu.clone() });
                }))
                .child(ui::icon(ui::Icon::Inbox, ui::sidebar_icons::ROW_ICON, c("dim")))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(tag_slot(&tags))
                .child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(unread_label(unread)))
                .into_any_element()
            }
        }
    }
}

/// The tag glyph's slot, as a session row has it: it keeps its width while the item has no tags, so a row does not shift when the first one is added.
fn tag_slot(tags: &[String]) -> impl IntoElement {
    let mark = crate::session_tags::tag_mark(tags);
    div()
        .id("inbox-panel-tags")
        .flex_none()
        .size(z(ui::sidebar_icons::ROW_ICON))
        .opacity(if mark.shown { 1.0 } else { 0.0 })
        .when_some(mark.tooltip, |d, text| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(text.clone().into())).into()))
        .child(svg().data(TAG).size(z(ui::sidebar_icons::ROW_ICON)).flex_none().text_color(c("dim")))
}

impl Render for InboxPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.listing.as_ref().map(|l| rows(l, &self.filter)).unwrap_or_default();
        let filtered_out = self.listing.is_some() && !self.filter.is_empty() && !rows.iter().any(|r| matches!(r, PanelRow::Inbox { .. }));
        let empty = if filtered_out {
            Some("No inbox matches the filter.")
        } else {
            self.listing.as_ref().is_some_and(|l| l.sheets.is_empty() && l.inboxes.is_empty() && l.strip_lines().is_empty()).then_some("No inboxes yet. A sheet is a YAML file in the inbox folder of a machine's config.")
        };
        let stale = self.error.is_some();
        let lines = self.strip_lines();
        let rows: Vec<AnyElement> = rows.into_iter().map(|r| self.row(r, cx)).collect();
        div()
            .id("inbox-panel")
            .size_full()
            .flex()
            .flex_col()
            .child(div().id("inbox-panel-rows").flex_1().min_h_0().overflow_y_scroll().pb(z(8.0)).when(stale, |d| d.opacity(0.55)).children(rows))
            .when_some(empty, |d, t| d.child(ui::empty_hint(t).debug_selector(|| "inbox-panel-empty".into())))
            .children(ui::connection_strip::strip("inbox-panel-error", lines))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{FolderEntry, InboxEntry, InboxPanel, Listing, MachineEntry, PanelRow, SheetEntry, rows};
    use crate::sessions::filter::Filter;
    use gpui::AppContext as _;
    use serde_json::Value;

    fn inbox(machine: &str, sheet: &str, node: &str, title: &str, folder: Option<&str>, unread: u64) -> InboxEntry {
        InboxEntry { id: format!("{machine}/{sheet}/{node}"), machine: machine.into(), sheet: sheet.into(), title: title.into(), folder: folder.map(str::to_owned), unread, tags: Vec::new(), folder_tags: Vec::new() }
    }

    fn tagged(mut entry: InboxEntry, own: &[&str], folder: &[&str]) -> InboxEntry {
        entry.tags = own.iter().map(|t| (*t).to_owned()).collect();
        entry.folder_tags = folder.iter().map(|t| (*t).to_owned()).collect();
        entry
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
            folders: vec![FolderEntry { id: "local/work/Pull requests".into(), machine: "local".into(), sheet: "work".into(), name: "Pull requests".into(), tags: Vec::new() }],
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
        assert!(listing.folders.is_empty());
        assert_eq!(listing.sheet_ids(), ["local/work"]);
    }

    #[test]
    fn the_panel_groups_by_machine_then_sheet_then_folder() {
        let rows = rows(&listing(), &Filter::default());
        let at = |row: &PanelRow| match row {
            PanelRow::Machine { name, .. } => format!("machine {name}"),
            PanelRow::Sheet { name, .. } => format!("sheet {name}"),
            PanelRow::Folder { name, .. } => format!("folder {name}"),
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
    fn tags_and_folders_read_from_the_list() {
        let reply: Value = serde_json::from_str(r#"{"machines": [], "sheets": [{"id": "work", "machine": "local", "name": "Work"}], "inboxes": [{"id": "local/work/a", "machine": "local", "sheet": "work", "node": "a", "title": "A", "folder": "PRs", "unread": 0, "tags": ["work"], "folder_tags": ["Work", "mail"]}], "folders": [{"id": "local/work/PRs", "machine": "local", "sheet": "work", "name": "PRs", "tags": ["Work", "mail"]}]}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!(listing.inboxes[0].all_tags(), ["work", "mail"], "its own tags, then its folder's that it does not repeat");
        assert_eq!(listing.folders, [FolderEntry { id: "local/work/PRs".into(), machine: "local".into(), sheet: "work".into(), name: "PRs".into(), tags: vec!["Work".into(), "mail".into()] }]);
        assert_eq!(listing.known_tags(), ["work", "mail"]);
        let shown = rows(&listing, &Filter::default());
        // machine, sheet, folder, inbox
        assert!(matches!(&shown[2], PanelRow::Folder { id: Some(id), tags, .. } if id == "local/work/PRs" && tags.len() == 2), "{shown:?}");
        assert!(matches!(&shown[3], PanelRow::Inbox { tags, .. } if tags == &["work", "mail"]), "{shown:?}");
    }

    fn at(row: &PanelRow) -> String {
        match row {
            PanelRow::Machine { name, .. } => format!("machine {name}"),
            PanelRow::Sheet { name, .. } => format!("sheet {name}"),
            PanelRow::Folder { name, .. } => format!("folder {name}"),
            PanelRow::Inbox { id, .. } => id.clone(),
        }
    }

    #[test]
    fn the_filter_keeps_the_inboxes_it_matches_and_drops_headings_with_none_left() {
        let mut l = listing();
        l.inboxes[0] = tagged(l.inboxes[0].clone(), &[], &["work"]);
        l.inboxes[3] = tagged(l.inboxes[3].clone(), &["work"], &[]);
        l.folders[0].tags = vec!["work".into()];
        let shown = |q: &str| rows(&l, &Filter::parse(q)).iter().map(at).collect::<Vec<_>>();
        assert_eq!(shown("tag:work machine:local"), ["machine local", "sheet Work", "folder Pull requests", "local/work/review", "sheet bad"], "a folder's tag reaches its inboxes, and Mine and Team drop");
        assert_eq!(shown("tag:work kind:inbox"), ["machine local", "sheet Work", "folder Pull requests", "local/work/review", "sheet bad", "machine box", "sheet Work", "box/work/mine", "machine gone"]);
        assert_eq!(shown("tag:work machine:box"), ["machine box", "sheet Work", "box/work/mine"]);
        assert_eq!(shown("tag:nothing"), ["machine local", "sheet bad", "machine gone"], "only the problems stay when nothing matches");
        assert!(shown("kind:session").is_empty(), "a filter that leaves out the inbox kind hides every heading, problems too");
        assert_eq!(shown("review"), ["machine local", "sheet Work", "folder Pull requests", "local/work/review", "sheet bad", "machine gone"], "words match titles");
    }

    #[test]
    fn the_heading_counts_only_the_unread_items_the_filter_shows() {
        let l = listing();
        assert_eq!(l.total_unread(&Filter::parse("machine:box")), 4);
        assert_eq!(l.total_unread(&Filter::parse("team")), 120);
    }

    #[test]
    fn only_the_machine_that_does_not_answer_says_so() {
        let unreachable: Vec<bool> = rows(&listing(), &Filter::default()).into_iter().filter_map(|r| if let PanelRow::Machine { unreachable, .. } = r { Some(unreachable) } else { None }).collect();
        assert_eq!(unreachable, [false, false, true], "the heading carries no error text, only that it is down");
        assert_eq!(listing().strip_lines(), ["Couldn't connect to gone: ssh timed out"], "the strip names the machine that does not answer");
        assert_eq!(machine("box", "offline", None).problem().as_deref(), Some("offline"));
        assert_eq!(machine("local", "connected", None).problem(), None);
    }

    #[test]
    fn the_heading_counts_every_unread_item() {
        assert_eq!(listing().total_unread(&Filter::default()), 127);
        assert_eq!(Listing::default().total_unread(&Filter::default()), 0);
    }

    #[gpui::test]
    fn a_failed_read_says_so_and_keeps_the_last_list(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        let mut healthy = listing();
        healthy.machines.pop();
        panel.update(visual, |p, cx| p.apply(Ok(healthy), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-row-local/work/mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-row-box/work/mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-error").is_none());
        panel.update(visual, |p, cx| p.apply(Err("connection refused".into()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-error").is_some(), "the message shows");
        assert!(visual.debug_bounds("inbox-panel-row-local/work/mine").is_some(), "the last list stays");
        panel.read_with(visual, |p, _| {
            assert_eq!(p.strip_lines(), ["Couldn't connect to Inbox: connection refused"]);
            assert_eq!(p.default_inbox().as_deref(), Some("local/work/mine"), "the first inbox in the panel's order");
        });
    }
}
