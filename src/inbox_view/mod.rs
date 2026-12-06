//! The inbox: a sidebar panel that lists the inboxes of every machine's sheets (`panel`) and a
//! view tab per inbox (`{ "view": "inbox", "props": { "inbox": "<machine>/<sheet>/<node>" } }`) with its items and
//! the selected item's detail. The daemon owns everything: both only read through `inbox.*` ops
//! and read again when an `inbox.*` event moves `daemon::inbox_changes`.

pub mod panel;

use std::collections::HashSet;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::run_view::text;
use crate::settings::{self, color as c, z};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, Tone, time};

const LIST: Spec = Spec { key: "inbox.list", side: Side::Left, default: Size::Px(ui::shell::SIDEBAR), min: 180.0, max_share: 0.6 };

pub const VIEW: &str = "inbox";
/// The sidebar section id of the panel, and the content id its view answers to.
pub const SECTION: &str = "inbox";
pub const PANEL_VIEW: &str = "inbox-panel";

/// How long an inbox stays open before it counts as read: a glance does not clear it.
const SEEN_DWELL: Duration = Duration::from_secs(2);
/// Items one read asks for. Paging comes with the reading keys.
const ITEM_LIMIT: usize = 200;
const ROW_HEIGHT: f32 = 54.0;

/// An inbox is `<machine>/<sheet>/<node>`, as `inbox.list` shows it.
pub fn check_inbox(inbox: &str) -> Result<(), String> {
    let parts: Vec<&str> = inbox.split('/').collect();
    match parts.as_slice() {
        [machine, sheet, node] if !machine.is_empty() && !sheet.is_empty() && !node.is_empty() => Ok(()),
        _ => Err(format!("inbox {inbox:?} is <machine>/<sheet>/<node>, as `ktrl inbox list` shows it")),
    }
}

/// A count as the panel shows it: nothing at zero, `99+` past two digits.
pub fn unread_label(unread: u64) -> String {
    match unread {
        0 => String::new(),
        1..=99 => unread.to_string(),
        _ => "99+".to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Today,
    Yesterday,
    ThisWeek,
    Older,
}

impl Bucket {
    pub fn label(self) -> &'static str {
        match self {
            Bucket::Today => "Today",
            Bucket::Yesterday => "Yesterday",
            Bucket::ThisWeek => "This week",
            Bucket::Older => "Older",
        }
    }
}

/// The divider an item sits under. `offset_secs` is this computer's zone ahead of UTC, so "today" is the local day.
pub fn bucket(at_ms: i64, now_ms: i64, offset_secs: i64) -> Bucket {
    let day = |ms: i64| (ms.div_euclid(1000) + offset_secs).div_euclid(86_400);
    match day(now_ms) - day(at_ms) {
        ..=0 => Bucket::Today,
        1 => Bucket::Yesterday,
        2..=6 => Bucket::ThisWeek,
        _ => Bucket::Older,
    }
}

/// Item indexes by divider, in the order given (newest first); a divider with no items is left out.
pub fn group_by_day(times_ms: &[i64], now_ms: i64, offset_secs: i64) -> Vec<(Bucket, Vec<usize>)> {
    let mut groups: Vec<(Bucket, Vec<usize>)> = Vec::new();
    for (i, at) in times_ms.iter().enumerate() {
        let b = bucket(*at, now_ms, offset_secs);
        match groups.last_mut() {
            Some((last, items)) if *last == b => items.push(i),
            _ => groups.push((b, vec![i])),
        }
    }
    groups
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub url: String,
    pub kind: String,
    pub state: String,
    pub last_event_at: i64,
    pub unread: bool,
    /// When it was archived, in milliseconds; None while it is open.
    pub archived_at: Option<i64>,
    /// `merged`, `closed` or `manual`.
    pub archived_reason: Option<String>,
    pub payload: Value,
}

/// The quiet badge an archived row wears: why it left the open list.
pub fn archived_badge(reason: Option<&str>) -> &'static str {
    match reason {
        Some("merged") => "Merged",
        Some("closed") => "Closed",
        _ => "Archived",
    }
}

/// One line of the Activity timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub summary: String,
    pub when: String,
    /// What the event did to the item's life: it finished or it came back.
    pub marker: Option<&'static str>,
    /// An `activity` event reads stronger than a `trivial` one.
    pub strong: bool,
}

