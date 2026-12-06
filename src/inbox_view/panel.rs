//! The inbox section of Code's sidebar: the sheets of the home machine as group headings, the
//! folders a sheet gives its inboxes, then the inboxes with their unread counts. The window draws
//! the section heading (so it looks like the others) and this draws the rows under it.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::{params, unread_label};
use crate::daemon;
use crate::run_view::text;
use crate::settings::{color as c, z};
use crate::ui;

const ROW_HEIGHT: f32 = 30.0;
const INDENT: f32 = 14.0;

#[derive(Clone, Debug, PartialEq)]
pub struct SheetEntry {
    pub id: String,
    pub name: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxEntry {
    pub id: String,
    pub sheet: String,
    pub title: String,
    pub folder: Option<String>,
    pub unread: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub machine: String,
    pub sheets: Vec<SheetEntry>,
    pub inboxes: Vec<InboxEntry>,
}

impl Listing {
    pub fn from_reply(reply: &Value) -> Listing {
        let non_empty = |v: &Value, key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Listing {
            machine: text(reply, "machine").to_owned(),
            sheets: reply["sheets"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| SheetEntry { id: text(s, "id").to_owned(), name: non_empty(s, "name").unwrap_or_else(|| text(s, "id").to_owned()), error: non_empty(s, "error") })
                .collect(),
            inboxes: reply["inboxes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| InboxEntry {
                    id: text(i, "id").to_owned(),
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelRow {
    Sheet { name: String, error: Option<String> },
    Folder(String),
    Inbox { id: String, title: String, unread: u64, depth: usize },
}

/// The rows top to bottom: per sheet its heading, the inboxes with no folder, then each folder with its inboxes.
pub fn rows(listing: &Listing) -> Vec<PanelRow> {
    let mut out = Vec::new();
    for sheet in &listing.sheets {
        out.push(PanelRow::Sheet { name: sheet.name.clone(), error: sheet.error.clone() });
        let mine: Vec<&InboxEntry> = listing.inboxes.iter().filter(|i| i.sheet == sheet.id).collect();
        let inbox = |i: &InboxEntry, depth| PanelRow::Inbox { id: i.id.clone(), title: i.title.clone(), unread: i.unread, depth };
        out.extend(mine.iter().filter(|i| i.folder.is_none()).map(|i| inbox(i, 1)));
        let mut folders: Vec<&str> = Vec::new();
        for folder in mine.iter().filter_map(|i| i.folder.as_deref()) {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        for folder in folders {
            out.push(PanelRow::Folder(folder.to_owned()));
            out.extend(mine.iter().filter(|i| i.folder.as_deref() == Some(folder)).map(|i| inbox(i, 2)));
        }
    }
    out
}

pub enum PanelEvent {
    Open { machine: String, inbox: String },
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
            let result = cx.background_executor().spawn(async { daemon::call("inbox.list", params(None, json!({}))) }).await;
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

    pub fn machine(&self) -> Option<&str> {
        self.listing.as_ref().map(|l| l.machine.as_str()).filter(|m| !m.is_empty())
    }

    pub fn title_of(&self, inbox: &str) -> Option<String> {
        self.listing.as_ref()?.inboxes.iter().find(|i| i.id == inbox).map(|i| i.title.clone())
    }

    fn unreachable_text(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        Some(match self.machine() {
            Some(machine) => format!("Inbox on {machine} is not reachable: {error}"),
            None => format!("Inbox is not reachable: {error}"),
        })
    }

    fn row(&self, row: PanelRow, cx: &mut Context<Self>) -> AnyElement {
        match row {
            PanelRow::Sheet { name, error } => div()
                .flex()
                .flex_col()
                .flex_none()
                .px(z(16.0))
                .pt(z(8.0))
                .pb(z(2.0))
                .child(ui::section_label(name))
                .when_some(error, |d, e| d.child(div().text_size(z(11.5)).line_height(z(16.0)).text_color(c("dim")).opacity(0.8).whitespace_normal().child(e)))
                .into_any_element(),
            PanelRow::Folder(name) => div().flex_none().h(z(24.0)).flex().items_center().pl(z(16.0 + INDENT)).pr(z(12.0)).text_size(z(12.0)).text_color(c("muted")).child(div().truncate().child(name)).into_any_element(),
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
                    let machine = this.machine().unwrap_or("local").to_owned();
                    this.selected = Some(open.clone());
                    cx.emit(PanelEvent::Open { machine, inbox: open.clone() });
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
        let empty = self.listing.as_ref().is_some_and(|l| l.sheets.is_empty() && l.inboxes.is_empty()).then_some("No inboxes yet. A sheet is a YAML file in the inbox folder of the home machine's config.");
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
    use super::{InboxEntry, InboxPanel, Listing, PanelRow, SheetEntry, rows};
    use serde_json::Value;

    fn inbox(id: &str, title: &str, folder: Option<&str>, unread: u64) -> InboxEntry {
        InboxEntry { id: id.into(), sheet: "work".into(), title: title.into(), folder: folder.map(str::to_owned), unread }
    }

    fn listing() -> Listing {
        let sheet = |id: &str, error: Option<&str>| SheetEntry { id: id.into(), name: id.into(), error: error.map(str::to_owned) };
        Listing {
            machine: "box".into(),
            sheets: vec![SheetEntry { name: "Work".into(), ..sheet("work", None) }, sheet("bad", Some("wire to nowhere"))],
            inboxes: vec![inbox("work/review", "Review me", Some("Pull requests"), 3), inbox("work/mine", "Mine", None, 0), inbox("work/team", "Team", Some("Pull requests"), 120)],
        }
    }

    #[test]
    fn the_daemons_list_reads_into_entries() {
        // Raw JSON: a json! literal this deep passes the macro recursion limit of the test harness.
        let reply: Value = serde_json::from_str(r#"{"machine": "box", "sheets": [{"id": "work", "name": "", "error": "bad"}], "inboxes": [{"id": "work/a", "sheet": "work", "node": "a", "title": "", "folder": null, "unread": 2}]}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!(listing.sheets, [SheetEntry { id: "work".into(), name: "work".into(), error: Some("bad".into()) }]);
        assert_eq!(listing.inboxes, [InboxEntry { id: "work/a".into(), sheet: "work".into(), title: "a".into(), folder: None, unread: 2 }]);
    }

    #[test]
    fn the_panel_lists_sheets_then_loose_inboxes_then_folders() {
        let rows = rows(&listing());
        let at = |i: usize| match &rows[i] {
            PanelRow::Sheet { name, .. } => format!("sheet {name}"),
            PanelRow::Folder(name) => format!("folder {name}"),
            PanelRow::Inbox { title, depth, .. } => format!("{depth} {title}"),
        };
        let shown: Vec<String> = (0..rows.len()).map(at).collect();
        assert_eq!(shown, ["sheet Work", "1 Mine", "folder Pull requests", "2 Review me", "2 Team", "sheet bad"]);
        assert!(matches!(&rows[5], PanelRow::Sheet { error: Some(e), .. } if e == "wire to nowhere"), "a sheet's error shows under its heading");
    }

    #[test]
    fn the_heading_counts_every_unread_item() {
        assert_eq!(listing().total_unread(), 123);
        assert_eq!(Listing::default().total_unread(), 0);
    }

    #[gpui::test]
    fn an_unreachable_home_says_so_and_keeps_the_last_list(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(listing()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-row-work/mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-error").is_none());
        panel.update(visual, |p, cx| p.apply(Err("connection refused".into()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-error").is_some(), "the message shows");
        assert!(visual.debug_bounds("inbox-panel-row-work/mine").is_some(), "the last list stays");
        panel.read_with(visual, |p, _| {
            assert_eq!(p.unreachable_text().as_deref(), Some("Inbox on box is not reachable: connection refused"));
            assert_eq!(p.default_inbox().as_deref(), Some("work/mine"), "the first inbox in the panel's order");
        });
    }
}
