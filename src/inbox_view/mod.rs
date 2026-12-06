//! The inbox: a sidebar panel that lists the inboxes of the home machine's sheets (`panel`) and a
//! view tab per inbox (`{ "view": "inbox", "props": { "machine", "inbox" } }`) with its items and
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
use crate::ui::{self, Icon, Tone, time};

pub const VIEW: &str = "inbox";
/// The sidebar section id of the panel, and the content id its view answers to.
pub const SECTION: &str = "inbox";
pub const PANEL_VIEW: &str = "inbox-panel";

/// How long an inbox stays open before it counts as read: a glance does not clear it.
const SEEN_DWELL: Duration = Duration::from_secs(2);
/// Items one read asks for. Paging comes with the reading keys.
const ITEM_LIMIT: usize = 200;
const ROW_HEIGHT: f32 = 54.0;

/// `inbox.*` params: the machine only when the caller names one, as the ops default to the hub's home.
pub fn params(machine: Option<&str>, mut params: Value) -> Value {
    if let Some(machine) = machine.filter(|m| !m.is_empty()) {
        params["machine"] = json!(machine);
    }
    params
}

/// An inbox is `<sheet>/<node>`, as `inbox.list` shows it.
pub fn check_inbox(inbox: &str) -> Result<(), String> {
    match inbox.split_once('/') {
        Some((sheet, node)) if !sheet.is_empty() && !node.is_empty() && !node.contains('/') => Ok(()),
        _ => Err(format!("inbox {inbox:?} is <sheet>/<node>, as `ktrl inbox list` shows it")),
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
    pub payload: Value,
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
            unread: row["unread"].as_bool().unwrap_or(false),
            payload: row["payload"].clone(),
        })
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
}

impl EventEmitter<InboxViewEvent> for InboxView {}

struct Loaded {
    title: Option<String>,
    items: Vec<Item>,
}

pub struct InboxView {
    machine: Option<String>,
    inbox: String,
    title: Option<String>,
    items: Vec<Item>,
    loaded: bool,
    error: Option<String>,
    selected: Option<String>,
    /// Items that were unread when a read brought them. They keep their mark while the tab is open, although the dwell
    /// marks the inbox seen and the next read says they are read.
    fresh: HashSet<String>,
    events_seen: u64,
    scroll: ScrollHandle,
    _watch: Task<()>,
    _dwell: Option<Task<()>>,
}

impl InboxView {
    pub fn from_props(props: &Value, cx: &mut Context<Self>) -> Self {
        let machine = props["machine"].as_str().filter(|m| !m.is_empty()).map(str::to_owned);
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
            machine,
            inbox,
            title: None,
            items: Vec::new(),
            loaded: false,
            error: None,
            selected: None,
            fresh: HashSet::new(),
            events_seen: daemon::inbox_changes(),
            scroll: ScrollHandle::new(),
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

    pub fn machine(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn item_ids(&self) -> Vec<&str> {
        self.items.iter().map(|i| i.id.as_str()).collect()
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
                if self.selected.as_ref().is_some_and(|id| !self.items.iter().any(|i| &i.id == id)) {
                    self.selected = None;
                }
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let (machine, inbox) = (self.machine.clone(), self.inbox.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch(machine.as_deref(), &inbox) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result, cx));
        })
        .detach();
    }

    fn start_dwell(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let (machine, inbox) = (self.machine.clone(), self.inbox.clone());
        self._dwell = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SEEN_DWELL).await;
            let result = cx.background_executor().spawn(async move { daemon::call("inbox.seen", params(machine.as_deref(), json!({ "inbox": inbox }))) }).await;
            if let Err(e) = result {
                tracing::info!("inbox.seen: {}", e.message);
            }
        }));
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        cx.notify();
    }

    fn row(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(item.id.as_str());
        let unread = item.unread || self.fresh.contains(&item.id);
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
            .child(ui::chip(item.state.clone(), None, state_tone(&item.state)))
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

    fn detail(&self) -> AnyElement {
        let Some(item) = self.selected.as_deref().and_then(|id| self.items.iter().find(|i| i.id == id)) else {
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
                div().flex().child(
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
            .into_any_element()
    }
}

fn fetch(machine: Option<&str>, inbox: &str) -> Result<Loaded, String> {
    let reply = daemon::call("inbox_item.list", params(machine, json!({ "inbox": inbox, "limit": ITEM_LIMIT }))).map_err(|e| e.message)?;
    let mut items: Vec<Item> = reply["items"].as_array().into_iter().flatten().filter_map(Item::from_row).collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.last_event_at));
    let title = daemon::call("inbox.list", params(machine, json!({}))).ok().and_then(|listing| {
        listing["inboxes"].as_array()?.iter().find(|row| row["id"] == inbox).and_then(|row| row["title"].as_str().map(str::to_owned))
    });
    Ok(Loaded { title, items })
}

impl Render for InboxView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone().map(|e| {
            div().flex_none().px(z(14.0)).py(z(8.0)).border_b_1().border_color(c("border")).text_size(z(12.0)).line_height(z(18.0)).text_color(c("dim")).whitespace_normal().child(format!("Inbox is not reachable: {e}"))
        });
        div()
            .id("inbox-view")
            .size_full()
            .flex()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(div().flex().flex_col().flex_shrink(1.0).min_w_0().w(z(ui::shell::SIDEBAR)).h_full().border_r_1().border_color(c("border")).child(self.header(cx)).children(error).child(self.list(cx)))
            .child(div().flex_1().min_w_0().h_full().child(self.detail()))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{Bucket, InboxView, Item, Loaded, bucket, ci_chip, group_by_day, params, review_chip, unread_label};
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
    fn a_call_names_a_machine_only_when_the_view_has_one() {
        assert_eq!(params(None, json!({"inbox": "w/a"})), json!({"inbox": "w/a"}));
        assert_eq!(params(Some(""), json!({})), json!({}));
        assert_eq!(params(Some("box"), json!({"inbox": "w/a"})), json!({"inbox": "w/a", "machine": "box"}));
    }

    #[gpui::test]
    fn a_read_shows_items_newest_first_under_dividers_and_keeps_unread_marks(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| InboxView::from_props(&json!({"machine": "box", "inbox": "work/mine"}), cx));
        let item = |id: &str, at: i64, unread: bool| Item { id: id.into(), title: id.into(), url: String::new(), kind: "pr".into(), state: "open".into(), last_event_at: at, unread, payload: json!({}) };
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