/// The timeline of `inbox_item.show` events, newest first, as rows.
pub fn timeline(events: &[Value], now_secs: i64) -> Vec<Activity> {
    let mut sorted: Vec<&Value> = events.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e["created_at"].as_i64().unwrap_or(0)));
    sorted
        .into_iter()
        .map(|e| {
            let at = e["created_at"].as_i64().unwrap_or(0).div_euclid(1000);
            Activity {
                summary: text(e, "summary").to_owned(),
                when: time::ago_at(at, now_secs),
                marker: match text(e, "transition") {
                    "entered-terminal" => Some("Finished"),
                    "left-terminal" => Some("Reopened"),
                    _ => None,
                },
                strong: text(e, "attention") == "activity",
            }
        })
        .collect()
}

impl Item {
    fn from_row(row: &Value) -> Option<Item> {
        Some(Item {
            id: row["id"].as_str()?.to_owned(),
            title: text(row, "title").to_owned(),
            url: text(row, "url").to_owned(),
            kind: text(row, "kind").to_owned(),
            state: text(row, "state").to_owned(),
            last_event_at: row["last_event_at"].as_i64().unwrap_or(0),
            // Archived items are never unread, whatever a row says.
            archived_at: row["archived_at"].as_i64(),
            unread: row["unread"].as_bool().unwrap_or(false) && row["archived_at"].is_null(),
            archived_reason: row["archived_reason"].as_str().map(str::to_owned),
            payload: row["payload"].clone(),
        })
    }

    pub fn archived(&self) -> bool {
        self.archived_at.is_some()
    }

    fn reference(&self) -> String {
        match (self.payload["repo"].as_str(), self.payload["num"].as_u64()) {
            (Some(repo), Some(num)) => format!("{repo}#{num}"),
            _ => String::new(),
        }
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "pr" => "Pull request",
        "issue" => "Issue",
        _ => "Item",
    }
}

fn state_tone(state: &str) -> Tone {
    match state {
        "open" => Tone::Success,
        "merged" => Tone::Accent,
        _ => Tone::Neutral,
    }
}

/// The words and tone of the review field the daemon sends, or None when there is nothing to say.
fn review_chip(review: &str) -> Option<(&'static str, Tone)> {
    match review {
        "approved" => Some(("Approved", Tone::Success)),
        "changes_requested" => Some(("Changes requested", Tone::Danger)),
        "review_required" => Some(("Review required", Tone::Accent)),
        "draft" => Some(("Draft", Tone::Neutral)),
        _ => None,
    }
}

fn ci_chip(ci: &str) -> Option<(&'static str, Tone)> {
    match ci {
        "passing" => Some(("CI passing", Tone::Success)),
        "failing" => Some(("CI failing", Tone::Danger)),
        "pending" => Some(("CI pending", Tone::Accent)),
        _ => None,
    }
}

/// What the view asks the window to do: the window owns the command path and its error toasts.
pub enum InboxViewEvent {
    Refresh,
    /// The detail's Archive or Unarchive.
    Archive { item: String, archived: bool },
}

impl EventEmitter<InboxViewEvent> for InboxView {}

struct Loaded {
    title: Option<String>,
    items: Vec<Item>,
}

pub struct InboxView {
    inbox: String,
    title: Option<String>,
    items: Vec<Item>,
    loaded: bool,
    error: Option<String>,
    selected: Option<String>,
    /// The archived items, read when the Archived group first opens, and again on each change after that.
    archived: Vec<Item>,
    archived_open: bool,
    archived_loaded: bool,
    /// The events `inbox_item.show` gave for the item the detail shows.
    events: Option<(String, Vec<Value>)>,
    focus: FocusHandle,
    /// Items that were unread when a read brought them. They keep their mark while the tab is open, although the dwell
    /// marks the inbox seen and the next read says they are read.
    fresh: HashSet<String>,
    events_seen: u64,
    scroll: ScrollHandle,
    list_width: SideWidth,
    _watch: Task<()>,
    _dwell: Option<Task<()>>,
}

impl InboxView {
    pub fn from_props(props: &Value, cx: &mut Context<Self>) -> Self {
        let inbox = props["inbox"].as_str().unwrap_or_default().to_owned();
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
        let mut view = InboxView {
            inbox,
            title: None,
            items: Vec::new(),
            loaded: false,
            error: None,
            selected: None,
            archived: Vec::new(),
            archived_open: false,
            archived_loaded: false,
            events: None,
            focus: cx.focus_handle(),
            fresh: HashSet::new(),
            events_seen: daemon::inbox_changes(),
            scroll: ScrollHandle::new(),
            list_width: SideWidth::load(LIST),
            _watch: watch,
            _dwell: None,
        };
        view.load(cx);
        view.start_dwell(cx);
        view
    }

    pub fn inbox(&self) -> &str {
        &self.inbox
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn item_ids(&self) -> Vec<&str> {
        self.items.iter().map(|i| i.id.as_str()).collect()
    }

    pub fn selected_item(&self) -> Option<&Item> {
        let id = self.selected.as_deref()?;
        self.items.iter().chain(&self.archived).find(|i| i.id == id)
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Takes the reply of a read. A failed read keeps the items it had, faded under the error.
    fn apply(&mut self, result: Result<Loaded, String>, cx: &mut Context<Self>) {
        self.loaded = true;
        match result {
            Ok(loaded) => {
                self.error = None;
                if loaded.title.is_some() {
                    self.title = loaded.title;
                }
                self.fresh.extend(loaded.items.iter().filter(|i| i.unread).map(|i| i.id.clone()));
                self.items = loaded.items;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    fn apply_archived(&mut self, result: Result<Vec<Item>, String>, cx: &mut Context<Self>) {
        if let Ok(items) = result {
            // An item that was archived is not unread any more, even if it showed a mark in the open list.
            self.fresh.retain(|id| !items.iter().any(|i| &i.id == id));
            self.archived = items;
            self.archived_loaded = true;
        }
        cx.notify();
    }

    fn apply_events(&mut self, item: String, result: Result<Vec<Value>, String>, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(item.as_str())
            && let Ok(events) = result
        {
            self.events = Some((item, events));
            cx.notify();
        }
    }

    /// The archived list is needed while its group is open, and while the selected item is not in the open list (it was just archived).
    fn needs_archived(&self) -> bool {
        self.archived_open || self.selected.as_ref().is_some_and(|id| !self.items.iter().any(|i| &i.id == id))
    }

    fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let inbox = self.inbox.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch(&inbox) }).await;
            let _ = this.update(cx, |this, cx| {
                this.apply(result, cx);
                if this.needs_archived() {
                    this.load_archived(cx);
                }
            });
        })
        .detach();
        self.load_events(cx);
    }

    fn load_archived(&self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let inbox = self.inbox.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch_items(&inbox, true) }).await;
            let _ = this.update(cx, |this, cx| this.apply_archived(result, cx));
        })
        .detach();
    }

    fn load_events(&self, cx: &mut Context<Self>) {
        let Some(item) = self.selected.clone().filter(|_| !cfg!(test)) else { return };
        cx.spawn(async move |this, cx| {
            let id = item.clone();
            let result = cx.background_executor().spawn(async move { fetch_events(&id) }).await;
            let _ = this.update(cx, |this, cx| this.apply_events(item, result, cx));
        })
        .detach();
    }

    fn toggle_archived(&mut self, cx: &mut Context<Self>) {
        self.archived_open = !self.archived_open;
        if self.archived_open && !self.archived_loaded {
            self.load_archived(cx);
        }
        cx.notify();
    }

    fn start_dwell(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let inbox = self.inbox.clone();
        self._dwell = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SEEN_DWELL).await;
            let result = cx.background_executor().spawn(async move { daemon::call("inbox.seen", json!({ "inbox": inbox })) }).await;
            if let Err(e) = result {
                tracing::info!("inbox.seen: {}", e.message);
            }
        }));
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.events = None;
        self.load_events(cx);
        cx.notify();
    }

    fn row(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(item.id.as_str());
        let unread = !item.archived() && (item.unread || self.fresh.contains(&item.id));
        let selector = format!("inbox-row-{}", item.id);
        let meta = [item.reference(), text(&item.payload, "author").to_owned()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(10.0))
            .h(z(ROW_HEIGHT))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .cursor_pointer();
        let row = if selected { ui::quiet_selection(row) } else { row.hover(|s| s.bg(c("hover"))) };
        let id = item.id.clone();
        row.on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
            // The mark keeps its width when it is off, so a row does not shift when it reads.
            .child(div().flex_none().size(z(7.0)).rounded_full().when(unread, |d| d.bg(c("accent"))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(z(2.0))
                    .child(div().truncate().text_size(z(13.0)).font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).child(item.title.clone()))
                    .child(div().truncate().text_size(z(11.5)).text_color(c("dim")).child(meta)),
            )
            .child(match item.archived() {
                true => ui::chip(archived_badge(item.archived_reason.as_deref()), None, Tone::Outline),
                false => ui::chip(item.state.clone(), None, state_tone(&item.state)),
            })
            .child(div().flex_none().w(z(28.0)).text_size(z(11.5)).text_color(c("dim")).child(time::ago(text(&item.payload, "updatedAt"))))
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let times: Vec<i64> = self.items.iter().map(|i| i.last_event_at).collect();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let groups = group_by_day(&times, now_ms, time::local_offset_now());
        let mut rows: Vec<AnyElement> = Vec::new();
        for (b, indexes) in groups {
            rows.push(div().flex_none().px(z(14.0)).pt(z(10.0)).pb(z(4.0)).child(ui::section_label(b.label())).into_any_element());
            for i in indexes {
                rows.push(self.row(&self.items[i], cx));
            }
        }
        let empty = (self.loaded && self.items.is_empty() && self.error.is_none()).then_some("Nothing in this inbox yet.");
        let count = self.archived_loaded.then(|| self.archived.len().to_string());
        rows.push(
            div()
                .id("inbox-archived-group")
                .debug_selector(|| "inbox-archived-group".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(z(6.0))
                .h(z(32.0))
                .px(z(14.0))
                .border_b_1()
                .border_color(c("border"))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .child(ui::icon(if self.archived_open { Icon::ChevronDown } else { Icon::ChevronRight }, 11.0, c("dim")))
                .child(div().text_size(z(12.0)).text_color(c("muted")).child("Archived"))
                .child(div().text_size(z(11.5)).text_color(c("dim")).children(count))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_archived(cx)))
                .into_any_element(),
        );
        if self.archived_open {
            rows.extend(self.archived.iter().map(|i| self.row(i, cx)));
        }
        div()
            .id("inbox-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .when(self.error.is_some() && !self.items.is_empty(), |d| d.opacity(0.55))
            .children(rows)
            .when_some(empty, |d, text| d.child(ui::empty_hint(text).debug_selector(|| "inbox-list-empty".into())))
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let title = self.title.clone().unwrap_or_else(|| self.inbox.rsplit('/').next().unwrap_or_default().to_owned());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ui::shell::BAR))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().min_w_0().truncate().text_size(z(13.5)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_1())
            .child(div().debug_selector(|| "inbox-count".into()).flex_none().whitespace_nowrap().text_size(z(11.5)).text_color(c("dim")).child(format!("{} items", self.items.len())))
            .child(
                ui::control("inbox-refresh", false)
                    .debug_selector(|| "inbox-refresh".into())
                    .child(ui::icon(Icon::Retry, 12.0, c("muted")))
                    .child("Refresh")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(InboxViewEvent::Refresh))),
            )
    }

    /// The item's events, newest first. The heading stays while they load, so the pane does not jump.
    fn activity(&self, item: &str) -> Div {
        let events = self.events.as_ref().filter(|(id, _)| id == item).map(|(_, e)| e.as_slice()).unwrap_or_default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let rows = timeline(events, now).into_iter().map(|a| {
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .text_size(z(12.5))
                .child(div().flex_1().min_w_0().when(a.strong, |d| d.text_color(c("foreground")).font_weight(FontWeight::MEDIUM)).when(!a.strong, |d| d.text_color(c("dim"))).child(a.summary))
                .children(a.marker.map(|m| ui::chip(m, None, Tone::Outline)))
                .child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(a.when))
        });
        div().debug_selector(|| "inbox-activity".into()).flex().flex_col().gap(z(6.0)).child(ui::section_label("Activity")).children(rows)
    }

    fn detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.selected_item() else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_none().h(z(ui::shell::BAR)).border_b_1().border_color(c("border")))
                .child(div().debug_selector(|| "inbox-detail-empty".into()).flex_1().min_h_0().child(ui::empty_state("No item selected", Some("Pick one in the list to see its details.".into()))))
                .into_any_element();
        };
        let payload = &item.payload;
        let field = |label: &'static str, value: String| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap(z(12.0))
                    .text_size(z(12.5))
                    .child(div().flex_none().w(z(80.0)).text_color(c("dim")).child(label))
                    .child(div().flex_1().min_w_0().child(value))
            })
        };
        let lines = match (payload["additions"].as_u64(), payload["deletions"].as_u64()) {
            (Some(a), Some(d)) if item.kind == "pr" => Some(
                div()
                    .flex()
                    .gap(z(12.0))
                    .text_size(z(12.5))
                    .child(div().flex_none().w(z(80.0)).text_color(c("dim")).child("Changes"))
                    .child(div().flex().gap(z(8.0)).child(div().text_color(c("working")).child(format!("+{a}"))).child(div().text_color(ui::danger()).child(format!("-{d}")))),
            ),
            _ => None,
        };
        let labels: Vec<String> = payload["labels"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_owned)).collect();
        let url = item.url.clone();
        let can_open = url.starts_with("https://") || url.starts_with("http://");
        let updated = time::local_date_time(text(payload, "updatedAt"));
        div()
            .id("inbox-detail")
            .size_full()
            .overflow_y_scroll()
            .p(z(20.0))
            .flex()
            .flex_col()
            .gap(z(12.0))
            .child(div().text_size(z(16.0)).font_weight(FontWeight::SEMIBOLD).child(item.title.clone()))
            .child(div().text_size(z(12.5)).text_color(c("muted")).child(item.reference()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(z(6.0))
                    .child(ui::chip(kind_label(&item.kind), None, Tone::Outline))
                    .child(ui::chip(item.state.clone(), None, state_tone(&item.state)))
                    .children(review_chip(text(payload, "review")).map(|(label, tone)| ui::chip(label, None, tone)))
                    .children(ci_chip(text(payload, "ci")).map(|(label, tone)| ui::chip(label, None, tone))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(6.0))
                    .children(field("Author", text(payload, "author").to_owned()))
                    .children(field("Branch", text(payload, "branch").to_owned()))
                    .children(lines)
                    .children(field("Updated", updated)),
            )
            .when(!labels.is_empty(), |d| d.child(div().flex().flex_wrap().gap(z(6.0)).children(labels.into_iter().map(|l| ui::chip(l, None, Tone::Outline)))))
            .child(
                div()
                    .flex()
                    .gap(z(8.0))
                    .child(
                        ui::control("inbox-archive", false)
                            .debug_selector(|| "inbox-archive".into())
                            .child(archive_label(item.archived()))
                            .on_click({
                                let (id, archived) = (item.id.clone(), !item.archived());
                                cx.listener(move |_, _, _, cx| cx.emit(InboxViewEvent::Archive { item: id.clone(), archived }))
                            }),
                    )
                    .child(
                    ui::control("inbox-open-url", false)
                        .debug_selector(|| "inbox-open-url".into())
                        .when(!can_open, |d| d.opacity(0.45).cursor_default())
                        .child("Open in browser")
                        .on_click(move |_, _, cx| {
                            if can_open {
                                cx.open_url(&url);
                            }
                        }),
                    ),
            )
            .child(self.activity(&item.id))
            .into_any_element()
    }
}

fn archive_label(archived: bool) -> &'static str {
    if archived { "Unarchive" } else { "Archive" }
}

/// Items newest first: by their last event while open, by when they were archived once archived.
fn fetch_items(inbox: &str, archived: bool) -> Result<Vec<Item>, String> {
    let reply = daemon::call("inbox_item.list", json!({ "inbox": inbox, "limit": ITEM_LIMIT, "archived": archived })).map_err(|e| e.message)?;
    let mut items: Vec<Item> = reply["items"].as_array().into_iter().flatten().filter_map(Item::from_row).collect();
    items.sort_by_key(|i| std::cmp::Reverse(if archived { i.archived_at.unwrap_or(0) } else { i.last_event_at }));
    Ok(items)
}

fn fetch_events(item: &str) -> Result<Vec<Value>, String> {
    let reply = daemon::call("inbox_item.show", json!({ "item": item })).map_err(|e| e.message)?;
    Ok(reply["events"].as_array().cloned().unwrap_or_default())
}

fn fetch(inbox: &str) -> Result<Loaded, String> {
    let items = fetch_items(inbox, false)?;
    let title = daemon::call("inbox.list", json!({})).ok().and_then(|listing| {
        listing["inboxes"].as_array()?.iter().find(|row| row["id"] == inbox).and_then(|row| row["title"].as_str().map(str::to_owned))
    });
    Ok(Loaded { title, items })
}

impl Render for InboxView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone().map(|e| {
            div().flex_none().px(z(14.0)).py(z(8.0)).border_b_1().border_color(c("border")).text_size(z(12.0)).line_height(z(18.0)).text_color(c("dim")).whitespace_normal().child(format!("Inbox is not reachable: {e}"))
        });
        // `e` archives the selected item: the keys apply only while an item is selected. Nothing here takes text.
        let mut keys = KeyContext::default();
        keys.add("View");
        keys.set("view", VIEW);
        div()
            .id("inbox-view")
            .track_focus(&self.focus)
            .when(self.selected.is_some(), |d| d.key_context(keys))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
            .size_full()
            .flex()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.list_width.panel("inbox-list-edge", |v: &mut Self| &mut v.list_width, cx).flex().flex_col().child(self.header(cx)).children(error).child(self.list(cx)))
            .child(div().flex_1().min_w_0().h_full().child(self.detail(cx)))
            .when(self.list_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.list_width, cx)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{Bucket, InboxView, Item, Loaded, archive_label, archived_badge, bucket, check_inbox, ci_chip, group_by_day, review_chip, timeline, unread_label};
    use serde_json::json;

    const DAY: i64 = 86_400_000;

    #[test]
    fn unread_counts_show_nothing_at_zero_and_cap_at_99() {
        assert_eq!(unread_label(0), "");
        assert_eq!(unread_label(7), "7");
        assert_eq!(unread_label(99), "99");
        assert_eq!(unread_label(100), "99+");
    }

    #[test]
    fn dividers_follow_the_local_day_not_a_24_hour_window() {
        // 01:00 local on day 20000 in a zone 2 hours ahead of UTC.
        let offset = 2 * 3600;
        let midnight_local = (20_000 * 86_400 - offset) * 1000;
        let now = midnight_local + 3_600_000;
        assert_eq!(bucket(now, now, offset), Bucket::Today);
        assert_eq!(bucket(midnight_local, now, offset), Bucket::Today, "just after local midnight is today");
        assert_eq!(bucket(midnight_local - 1, now, offset), Bucket::Yesterday, "a second before is yesterday, although it is 1 hour ago");
        assert_eq!(bucket(now - 3 * DAY, now, offset), Bucket::ThisWeek);
        assert_eq!(bucket(now - 6 * DAY, now, offset), Bucket::ThisWeek);
        assert_eq!(bucket(now - 7 * DAY, now, offset), Bucket::Older);
        assert_eq!(bucket(now + DAY, now, offset), Bucket::Today, "a clock that runs ahead does not make a future bucket");
    }

    #[test]
    fn items_group_under_one_divider_each_and_empty_dividers_are_left_out() {
        let now = 10 * DAY + 12 * 3_600_000;
        let times = [now - 1000, now - 2000, now - DAY, now - 9 * DAY, now - 10 * DAY];
        let groups = group_by_day(&times, now, 0);
        assert_eq!(groups, vec![(Bucket::Today, vec![0, 1]), (Bucket::Yesterday, vec![2]), (Bucket::Older, vec![3, 4])]);
        assert!(group_by_day(&[], now, 0).is_empty());
    }

    #[test]
    fn items_read_the_daemons_rows() {
        let row = json!({"id": "local/i-1", "title": "Fix it", "url": "https://x/1", "kind": "pr", "state": "open", "last_event_at": 5, "unread": true, "payload": {"repo": "acme/app", "num": 7}});
        let item = Item::from_row(&row).unwrap();
        assert_eq!((item.reference().as_str(), item.unread, item.last_event_at), ("acme/app#7", true, 5));
        assert!(Item::from_row(&json!({"title": "no id"})).is_none());
        assert_eq!(review_chip("changes_requested").map(|c| c.0), Some("Changes requested"));
        assert!(review_chip("open").is_none() && ci_chip("none").is_none());
    }

    #[test]
    fn an_inbox_id_names_its_machine_sheet_and_node() {
        assert!(check_inbox("local/work/mine").is_ok());
        assert!(check_inbox("work/mine").is_err() && check_inbox("a/b/c/d").is_err() && check_inbox("local//mine").is_err());
    }

    #[test]
    fn an_archived_row_wears_why_it_left_and_is_never_unread() {
        assert_eq!((archived_badge(Some("merged")), archived_badge(Some("closed")), archived_badge(Some("manual")), archived_badge(None)), ("Merged", "Closed", "Archived", "Archived"));
        let row = json!({"id": "local/i-1", "unread": true, "archived_at": 5, "archived_reason": "merged", "payload": {}});
        let item = Item::from_row(&row).unwrap();
        assert!(item.archived() && !item.unread, "an archived item never counts as unread");
        assert_eq!(item.archived_reason.as_deref(), Some("merged"));
        let open = Item::from_row(&json!({"id": "local/i-2", "unread": true, "archived_at": null, "payload": {}})).unwrap();
        assert!(!open.archived() && open.unread);
    }

    #[test]
    fn the_archive_control_flips_its_label_with_the_item() {
        assert_eq!((archive_label(false), archive_label(true)), ("Archive", "Unarchive"));
    }

    #[test]
    fn the_timeline_lists_events_newest_first_marks_transitions_and_reads_activity_stronger() {
        let now = 1_000_000;
        let event = |summary: &str, transition: &str, attention: &str, secs_ago: i64| json!({"kind": "x", "summary": summary, "transition": transition, "attention": attention, "created_at": (now - secs_ago) * 1000});
        let rows = timeline(&[event("Labels changed", "none", "trivial", 7200), event("Merged", "entered-terminal", "activity", 30), event("Reopened", "left-terminal", "activity", 86_400 * 2)], now);
        let summaries: Vec<&str> = rows.iter().map(|r| r.summary.as_str()).collect();
        assert_eq!(summaries, ["Merged", "Labels changed", "Reopened"]);
        assert_eq!(rows.iter().map(|r| r.when.as_str()).collect::<Vec<_>>(), ["now", "2h", "2d"]);
        assert_eq!(rows.iter().map(|r| r.marker).collect::<Vec<_>>(), [Some("Finished"), None, Some("Reopened")]);
        assert_eq!(rows.iter().map(|r| r.strong).collect::<Vec<_>>(), [true, false, true]);
        assert!(timeline(&[], now).is_empty());
    }

    #[gpui::test]
    fn the_archived_group_starts_collapsed_and_an_archived_item_offers_unarchive(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| InboxView::from_props(&json!({"inbox": "box/work/mine"}), cx));
        let old = Item { archived_at: Some(9), archived_reason: Some("merged".into()), ..Item { id: "z".into(), title: "z".into(), url: String::new(), kind: "pr".into(), state: "merged".into(), last_event_at: 1, unread: false, archived_at: None, archived_reason: None, payload: json!({}) } };
        view.update(visual, |v, cx| {
            v.apply(Ok(Loaded { title: None, items: vec![] }), cx);
            v.apply_archived(Ok(vec![old]), cx);
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-archived-group").is_some(), "the group is always there");
        assert!(visual.debug_bounds("inbox-row-z").is_none(), "collapsed: its rows are not drawn");
        view.update(visual, |v, cx| {
            v.toggle_archived(cx);
            v.select("z".into(), cx);
            assert_eq!(v.selected_item().map(Item::archived), Some(true), "the detail finds an archived item");
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-row-z").is_some());
        assert!(visual.debug_bounds("inbox-archive").is_some() && visual.debug_bounds("inbox-activity").is_some());
    }

    #[gpui::test]
    fn a_read_shows_items_newest_first_under_dividers_and_keeps_unread_marks(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| InboxView::from_props(&json!({"inbox": "box/work/mine"}), cx));
        let item = |id: &str, at: i64, unread: bool| Item { id: id.into(), title: id.into(), url: String::new(), kind: "pr".into(), state: "open".into(), last_event_at: at, unread, archived_at: None, archived_reason: None, payload: json!({}) };
        view.update(visual, |v, cx| v.apply(Ok(Loaded { title: Some("Mine".into()), items: vec![item("a", 2, true), item("b", 1, false)] }), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-row-a").is_some() && visual.debug_bounds("inbox-row-b").is_some());
        assert!(visual.debug_bounds("inbox-detail-empty").is_some(), "nothing is selected at first");
        view.update(visual, |v, cx| {
            v.select("b".into(), cx);
            v.apply(Ok(Loaded { title: None, items: vec![item("a", 2, false), item("b", 1, false)] }), cx);
            assert!(v.fresh.contains("a"), "the read that follows the seen mark keeps the mark the first read showed");
            assert_eq!((v.title.as_deref(), v.selected()), (Some("Mine"), Some("b")));
            v.apply(Err("boom".into()), cx);
            assert_eq!(v.item_ids(), ["a", "b"], "a failed read keeps the items");
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-open-url").is_some());
    }
}
