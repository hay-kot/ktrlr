//! The inbox: a sidebar panel that lists the inboxes of every machine's workflows (`panel`) and a
//! view tab per inbox (`{ "view": "inbox", "props": { "inbox": "<machine>/<id>" } }`): its cards in one
//! column (`card`) and the opened card in a side panel. The daemon owns everything: both only read through `inbox.*` ops
//! and read again when an `inbox.*` event moves `daemon::inbox_changes`.

mod card;
pub mod handoff;
pub mod header;
pub mod panel;
pub mod pull;
pub mod query;

use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::conversation_image::{self, Loaded as Picture};
use crate::daemon;
use crate::markdown::chart::Chart;
use crate::run_view::text;
use crate::settings::{self, color as c, z};
use crate::status::PrState;
use crate::ui::side_width::{self, Side, SideWidth, Spec};
use crate::ui::{self, Icon, QueryEvent, QueryField, Tone, sidebar_icons, time};
use base64::Engine as _;
use pull::PullDetail;
use query::Query;

/// The opened card. Every inbox tab shares one width.
const PANEL: Spec = Spec { key: "inbox.card", side: Side::Right, default: side_width::Size::Px(392.0), min: 280.0, max_share: 0.6 };

pub const VIEW: &str = "inbox";
/// The sidebar section id of the panel, and the content id its view answers to.
pub const SECTION: &str = "inbox";
pub const PANEL_VIEW: &str = "inbox-panel";

/// How long an inbox stays open before it counts as read: a glance does not clear it.
const SEEN_DWELL: Duration = Duration::from_secs(2);
/// How long a pull request stays selected before the pane asks GitHub about it, so `j` held down asks nothing.
const PR_DWELL: Duration = Duration::from_millis(300);
const UNREAD: &str = "is:unread";
/// Items one read asks for. Paging comes with the reading keys.
const ITEM_LIMIT: usize = 200;
/// The hover group of a card: its actions show under the pointer, and its age gives them the place.
const CARD: &str = "inbox-card";
/// The widest a card gets, so its text keeps a line length that reads well.
const COLUMN: f32 = 720.0;
/// The card's text starts here; the unread mark sits in the room before it.
const CARD_INSET: f32 = 40.0;
/// Four card actions and the gaps between them. A card keeps this room, so its actions never cover its words.
const CARD_ACTIONS: f32 = 4.0 * sidebar_icons::ROW_BUTTON + 3.0 * 2.0;
/// The notify settings of a feed: the daemon's word, the label, and what it does.
const NOTIFY: [(&str, &str, &str); 3] = [
    ("every", "Every card", "The bell and a desktop notification for each card"),
    ("urgent", "Urgent cards only", "The other cards wait here, unread"),
    ("muted", "Muted", "No card notifies, urgent or not"),
];

/// An inbox is `<machine>/<id>`, as `inbox.list` shows it.
pub fn check_inbox(inbox: &str) -> Result<(), String> {
    let parts: Vec<&str> = inbox.split('/').collect();
    match parts.as_slice() {
        [machine, id] if !machine.is_empty() && !id.is_empty() => Ok(()),
        _ => Err(format!("inbox {inbox:?} is <machine>/<id>, as `ktrl inbox list` shows it")),
    }
}

/// An inbox as `<machine>/<id>`, or a bare `<id>` for this machine. Answers the first form.
pub fn normalize_inbox(inbox: &str) -> Result<String, String> {
    qualify("inbox", inbox)
}

/// A folder as `<machine>/<id>`, or a bare `<id>` for this machine. Answers the first form.
pub fn normalize_folder(folder: &str) -> Result<String, String> {
    qualify("folder", folder)
}

fn qualify(kind: &str, id: &str) -> Result<String, String> {
    let parts: Vec<&str> = id.split('/').collect();
    match parts.as_slice() {
        [name] if !name.is_empty() => Ok(format!("local/{name}")),
        [machine, name] if !machine.is_empty() && !name.is_empty() => Ok(id.to_owned()),
        _ => Err(format!("{kind} {id:?} is <machine>/<id> or <id>, as `ktrl inbox list` shows it")),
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

/// How the open list is ordered under its dividers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    /// Newest first, with the unread items ahead of the read ones inside each divider.
    Unread,
}

impl Sort {
    pub fn name(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Oldest => "oldest",
            Sort::Unread => "unread",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sort::Newest => "Newest",
            Sort::Oldest => "Oldest",
            Sort::Unread => "Unread first",
        }
    }

    pub fn from_name(name: &str) -> Option<Sort> {
        [Sort::Newest, Sort::Oldest, Sort::Unread].into_iter().find(|s| s.name() == name)
    }

    pub fn next(self) -> Sort {
        match self {
            Sort::Newest => Sort::Oldest,
            Sort::Oldest => Sort::Unread,
            Sort::Unread => Sort::Newest,
        }
    }
}

/// Item indexes under their dividers in `sort` order. Items with the same time keep the order they came in.
pub fn arrange(times_ms: &[i64], unread: &[bool], sort: Sort, now_ms: i64, offset_secs: i64) -> Vec<(Bucket, Vec<usize>)> {
    let mut order: Vec<usize> = (0..times_ms.len()).collect();
    match sort {
        Sort::Oldest => order.sort_by_key(|&i| times_ms[i]),
        _ => order.sort_by_key(|&i| std::cmp::Reverse(times_ms[i])),
    }
    let ordered: Vec<i64> = order.iter().map(|&i| times_ms[i]).collect();
    group_by_day(&ordered, now_ms, offset_secs)
        .into_iter()
        .map(|(bucket, at)| {
            let mut items: Vec<usize> = at.into_iter().map(|a| order[a]).collect();
            if sort == Sort::Unread {
                items.sort_by_key(|&i| !unread[i]);
            }
            (bucket, items)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub body: String,
    /// `info`, `success` or `error`.
    pub level: String,
    pub urgent: bool,
    pub url: String,
    pub kind: String,
    /// What the kind shows: a release's highlights, a pull request's facts, a chart, an image's shape.
    pub data: Value,
    /// The chart of a chart card, read once.
    chart: Option<Arc<Chart>>,
    pub state: String,
    pub last_event_at: i64,
    pub unread: bool,
    /// When it was archived, in milliseconds; None while it is open.
    pub archived_at: Option<i64>,
    /// `merged`, `closed` or `manual`.
    pub archived_reason: Option<String>,
    /// What its inbox, that inbox's folder and its repository are tagged with, on the machine that keeps the inbox.
    pub tags: Vec<String>,
}

/// The quiet badge an archived row wears: why it left the open list.
pub fn archived_badge(reason: Option<&str>) -> &'static str {
    match reason {
        Some("merged") => "Merged",
        Some("closed") => "Closed",
        _ => "Archived",
    }
}

/// One line of the Updates timeline.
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
    /// The other machine whose inbox has it, `None` for this computer: its links name that machine's ports.
    fn machine(&self) -> Option<String> {
        crate::address::machine(&self.id).map(str::to_owned)
    }

    pub(crate) fn from_row(row: &Value) -> Option<Item> {
        let kind = text(row, "kind").to_owned();
        Some(Item {
            id: row["id"].as_str()?.to_owned(),
            title: text(row, "title").to_owned(),
            body: text(row, "body").to_owned(),
            level: text(row, "level").to_owned(),
            urgent: row["urgent"].as_bool().unwrap_or(false),
            url: text(row, "url").to_owned(),
            chart: (kind == "chart").then(|| crate::markdown::chart::from_json(&row["data"]).ok().map(Arc::new)).flatten(),
            kind,
            data: row["data"].clone(),
            state: text(row, "state").to_owned(),
            last_event_at: row["last_event_at"].as_i64().unwrap_or(0),
            // Archived items are never unread, whatever a row says.
            archived_at: row["archived_at"].as_i64(),
            unread: row["unread"].as_bool().unwrap_or(false) && row["archived_at"].is_null(),
            archived_reason: row["archived_reason"].as_str().map(str::to_owned),
            tags: crate::session_tags::tags_of(&row["tags"]),
        })
    }

    pub fn archived(&self) -> bool {
        self.archived_at.is_some()
    }

    /// `repo#num`, as a search types it.
    fn reference(&self) -> String {
        match (self.field("repo"), self.data["num"].as_u64()) {
            ("", _) | (_, None) => String::new(),
            (repo, Some(num)) => format!("{repo}#{num}"),
        }
    }

    /// A text field of the kind's data, empty when it has none.
    pub fn field(&self, key: &str) -> &str {
        text(&self.data, key)
    }
}

/// A pull request's state in the words and tone every other view gives it; a
/// state no status family knows shows as the item gave it.
fn state_chip(state: &str) -> Div {
    let (label, tone) = state_look(state);
    ui::chip(label, None, tone)
}

fn state_look(state: &str) -> (String, Tone) {
    PrState::parse(state, "").map_or((state.to_owned(), Tone::Neutral), |pr| (pr.label().to_owned(), pr.tone()))
}

/// What the view asks the window to do: the window owns the command path and its error toasts.
pub enum InboxViewEvent {
    Refresh,
    /// Archive or Unarchive on a card.
    Archive {
        item: String,
        archived: bool,
    },
    /// A piece of view state the tab keeps, `query`, `sort` or `details`, so it comes back with the tab.
    Keep(&'static str, Value),
    /// The inbox's title, once a read brings it: `open_inbox` can name the tab only after the panel has listed the inboxes.
    Titled(String),
    /// The item's ⋮: the window opens Start session, Send to session and the `actions.yml` actions that apply to it, hung from `anchor`.
    Actions {
        item: String,
        actions: Vec<crate::actions::Action>,
        anchor: Option<Bounds<Pixels>>,
    },
    /// What this inbox may notify about: `every`, `urgent` or `muted`.
    Notify(&'static str),
    /// Run a window command on an item from the opened card's buttons: `inbox.start_session` or `inbox.send`.
    Command(&'static str, Value),
}

impl EventEmitter<InboxViewEvent> for InboxView {}

/// What `inbox.list` says about this inbox.
#[derive(Clone, Debug, Default, PartialEq)]
struct Feed {
    title: Option<String>,
    notify: Option<String>,
    /// Why its machine cannot be reached.
    problem: Option<String>,
}

impl Feed {
    fn from_reply(reply: &Value, inbox: &str) -> Feed {
        let listing = panel::Listing::from_reply(reply);
        let at = listing.inboxes.iter().position(|i| i.id == inbox);
        let machine = machine_of(inbox);
        Feed {
            title: at.map(|at| listing.inboxes[at].title.clone()),
            notify: at.and_then(|at| reply["inboxes"][at]["notify"].as_str()).map(str::to_owned),
            problem: listing.machines.iter().find(|m| m.name == machine).and_then(panel::MachineEntry::problem),
        }
    }
}

fn machine_of(inbox: &str) -> &str {
    inbox.split_once('/').map_or(daemon::LOCAL_MACHINE, |(machine, _)| machine)
}

/// One read of the inbox. The parts fail on their own: a machine that is away still has a name.
struct Loaded {
    /// `None` when `inbox.list` failed, so what the view knew stays.
    feed: Option<Feed>,
    items: Result<Vec<Item>, String>,
    /// This machine's item actions; `None` when `action.list` failed, so the last list stays.
    actions: Option<Vec<crate::actions::Action>>,
}

/// One row of the column. A card is its item's id, so the list keeps a card's place while others come and go.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Day(Bucket),
    Card(String),
    /// No cards at all.
    Empty,
    /// The machine cannot be reached and no cards of it are held.
    Unreached,
    NoMatch,
    Archived,
}

/// The one range that differs between two row lists: where it is in the old one, and how many rows replace it.
fn changed_rows(old: &[Row], new: &[Row]) -> Option<(std::ops::Range<usize>, usize)> {
    if old == new {
        return None;
    }
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    Some((head..old.len() - tail, new.len() - tail - head))
}

impl Focusable for InboxView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub struct InboxView {
    inbox: String,
    title: Option<String>,
    items: Vec<Item>,
    loaded: bool,
    error: Option<String>,
    /// Why the inbox's machine cannot be reached.
    problem: Option<String>,
    notify: Option<String>,
    /// The feed's settings, open under their button.
    settings: Option<(ui::MenuAt, ui::MenuList)>,
    selected: Option<String>,
    /// The archived items, read when the Archived group first opens, and again on each change after that.
    archived: Vec<Item>,
    archived_open: bool,
    archived_loaded: bool,
    /// The updates of the opened card, by item id.
    updates: Option<(String, Vec<Value>)>,
    /// The reviewers and checks of the opened pull request, by item id.
    pull: Option<(String, ui::Load<PullDetail>)>,
    /// Whether the selected card is open in the panel (`p`).
    details: bool,
    /// The pictures of image cards, by item id and digest, so a picture that changed is read again.
    pictures: HashMap<(String, String), Picture>,
    /// The selection came from the keyboard, so its card shows the hover actions.
    keyboard: bool,
    focus: FocusHandle,
    /// Items that were unread when a read brought them. They keep their mark while the tab is open, although the dwell
    /// marks the inbox seen and the next read says they are read.
    fresh: HashSet<String>,
    events_seen: u64,
    rows: Vec<Row>,
    list: ListState,
    panel_width: SideWidth,
    search: Entity<QueryField>,
    query: Query,
    sort: Sort,
    /// The query the tab holds in its props, so a change is kept once.
    kept_query: String,
    /// The title last told to the tab.
    titled: Option<String>,
    /// The card to scroll into view once the column has it.
    scroll_to: Option<String>,
    /// The item actions of this machine's `actions.yml`, read with the items.
    actions: Vec<crate::actions::Action>,
    /// Where each item's ⋮ was drawn, so its menu hangs from it.
    anchors: ui::Anchors,
    _watch: Task<()>,
    _events: Vec<Subscription>,
    _dwell: Option<Task<()>>,
    _pull: Option<Task<()>>,
}

impl InboxView {
    pub fn from_props(props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inbox = props["inbox"].as_str().unwrap_or_default().to_owned();
        let query_text = props["query"].as_str().unwrap_or_default().to_owned();
        let search = cx.new(|cx| QueryField::new("inbox-search", "Filter", &query::GRAMMAR, window, cx).sidebar("Search by title or repo#num, or filter by author: repo: kind: state: tag: is:unread"));
        search.update(cx, |s, cx| s.set_text(query_text.clone(), false, window, cx));
        let search_events = cx.subscribe_in(&search, window, |this, _, event: &QueryEvent, window, cx| match event {
            QueryEvent::Change(text) => this.set_query(text, cx),
            QueryEvent::MenuClosed => this.focus.focus(window, cx),
            QueryEvent::Escape => {
                this.set_query_text("", window, cx);
                this.focus.focus(window, cx);
            }
        });
        let weak = cx.entity().downgrade();
        let settings_keys = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak.update(cx, |this, cx| this.is_focused(window, cx) && this.settings_key(&event.keystroke, cx));
            if handled.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
        });
        let mut view = InboxView {
            inbox,
            title: None,
            items: Vec::new(),
            loaded: false,
            error: None,
            problem: None,
            notify: None,
            settings: None,
            selected: None,
            archived: Vec::new(),
            archived_open: false,
            archived_loaded: false,
            updates: None,
            pull: None,
            pictures: HashMap::new(),
            details: props["details"].as_bool().unwrap_or(true),
            keyboard: false,
            focus: cx.focus_handle(),
            fresh: HashSet::new(),
            events_seen: daemon::inbox_changes(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(800.0)),
            panel_width: SideWidth::load(PANEL),
            search,
            query: Query::parse(&query_text),
            sort: props["sort"].as_str().and_then(Sort::from_name).unwrap_or_default(),
            kept_query: query_text,
            titled: None,
            scroll_to: None,
            actions: Vec::new(),
            anchors: ui::Anchors::default(),
            _watch: watch,
            _events: vec![search_events, settings_keys],
            _dwell: None,
            _pull: None,
        };
        cx.on_release(|this: &mut Self, cx| this.pictures.drain().for_each(|(_, picture)| free(picture, cx))).detach();
        view.load(cx);
        view.start_dwell(cx);
        view
    }

    pub fn inbox(&self) -> &str {
        &self.inbox
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    #[cfg(test)]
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

    /// The items read again when an inbox changed, and on any news while the last read failed (`daemon::read_again`).
    /// That read also reads the archived list and the opened card's updates again.
    fn read_again(&mut self) -> bool {
        daemon::read_again(&mut self.events_seen, daemon::inbox_changes(), self.error.is_some())
    }

    /// Takes the reply of a read. A failed read keeps the cards it had, faded, with the reason in the strip.
    fn apply(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        self.loaded = true;
        if let Some(feed) = loaded.feed {
            self.problem = feed.problem;
            self.title = feed.title.or(self.title.take());
            self.notify = feed.notify.or(self.notify.take());
        }
        if let Some(title) = self.title.clone().filter(|t| self.titled.as_ref() != Some(t)) {
            self.titled = Some(title.clone());
            cx.emit(InboxViewEvent::Titled(title));
        }
        if let Some(actions) = loaded.actions {
            self.actions = actions;
        }
        match loaded.items {
            Ok(items) => {
                self.error = None;
                self.fresh.extend(items.iter().filter(|i| i.unread).map(|i| i.id.clone()));
                self.items = items;
                self.cards_changed(cx);
                self.list.remeasure();
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Follows the cards a read brought: the search values, the pictures still shown, and the opened pull request's reviewers and checks
    /// when it was opened before its card was known. A picture that did not load gets another try.
    fn cards_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_fields(cx);
        let shown: HashSet<(&str, &str)> = self.items.iter().chain(&self.archived).map(|i| (i.id.as_str(), i.field("digest"))).collect();
        self.pictures.extract_if(|(id, digest), picture| matches!(picture, Picture::Failed) || !shown.contains(&(id, digest))).for_each(|(_, picture)| free(picture, cx));
        if self.pull.is_none() && self.opened().is_some_and(|i| i.kind == "pr") {
            self.load_pull(cx);
        }
    }

    /// The search box's dropdown values: what the loaded items, open and archived, have.
    fn sync_fields(&self, cx: &mut Context<Self>) {
        let items: Vec<&Item> = self.items.iter().chain(&self.archived).collect();
        let fields = query::fields(&items, &self.search.read(cx).text(cx));
        let unread = HashMap::from([("is".to_owned(), vec!["unread".to_owned()])]);
        self.search.update(cx, |s, cx| s.set_fields(fields, unread, cx));
    }

    fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.query = Query::parse(text);
        self.sync_fields(cx);
        if self.kept_query != text {
            self.kept_query = text.to_owned();
            cx.emit(InboxViewEvent::Keep("query", json!(text)));
        }
        cx.notify();
    }

    fn set_query_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_text(text.to_owned(), false, window, cx));
        self.set_query(text, cx);
    }

    fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        if self.sort != sort {
            self.sort = sort;
            cx.emit(InboxViewEvent::Keep("sort", json!(sort.name())));
            cx.notify();
        }
    }

    fn unread_only(&self) -> bool {
        self.kept_query.split_whitespace().any(|term| term == UNREAD)
    }

    /// The All and Unread segments write `is:unread` in the search, so the filter shows in one place.
    fn show_unread_only(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rest = self.kept_query.split_whitespace().filter(|term| *term != UNREAD).map(str::to_owned);
        let query: Vec<String> = on.then(|| UNREAD.to_owned()).into_iter().chain(rest).collect();
        self.set_query_text(&query.join(" "), window, cx);
    }

    fn settings_entries(&self) -> Vec<ui::MenuEntry> {
        let now = self.notify.as_deref();
        let choices = NOTIFY.iter().map(|(word, label, about)| ui::MenuEntry::item(*word, *label, None, now == Some(*word)).detail(*about));
        std::iter::once(ui::MenuEntry::Label("Notify me about".into())).chain(choices).collect()
    }

    fn pick_setting(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some((word, _, _)) = NOTIFY.iter().find(|(word, _, _)| *word == id) {
            cx.emit(InboxViewEvent::Notify(word));
        }
    }

    fn settings_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let entries = self.settings_entries();
        let Some((_, list)) = &mut self.settings else { return false };
        match list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => {
                self.pick_setting(&id, cx);
                self.settings = None;
            }
            ui::MenuKey::Dismiss => self.settings = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn unread_now(&self, item: &Item) -> bool {
        !item.archived() && (item.unread || self.fresh.contains(&item.id))
    }

    /// The open list as the view draws it: filtered by the query, under its dividers, in the chosen order.
    fn open_layout(&self) -> Vec<(Bucket, Vec<&Item>)> {
        let shown: Vec<&Item> = self.items.iter().filter(|i| self.query.matches(i, self.unread_now(i))).collect();
        let times: Vec<i64> = shown.iter().map(|i| i.last_event_at).collect();
        let unread: Vec<bool> = shown.iter().map(|i| self.unread_now(i)).collect();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        arrange(&times, &unread, self.sort, now_ms, time::local_offset_now()).into_iter().map(|(b, at)| (b, at.into_iter().map(|i| shown[i]).collect())).collect()
    }

    /// The archived items the query lets through, by when they were archived, newest first unless the sort says oldest.
    fn archived_shown(&self) -> Vec<&Item> {
        let mut shown: Vec<&Item> = self.archived.iter().filter(|i| self.query.matches(i, false)).collect();
        if self.sort == Sort::Oldest {
            shown.reverse();
        }
        shown
    }

    /// Ids of the open cards in the order the column shows, for `j` and `k`.
    pub fn visible_ids(&self) -> Vec<String> {
        self.open_layout().into_iter().flat_map(|(_, items)| items.into_iter().map(|i| i.id.clone())).collect()
    }

    /// Moves the selection `by` rows through the open list and stops at its ends. With nothing selected it takes the first row.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) -> Option<String> {
        let ids = self.visible_ids();
        let cursor = self.selected.as_ref().and_then(|s| ids.iter().position(|id| id == s));
        let key = if by < 0 { NavKey::Up } else { NavKey::Down };
        let at = match list_nav::step(cursor, key, &list_nav::flat(ids.len()), list_nav::PAGE, Edge::Clamp) {
            Nav::Move(to) => to,
            _ => cursor?,
        };
        let id = ids[at].clone();
        self.keyboard = true;
        self.select(id.clone(), cx);
        self.scroll_to = Some(id.clone());
        Some(id)
    }

    /// Selects a card, opens it in the panel and scrolls to it: from a notification, or `inbox.open` with an item.
    pub fn open_card(&mut self, item: &str, cx: &mut Context<Self>) {
        let known = self.items.iter().chain(&self.archived).find(|i| header::bare(&i.id) == header::bare(item)).map(|i| i.id.clone());
        let read = known.is_none();
        let id = known.unwrap_or_else(|| header::bare(item).to_owned());
        self.keyboard = false;
        self.show_details(true, cx);
        self.select(id.clone(), cx);
        self.scroll_to = Some(id);
        if read {
            self.load(cx);
        }
    }

    fn show_details(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.details != show {
            self.details = show;
            cx.emit(InboxViewEvent::Keep("details", json!(show)));
            self.load_opened(cx);
            cx.notify();
        }
    }

    /// The reading keys and the search box, as `inbox.*` commands that act on this view.
    pub fn act(&mut self, name: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        match name {
            "inbox.next" | "inbox.prev" => Ok(json!({ "selected": self.step(if name == "inbox.next" { 1 } else { -1 }, cx) })),
            "inbox.open_url" => {
                let (url, machine) = self.selected_item().map(|i| (i.url.clone(), i.machine())).ok_or("no card is selected")?;
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err("this card has no link to open".to_owned());
                }
                crate::links::open_url_from(&url, machine.as_deref(), cx);
                Ok(json!({ "url": url }))
            }
            "inbox.search" => {
                match args["query"].as_str() {
                    Some(query) => self.set_query_text(query, window, cx),
                    None => self.search.update(cx, |s, cx| s.focus(window, cx)),
                }
                Ok(json!({ "query": self.kept_query }))
            }
            "inbox.sort" => {
                let sort = match args["order"].as_str() {
                    Some(name) => Sort::from_name(name).ok_or_else(|| format!("inbox.sort order is newest, oldest or unread, not {name:?}"))?,
                    None => self.sort.next(),
                };
                self.set_sort(sort, cx);
                Ok(json!({ "order": sort.name() }))
            }
            "inbox.escape" => {
                if !self.query.is_empty() {
                    self.set_query_text("", window, cx);
                } else if self.selected.take().is_some() {
                    self.updates = None;
                    self.pull = None;
                    cx.notify();
                }
                Ok(json!({ "query": self.kept_query, "selected": self.selected }))
            }
            "inbox.details" => {
                let show = args["show"].as_bool().unwrap_or(!self.details);
                self.show_details(show, cx);
                Ok(json!({ "details": show }))
            }
            other => Err(format!("{other} is not an inbox view command")),
        }
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).typing(window, cx)
    }

    fn apply_archived(&mut self, result: Result<Vec<Item>, String>, cx: &mut Context<Self>) {
        if let Ok(items) = result {
            // An item that was archived is not unread any more, even if it showed a mark in the open list.
            self.fresh.retain(|id| !items.iter().any(|i| &i.id == id));
            self.archived = items;
            self.archived_loaded = true;
            self.cards_changed(cx);
        }
        cx.notify();
    }

    /// The opened card, when the panel shows one.
    fn opened(&self) -> Option<&Item> {
        self.selected_item().filter(|_| self.details)
    }

    /// Reads what the panel shows beyond the card: its updates, and a pull request's reviewers and checks.
    fn load_opened(&mut self, cx: &mut Context<Self>) {
        if !self.details {
            return;
        }
        let Some(id) = self.selected.clone().filter(|_| !cfg!(test)) else { return };
        if self.selected_item().is_some_and(|i| i.kind == "pr") {
            self.load_pull(cx);
        }
        cx.spawn(async move |this, cx| {
            let item = id.clone();
            let result = cx.background_executor().spawn(async move { fetch_shown(&item) }).await;
            let _ = this.update(cx, |this, cx| this.apply_updates(id, result, cx));
        })
        .detach();
    }

    fn apply_updates(&mut self, item: String, result: Result<Value, String>, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(item.as_str()) {
            return;
        }
        let Ok(reply) = result else { return };
        self.updates = Some((item, reply["events"].as_array().cloned().unwrap_or_default()));
        cx.notify();
    }

    /// The picture of an image card, read in the background the first time the card is drawn.
    fn picture_of(&mut self, item: &Item, cx: &mut Context<Self>) -> Picture {
        let key = (item.id.clone(), item.field("digest").to_owned());
        if let Some(picture) = self.pictures.get(&key) {
            return picture.clone();
        }
        self.pictures.insert(key.clone(), Picture::Loading);
        if !cfg!(test) {
            cx.spawn(async move |this, cx| {
                let id = key.0.clone();
                let picture = match cx.background_executor().spawn(async move { fetch_picture(&id) }).await {
                    Ok(image) => Picture::Ready(image),
                    Err(e) => {
                        tracing::info!("inbox_item.image: {e}");
                        Picture::Failed
                    }
                };
                let _ = this.update(cx, |this, cx| {
                    // The card may have gone, or got another picture, while this one loaded.
                    if let Some(place) = this.pictures.get_mut(&key) {
                        *place = picture;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        Picture::Loading
    }

    /// Asks again on every read of the inbox, since checks finish while the item stays selected; the answer it shows stays until
    /// the new one comes, so the pane does not flash Loading.
    fn load_pull(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected.clone() else { return };
        if self.pull.as_ref().is_none_or(|(id, _)| *id != item) {
            self.pull = Some((item.clone(), ui::Load::Loading));
        }
        if cfg!(test) {
            return;
        }
        self._pull = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PR_DWELL).await;
            let id = item.clone();
            let result = cx.background_executor().spawn(async move { pull::fetch(&id) }).await;
            let _ = this.update(cx, |this, cx| this.apply_pull(item, result, cx));
        }));
    }

    fn apply_pull(&mut self, item: String, result: Result<PullDetail, String>, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(item.as_str()) {
            self.pull = Some((item, ui::Load::from_result(result)));
            cx.notify();
        }
    }

    /// The archived list is needed while its group is open, and while the selected item is not in the open list (it was just archived).
    fn needs_archived(&self) -> bool {
        self.archived_open || self.selected.as_ref().is_some_and(|id| !self.items.iter().any(|i| &i.id == id))
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let inbox = self.inbox.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_executor().spawn(async move { fetch(&inbox) }).await;
            let _ = this.update(cx, |this, cx| {
                this.apply(loaded, cx);
                if this.needs_archived() {
                    this.load_archived(cx);
                }
            });
        })
        .detach();
        self.load_opened(cx);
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
        self.scroll_to = None;
        self.updates = None;
        self.pull = None;
        self._pull = None;
        self.load_opened(cx);
        cx.notify();
    }

    /// The rows the column has now.
    fn layout(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (day, items) in self.open_layout() {
            rows.push(Row::Day(day));
            rows.extend(items.into_iter().map(|i| Row::Card(i.id.clone())));
        }
        let archived: Vec<Row> = if self.archived_open { self.archived_shown().into_iter().map(|i| Row::Card(i.id.clone())).collect() } else { Vec::new() };
        if rows.is_empty() {
            match (self.items.is_empty(), &self.problem) {
                (false, _) if archived.is_empty() => rows.push(Row::NoMatch),
                (true, Some(_)) => rows.push(Row::Unreached),
                (true, None) if self.loaded && self.error.is_none() => rows.push(Row::Empty),
                _ => {}
            }
        }
        if self.error.is_none() || !self.items.is_empty() {
            rows.push(Row::Archived);
            rows.extend(archived);
        }
        rows
    }

    /// Brings the list up to the rows, so it keeps its place when a card comes or goes, and scrolls to a card that was asked for.
    fn sync_rows(&mut self) {
        let rows = self.layout();
        if let Some((range, count)) = changed_rows(&self.rows, &rows) {
            let top = self.list.logical_scroll_top();
            self.list.splice(range, count);
            self.rows = rows;
            // The list holds on to the row at its top, so cards that land above it would open the feed at its end.
            if top.item_ix == 0 && top.offset_in_item == px(0.0) {
                self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
            }
        }
        if let Some(at) = self.scroll_to.as_ref().and_then(|id| self.rows.iter().position(|row| matches!(row, Row::Card(card) if card == id))) {
            self.scroll_to = None;
            // A row that was never laid out has no height to reveal it by, so the feed goes right to it.
            if self.list.bounds_for_item(at).is_some() {
                self.list.scroll_to_reveal_item(at);
            } else {
                self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.0) });
            }
        }
    }

    fn draw_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = match self.rows.get(ix).cloned() {
            Some(Row::Day(day)) => div().pl(z(CARD_INSET)).pr(z(20.0)).pt(z(14.0)).pb(z(4.0)).child(ui::section_label(day.label())).into_any_element(),
            Some(Row::Card(id)) => match self.items.iter().chain(&self.archived).find(|i| i.id == id).cloned() {
                Some(item) => self.card(&item, window, cx),
                None => div().into_any_element(),
            },
            Some(Row::Empty) => self.empty().into_any_element(),
            Some(Row::Unreached) => {
                let machine = self.machine_name();
                note(ui::empty_state(format!("No cards from {machine} yet"), Some("They show here when it can be reached.".into())), "inbox-unreached").into_any_element()
            }
            Some(Row::NoMatch) => div().pl(z(CARD_INSET - 14.0)).child(ui::empty_hint("No card matches the search.")).debug_selector(|| "inbox-list-empty".into()).into_any_element(),
            Some(Row::Archived) => self.archived_group(cx).into_any_element(),
            None => div().into_any_element(),
        };
        div().w_full().flex().justify_center().child(div().w_full().max_w(z(COLUMN)).child(row)).into_any_element()
    }

    fn machine_name(&self) -> String {
        crate::new_session::machine_label(machine_of(&self.inbox)).to_string()
    }

    /// The id stands in for a title that could not be read, as on the tab.
    fn name(&self) -> Option<String> {
        self.title.clone().or_else(|| self.error.as_ref().map(|_| self.inbox.rsplit('/').next().unwrap_or(&self.inbox).to_owned()))
    }

    fn place(&self) -> String {
        if machine_of(&self.inbox) == daemon::LOCAL_MACHINE { "on this computer".to_owned() } else { format!("on {}", self.machine_name()) }
    }

    fn empty(&self) -> Div {
        let id = self.inbox.strip_prefix("local/").unwrap_or(&self.inbox);
        let command = div()
            .px(z(12.0))
            .py(z(8.0))
            .rounded(z(tokens::radius::CONTROL))
            .bg(c("code"))
            .text_color(c("code_foreground"))
            .font_family(ui::mono())
            .text_size(z(tokens::text::DETAIL))
            .child(format!("ktrl inbox item post {id} \"The first card\""));
        note(ui::empty_state("Nothing in this feed yet", Some("An agent or a script can post the first card.".into())).child(command), "inbox-empty")
    }

    fn archived_group(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let count = self.archived_loaded.then(|| self.archived.len().to_string());
        div()
            .id("inbox-archived-group")
            .debug_selector(|| "inbox-archived-group".into())
            .flex()
            .items_center()
            .gap(z(6.0))
            .h(z(tokens::size::LIST_ROW))
            .pl(z(CARD_INSET - 18.0))
            .pr(z(20.0))
            .cursor_pointer()
            .hover(|s| s.bg(c("row_step")))
            .child(ui::icon(if self.archived_open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .child(ui::section_label("Archived"))
            .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).children(count))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_archived(cx)))
    }

    fn card(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(item.id.as_str());
        // The keyboard's card shows its actions as the pointer's does, so `j` then a click on Open works without a hover.
        let actions_shown = selected && self.keyboard;
        let unread = self.unread_now(item);
        let selector = format!("inbox-card-{}", item.id);
        // The age gives its place to the actions while those show, so nothing moves.
        let age = div().child(time::ago_ms(item.last_event_at));
        let age = if actions_shown { age.opacity(0.0) } else { ui::hidden_on_hover(age, CARD) };
        let actions = div().debug_selector(|| "inbox-card-actions".into()).absolute().top_0().bottom_0().right_0().flex().items_center().child(self.item_actions(item, header::Place::Card, cx));
        let actions = if actions_shown { actions } else { ui::hover_only(actions, CARD) };
        let trailing = div().relative().flex().flex_none().items_center().justify_end().w(z(CARD_ACTIONS)).h_full().child(age).child(actions);
        let content = self.content(item, card::Size::Column, window, cx);
        let id = item.id.clone();
        let row = div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).group(CARD).relative().w_full().cursor_pointer();
        let row = if selected { ui::quiet_selection(row) } else { row.hover(|s| s.bg(c("row_step"))) };
        row.pl(z(CARD_INSET))
            .pr(z(20.0))
            .pt(z(12.0))
            .pb(z(16.0))
            .border_b_1()
            .border_color(c("border"))
            .when(unread, |d| d.child(div().debug_selector(|| "inbox-unread".into()).absolute().left(z(18.0)).top(z(18.5)).size(z(7.0)).rounded_full().bg(c("accent"))))
            .child(card::lead(item, trailing))
            .child(card::title(item, unread, card::Size::Column).mt(z(2.0)))
            .child(content.mt(z(4.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.keyboard = false;
                this.show_details(true, cx);
                this.select(id.clone(), cx);
            }))
            .into_any_element()
    }

    /// The feed's bar: its name and machine, the search, what shows, and its actions.
    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let sort = self.sort;
        let unread_only = self.unread_only();
        let button = |id: &'static str, icon: Icon, words: String| {
            sidebar_icons::header_button(id, icon).debug_selector(move || id.into()).tooltip(move |_, cx| cx.new(|_| ui::Tip(words.clone().into())).into())
        };
        ui::shell::bar()
            .pl(z(20.0))
            .child(div().flex_none().max_w(relative(0.4)).truncate().text_size(z(tokens::text::TITLE)).font_weight(FontWeight::SEMIBOLD).children(self.name()))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(self.place()))
            .child(div().min_w(z(110.0)).w(z(220.0)).child(self.search.clone()))
            .child(
                ui::segmented().child(ui::segment("inbox-all", "All", None, !unread_only).on_click(cx.listener(|this, _, window, cx| this.show_unread_only(false, window, cx)))).child(
                    ui::segment("inbox-unread-only", "Unread", None, unread_only)
                        .debug_selector(|| "inbox-unread-only".into())
                        .on_click(cx.listener(|this, _, window, cx| this.show_unread_only(true, window, cx))),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(2.0))
                    .child(button("inbox-sort", Icon::List, format!("Sort: {}", sort.label())).on_click(cx.listener(|this, _, _, cx| this.set_sort(this.sort.next(), cx))))
                    .child(button("inbox-refresh", Icon::Retry, "Refresh (r)".into()).on_click(cx.listener(|_, _, _, cx| cx.emit(InboxViewEvent::Refresh))))
                    .child(button("inbox-settings", Icon::Settings, "Feed settings".into()).relative().child(self.anchors.track("inbox-settings")).on_click(cx.listener(
                        |this, event: &ClickEvent, window, cx| {
                            this.focus.focus(window, cx);
                            this.settings = Some((this.anchors.below("inbox-settings", event.position()), ui::MenuList::default()));
                            cx.notify();
                        },
                    ))),
            )
    }

    fn settings_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, list) = self.settings.as_ref()?;
        let view = cx.entity().downgrade();
        let menu = ui::menu("inbox-settings-menu", *at, list, self.settings_entries(), cx.listener(|this, id: &SharedString, _, cx| this.pick_setting(id, cx)), move |_, cx| {
            let _ = view.update(cx, |this, cx| {
                this.settings = None;
                cx.notify();
            });
        });
        Some(menu.into_any_element())
    }

    /// The card's updates, newest first. The heading stays while they load, so the panel does not jump.
    fn updates(&self, item: &str) -> Div {
        let events = self.updates.as_ref().filter(|(id, _)| id == item).map(|(_, events)| events.as_slice()).unwrap_or_default();
        let rows = timeline(events, time::now()).into_iter().map(|a| {
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .text_size(z(tokens::text::BODY))
                .child(div().flex_1().min_w_0().text_color(c(if a.strong { "prose" } else { "dim" })).child(a.summary))
                .children(a.marker.map(|m| ui::chip(m, None, Tone::Outline)))
                .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(a.when))
        });
        div().debug_selector(|| "inbox-updates".into()).flex().flex_col().gap(z(6.0)).child(ui::section_label("Updates")).children(rows)
    }

    /// The opened card: its actions in the bar, then all of it.
    fn opened_card(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let content = self.content(item, card::Size::Panel, window, cx);
        let pull = self.pull.as_ref().filter(|(id, _)| *id == item.id).map(|(_, load)| {
            let machine = item.machine();
            pull::sections(load, move |url, cx: &mut App| crate::links::open_url_from(&url, machine.as_deref(), cx))
        });
        let close = sidebar_icons::row_button("inbox-close", Icon::Close)
            .debug_selector(|| "inbox-close".into())
            .tooltip(|_, cx| cx.new(|_| ui::Tip("Close (p)".into())).into())
            .on_click(cx.listener(|this, _, _, cx| this.show_details(false, cx)));
        let age = div().flex_none().child(time::ago_ms(item.last_event_at));
        div().flex().flex_col().child(ui::shell::bar().gap(z(2.0)).child(div().flex_1()).child(self.item_actions(item, header::Place::Panel, cx)).child(close)).child(
            div()
                .id(SharedString::from(format!("inbox-opened-{}", item.id)))
                .debug_selector(|| "inbox-opened".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(z(20.0))
                .pt(z(12.0))
                .pb(z(24.0))
                .flex()
                .flex_col()
                .gap(z(20.0))
                .child(div().flex().flex_col().gap(z(6.0)).child(card::lead(item, age)).child(card::title(item, false, card::Size::Panel)).child(content))
                .children(self.linked_sessions(item, cx))
                .children(pull)
                .child(self.updates(&item.id)),
        )
    }
}

/// A note that stands where the cards would, with room around it.
fn note(state: Div, selector: &'static str) -> Div {
    div().debug_selector(move || selector.into()).w_full().h(z(320.0)).child(state)
}

/// Items newest first: by their last event while open, by when they were archived once archived.
fn fetch_items(inbox: &str, archived: bool) -> Result<Vec<Item>, String> {
    let mut items: Vec<Item> = Vec::new();
    let mut before = Value::Null;
    // An answer stops early when its cards are large; the next page has the rest.
    while items.len() < ITEM_LIMIT {
        let mut page = json!({ "inbox": inbox, "limit": ITEM_LIMIT - items.len(), "archived": archived });
        if before.is_string() {
            page["before"] = before;
        }
        let reply = daemon::call("inbox_item.list", page).map_err(|e| e.message)?;
        items.extend(reply["items"].as_array().into_iter().flatten().filter_map(Item::from_row));
        before = reply["next"].clone();
        if !before.is_string() {
            break;
        }
    }
    items.sort_by_key(|i| std::cmp::Reverse(if archived { i.archived_at.unwrap_or(0) } else { i.last_event_at }));
    Ok(items)
}

/// Gives a picture's texture back: the window keeps one for every image it has drawn until it is told.
fn free(picture: Picture, cx: &mut App) {
    if let Picture::Ready(image) = picture {
        cx.drop_image(image, None);
    }
}

fn fetch_shown(item: &str) -> Result<Value, String> {
    daemon::call("inbox_item.show", json!({ "item": item })).map_err(|e| e.message)
}

fn fetch_picture(item: &str) -> Result<Arc<RenderImage>, String> {
    let reply = daemon::call("inbox_item.image", json!({ "item": item })).map_err(|e| e.message)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(text(&reply, "base64")).map_err(|e| e.to_string())?;
    conversation_image::decode_bytes(&bytes)
}

fn fetch(inbox: &str) -> Loaded {
    let feed = daemon::call("inbox.list", json!({})).map_err(|e| tracing::info!("inbox.list: {}", e.message)).ok().map(|reply| Feed::from_reply(&reply, inbox));
    let actions = crate::actions::fetch_item_actions().map_err(|e| tracing::info!("action.list: {e}")).ok();
    Loaded { feed, items: fetch_items(inbox, false), actions }
}

impl Render for InboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("inbox", cx);
        // Another inbox tab may have dragged the one shared width since this tab last drew.
        self.panel_width.reload();
        self.sync_rows();
        let strip = match &self.problem {
            Some(why) => ui::connection_strip::strip("inbox-connection", vec![ui::connection_strip::line(&self.machine_name(), why)]),
            None => ui::connection_strip::errors("inbox-errors", self.error.iter().map(|e| format!("Couldn't load this inbox: {e}")).collect()),
        };
        let stale = (self.error.is_some() || self.problem.is_some()) && !self.items.is_empty();
        // The reading keys (`j`, `e`, `/` ...) leave the letters to the search box while it has the keyboard.
        let mut keys = KeyContext::default();
        keys.add("View");
        keys.set("view", VIEW);
        // So does the settings menu while it is open.
        let keys_apply = !self.typing(window, cx) && self.settings.is_none();
        let opened = self.opened().cloned();
        let opened = opened.map(|item| {
            let card = self.opened_card(&item, window, cx).size_full();
            self.panel_width.panel("inbox-card-edge", |v: &mut Self| &mut v.panel_width, cx).child(card)
        });
        let cards = div()
            .id("inbox-cards")
            .relative()
            .flex_1()
            .min_h_0()
            .when(stale, |d| d.opacity(tokens::fade::INACTIVE))
            .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.draw_row(ix, window, cx))).size_full())
            .child(div().absolute().inset_0().child(gpui_base::Scrollbar::vertical(&self.list).id("inbox-scrollbar").viewport_from_layout()));
        let feed = div().debug_selector(|| "inbox-feed".into()).flex_1().min_w_0().h_full().flex().flex_col().child(self.bar(cx)).child(cards).children(strip);
        div()
            .id("inbox-view")
            .track_focus(&self.focus)
            .when(keys_apply, |d| d.key_context(keys))
            // Bubbles up from the search field after the field took the keyboard: taking it back would leave the field unclickable.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        this.focus.focus(window, cx);
                    }
                }),
            )
            .size_full()
            .flex()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(feed)
            .children(opened)
            .children(self.settings_menu(cx))
            .when(self.panel_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.panel_width, cx)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{Bucket, Feed, InboxView, InboxViewEvent, Item, Loaded, Row, Sort, archived_badge, arrange, bucket, changed_rows, check_inbox, group_by_day, state_look, timeline, unread_label};
    use crate::status::PrState;
    use crate::ui::Tone;
    use serde_json::json;

    const DAY: i64 = 86_400_000;

    fn note(id: &str, at: i64, unread: bool) -> Item {
        Item::from_row(&json!({"id": id, "title": id, "kind": "note", "level": "info", "state": "open", "last_event_at": at, "unread": unread, "data": {}})).unwrap()
    }

    fn pr(id: &str, at: i64, unread: bool, author: &str) -> Item {
        Item::from_row(&json!({"id": id, "title": id, "kind": "pr", "level": "info", "state": "open", "last_event_at": at, "unread": unread, "data": {"author": author}})).unwrap()
    }

    fn read(items: Vec<Item>) -> Loaded {
        Loaded { feed: None, items: Ok(items), actions: None }
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn drawn(cx: &mut gpui::VisualTestContext, part: &'static str) -> bool {
        cx.debug_bounds(part).is_some()
    }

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
        let row = json!({"id": "local/i-1", "title": "Fix it", "url": "https://x/1", "kind": "pr", "state": "open", "last_event_at": 5, "unread": true, "level": "error", "urgent": true, "body": "Broken.", "data": {"repo": "acme/app", "num": 7}});
        let item = Item::from_row(&row).unwrap();
        assert_eq!((item.reference().as_str(), item.unread, item.last_event_at), ("acme/app#7", true, 5));
        assert_eq!((item.level.as_str(), item.urgent, item.body.as_str()), ("error", true, "Broken."));
        assert!(Item::from_row(&json!({"title": "no id"})).is_none());
    }

    #[test]
    fn an_inbox_id_names_its_machine_workflow_and_node() {
        assert!(check_inbox("local/in-3k9x0abq").is_ok());
        assert!(check_inbox("in-3k9x0abq").is_err() && check_inbox("local/work/mine").is_err() && check_inbox("local/").is_err());
    }

    #[test]
    fn an_archived_row_wears_why_it_left_and_is_never_unread() {
        assert_eq!((archived_badge(Some("merged")), archived_badge(Some("closed")), archived_badge(Some("manual")), archived_badge(None)), ("Merged", "Closed", "Archived", "Archived"));
        let row = json!({"id": "local/i-1", "unread": true, "archived_at": 5, "archived_reason": "merged", "data": {}});
        let item = Item::from_row(&row).unwrap();
        assert!(item.archived() && !item.unread, "an archived item never counts as unread");
        assert_eq!(item.archived_reason.as_deref(), Some("merged"));
        let open = Item::from_row(&json!({"id": "local/i-2", "unread": true, "archived_at": null, "data": {}})).unwrap();
        assert!(!open.archived() && open.unread);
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

    #[test]
    fn a_feed_reads_its_name_its_setting_and_why_its_machine_is_away() {
        let reply = json!({
            "inboxes": [{"id": "in-1", "machine": "local", "title": "Here", "notify": "urgent"}, {"id": "box/in-1", "machine": "box", "title": "Mine", "notify": "muted"}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}, {"name": "attic", "state": "offline", "error": "timed out"}],
        });
        let feed = |title: &str, notify: &str| Feed { title: Some(title.into()), notify: Some(notify.into()), problem: None };
        assert_eq!(Feed::from_reply(&reply, "local/in-1"), feed("Here", "urgent"), "the app keeps this machine's ids bare");
        assert_eq!(Feed::from_reply(&reply, "box/in-1"), feed("Mine", "muted"), "the same id on another machine is another feed");
        assert_eq!(Feed::from_reply(&reply, "attic/in-1"), Feed { problem: Some("timed out".into()), ..Feed::default() });
    }

    #[test]
    fn only_the_rows_that_changed_are_replaced() {
        let card = |id: &str| Row::Card(id.into());
        let old = [Row::Day(Bucket::Today), card("a"), card("b"), Row::Archived];
        assert_eq!(changed_rows(&old, &old), None);
        assert_eq!(changed_rows(&old, &[Row::Day(Bucket::Today), card("new"), card("a"), card("b"), Row::Archived]), Some((1..1, 1)));
        assert_eq!(changed_rows(&old, &[Row::Day(Bucket::Today), card("b"), Row::Archived]), Some((1..2, 0)));
        assert_eq!(changed_rows(&[], &old), Some((0..0, 4)));
        assert_eq!(changed_rows(&[card("a"), card("a")], &[card("a")]), Some((1..2, 0)), "the ends never overlap");
    }

    #[gpui::test]
    fn the_archived_group_starts_collapsed_and_an_archived_item_offers_unarchive(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let old = Item { archived_at: Some(9), archived_reason: Some("merged".into()), ..pr("z", 1, false, "octo") };
        view.update(visual, |v, cx| {
            v.apply(read(vec![]), cx);
            v.apply_archived(Ok(vec![old]), cx);
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-archived-group").is_some(), "the group is always there");
        assert!(visual.debug_bounds("inbox-card-z").is_none(), "collapsed: its cards are not drawn");
        view.update(visual, |v, cx| {
            v.toggle_archived(cx);
            v.select("z".into(), cx);
            assert_eq!(v.selected_item().map(Item::archived), Some(true), "the panel finds an archived card");
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-card-z").is_some());
        assert!(visual.debug_bounds("inbox-archive").is_some() && visual.debug_bounds("inbox-updates").is_some());
    }

    #[gpui::test]
    fn a_read_shows_cards_newest_first_under_dividers_and_keeps_unread_marks(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let feed = Feed { title: Some("Mine".into()), notify: Some("urgent".into()), problem: None };
        view.update(visual, |v, cx| v.apply(Loaded { feed: Some(feed), ..read(vec![note("a", 2, true), note("b", 1, false)]) }, cx));
        draw(visual);
        assert!(drawn(visual, "inbox-card-a") && drawn(visual, "inbox-card-b"));
        assert!(!drawn(visual, "inbox-opened"), "no card is open at first");
        view.update(visual, |v, cx| {
            v.select("b".into(), cx);
            v.apply(read(vec![note("a", 2, false), note("b", 1, false)]), cx);
            assert!(v.fresh.contains("a"), "the read that follows the seen mark keeps the mark the first read showed");
            assert_eq!((v.title.as_deref(), v.notify.as_deref(), v.selected()), (Some("Mine"), Some("urgent"), Some("b")));
            v.apply(Loaded { items: Err("boom".into()), ..read(vec![]) }, cx);
            assert_eq!(v.item_ids(), ["a", "b"], "a failed read keeps the cards");
            assert!(v.read_again(), "a failed read tries again on the next news");
        });
        draw(visual);
        assert!(drawn(visual, "inbox-open-url") && drawn(visual, "inbox-errors"));
    }

    #[gpui::test]
    fn a_click_opens_a_card_in_a_panel_that_resizes_and_closes(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "details": false}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![note("a", 2, false), note("b", 1, false)]), cx));
        draw(visual);
        let wide = visual.debug_bounds("inbox-feed").unwrap().size.width;
        let card = visual.debug_bounds("inbox-card-b").unwrap();
        visual.simulate_click(card.center(), gpui::Modifiers::none());
        draw(visual);
        assert_eq!(selected(&view, visual), Some("b".to_owned()));
        assert!(drawn(visual, "inbox-opened") && drawn(visual, "inbox-card-edge"), "the click opens it, although the tab had the panel closed");
        assert!(visual.debug_bounds("inbox-feed").unwrap().size.width < wide, "the feed gives the panel its room");
        let close = visual.debug_bounds("inbox-close").unwrap();
        visual.simulate_click(close.center(), gpui::Modifiers::none());
        draw(visual);
        assert!(!drawn(visual, "inbox-opened"));
        assert_eq!(selected(&view, visual), Some("b".to_owned()), "the keys go on from the card that was open");
    }

    #[gpui::test]
    fn an_empty_feed_says_how_to_post_and_a_machine_that_is_away_says_so(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "attic/in-mine"}), window, cx));
        draw(visual);
        assert!(!drawn(visual, "inbox-empty"), "nothing is said before the first read");
        view.update(visual, |v, cx| v.apply(read(vec![]), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-empty") && drawn(visual, "inbox-archived-group"));

        let away = || Loaded { feed: Some(Feed { problem: Some("ssh: timed out".into()), ..Feed::default() }), items: Err("attic is offline".into()), actions: None };
        view.update(visual, |v, cx| v.apply(away(), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-unreached") && drawn(visual, "inbox-connection"));
        assert!(!drawn(visual, "inbox-empty") && !drawn(visual, "inbox-errors"), "one reason, said once");
        assert!(!drawn(visual, "inbox-archived-group"), "nor can its archive be read");
        view.update(visual, |v, _| assert_eq!(v.name().as_deref(), Some("in-mine"), "the id stands in for a title nobody could read"));

        view.update(visual, |v, cx| {
            v.apply(Loaded { feed: Some(Feed::default()), ..read(vec![note("a", 1, false)]) }, cx);
        });
        draw(visual);
        let before = visual.debug_bounds("inbox-card-a").unwrap();
        view.update(visual, |v, cx| v.apply(away(), cx));
        draw(visual);
        assert_eq!(visual.debug_bounds("inbox-card-a"), Some(before), "the cards stay where they are over the strip");
    }

    #[gpui::test]
    fn the_settings_menu_asks_the_daemon_and_takes_the_keys(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let _watch = visual.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &InboxViewEvent, _| {
                if let InboxViewEvent::Notify(notify) = event {
                    log.borrow_mut().push(*notify);
                }
            })
        });
        let open = |visual: &mut gpui::VisualTestContext| {
            let gear = visual.debug_bounds("inbox-settings").expect("the settings button is drawn");
            visual.simulate_click(gear.center(), gpui::Modifiers::none());
            draw(visual);
        };
        draw(visual);
        open(visual);
        visual.simulate_keystrokes("down down enter");
        assert_eq!(*asked.borrow(), ["urgent"], "the heading is not a choice");
        assert!(view.read_with(visual, |v, _| v.settings.is_none()));
        open(visual);
        visual.simulate_keystrokes("escape");
        assert!(view.read_with(visual, |v, _| v.settings.is_none()));
        assert_eq!(asked.borrow().len(), 1, "Esc picks nothing");
    }

    #[gpui::test]
    fn a_card_draws_what_its_kind_holds(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let card = |id: &str, kind: &str, data: serde_json::Value| json!({"id": id, "title": id, "kind": kind, "level": "info", "last_event_at": 1, "data": data});
        let chart = json!({"title": "p95", "start": 0, "step": 60, "series": [{"name": "p95", "values": [1, 2]}]});
        for (row, part) in [
            (card("a", "release", json!({"version": "2.0", "highlights": ["Faster"]})), "inbox-highlights"),
            (card("b", "chart", chart), "inbox-chart"),
            (card("c", "image", json!({"width": 640, "height": 320, "digest": "d"})), "inbox-image"),
            (card("d", "pr", json!({"repo": "acme/app", "num": 7, "ci": "passing"})), "inbox-ci"),
            (json!({"id": "e", "title": "e", "kind": "note", "level": "error", "urgent": true, "data": {}}), "inbox-card-urgent"),
            (json!({"id": "f", "title": "f", "kind": "note", "level": "success", "data": {}}), "inbox-card-level"),
        ] {
            let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
            view.update(visual, |v, cx| v.apply(read(vec![Item::from_row(&row).unwrap()]), cx));
            draw(visual);
            assert!(drawn(visual, part), "{part} is drawn for {row}");
        }
    }

    #[gpui::test]
    fn a_long_body_is_cut_in_the_column_and_whole_in_the_panel_and_a_pull_request_has_none(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let body = "word ".repeat(80).trim_end().to_owned() + "\n\n" + "tail ".repeat(80).trim_end();
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![Item { body: body.clone(), ..note("a", 1, false) }]), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-body") && drawn(visual, "inbox-more"));
        view.update(visual, |v, cx| v.apply(read(vec![Item { body: body.clone(), ..pr("a", 1, false, "octo") }]), cx));
        draw(visual);
        assert!(!drawn(visual, "inbox-body"), "a pull request card is its facts");
        view.update(visual, |v, cx| v.select("a".into(), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-body"), "opened, it has its description");
    }

    #[gpui::test]
    fn a_notification_opens_its_card_also_before_the_cards_are_read(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-mine", "details": false}), window, cx));
        view.update(visual, |v, cx| v.open_card("local/i-30", cx));
        view.update(visual, |v, cx| v.apply(read((0..40).map(|n| note(&format!("i-{n}"), 100 - n, false)).collect()), cx));
        draw(visual);
        assert_eq!(selected(&view, visual), Some("i-30".to_owned()), "either form of the id is this card");
        assert!(drawn(visual, "inbox-opened") && drawn(visual, "inbox-card-i-30"), "it is open, and the column scrolled to it");
    }

    #[gpui::test]
    fn a_card_far_down_a_long_feed_is_scrolled_to(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let tall = |n: i64| Item { body: "A line of text.\n\n".repeat(5), ..note(&format!("i-{n}"), 1000 - n, false) };
        view.update(visual, |v, cx| v.apply(read((0..200).map(tall).collect()), cx));
        draw(visual);
        view.update(visual, |v, cx| v.open_card("i-150", cx));
        draw(visual);
        let card = visual.debug_bounds("inbox-card-i-150").expect("the card is drawn");
        let feed = visual.debug_bounds("inbox-feed").unwrap();
        assert!(card.top() >= feed.top() && card.top() < feed.bottom(), "{card:?} starts inside {feed:?}");
    }

    #[gpui::test]
    fn a_feed_opens_at_its_newest_card_and_stays_there_as_cards_come(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        draw(visual);
        for newest in [50, 51] {
            view.update(visual, |v, cx| v.apply(read((0..=newest).map(|n| note(&format!("i-{n}"), n * DAY, false)).collect()), cx));
            draw(visual);
            let top = view.read_with(visual, |v, _| v.list.logical_scroll_top());
            assert_eq!((top.item_ix, top.offset_in_item), (0, gpui::px(0.0)), "with {newest} as the newest");
        }
    }

    #[gpui::test]
    fn a_chart_in_the_column_takes_its_own_clicks(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let series = json!([{"name": "p95", "values": [1, 2]}, {"name": "p50", "values": [1, 1]}]);
        let chart = json!({"id": "a", "title": "a", "kind": "chart", "level": "info", "last_event_at": 1, "data": {"title": "Latency", "start": 0, "step": 60, "series": series}});
        view.update(visual, |v, cx| v.apply(read(vec![Item::from_row(&chart).unwrap()]), cx));
        draw(visual);
        for part in ["chart-legend-0", "chart-table-toggle"] {
            let control = visual.debug_bounds(part).unwrap_or_else(|| panic!("{part} is drawn"));
            visual.simulate_click(control.center(), gpui::Modifiers::none());
            draw(visual);
            assert_eq!(selected(&view, visual), None, "{part} does not open the card");
        }
    }

    #[gpui::test]
    fn a_picture_goes_with_the_card_that_showed_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        for digest in ["old", "new"] {
            let row = json!({"id": "a", "title": "a", "kind": "image", "level": "info", "last_event_at": 1, "data": {"width": 64, "height": 32, "digest": digest}});
            view.update(visual, |v, cx| v.apply(read(vec![Item::from_row(&row).unwrap()]), cx));
            draw(visual);
            let kept = view.read_with(visual, |v, _| v.pictures.keys().cloned().collect::<Vec<_>>());
            assert_eq!(kept, [("a".to_owned(), digest.to_owned())]);
        }
    }

    #[gpui::test]
    fn a_pull_request_opened_before_it_is_read_asks_for_its_checks_then(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| {
            v.open_card("a", cx);
            assert!(v.pull.is_none());
            v.apply(read(vec![pr("a", 1, false, "octo")]), cx);
            assert_eq!(v.pull.as_ref().map(|(id, _)| id.as_str()), Some("a"));
        });
    }

    #[gpui::test]
    fn dragging_the_panels_edge_gives_the_feed_less_room(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        visual.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
        view.update(visual, |v, cx| {
            v.apply(read(vec![note("a", 1, false)]), cx);
            v.select("a".into(), cx);
        });
        draw(visual);
        let width = |visual: &mut gpui::VisualTestContext| visual.debug_bounds("inbox-feed").unwrap().size.width;
        let (before, edge) = (width(visual), visual.debug_bounds("inbox-card-edge").unwrap().center());
        let to = gpui::point(edge.x - gpui::px(60.0), edge.y);
        visual.simulate_mouse_down(edge, gpui::MouseButton::Left, gpui::Modifiers::none());
        draw(visual);
        visual.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
        draw(visual);
        assert!(width(visual) < before, "the feed was {before:?} wide and is {:?}", width(visual));
    }

    #[gpui::test]
    fn every_link_of_an_item_belongs_to_the_items_machine(cx: &mut gpui::TestAppContext) {
        use super::pull::{CheckRow, PullDetail};
        use crate::links::click_tests::{Opened, PREVIEW, PREVIEW_HERE, click_body, opened_by};
        cx.update(ktrlr_shell::init);
        for (id, opened) in [("box/i-1", Opened::On("box".into(), 3000)), ("i-1", Opened::Here(PREVIEW_HERE.into()))] {
            let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
            let url = "http://127.1:3000/x";
            let item = Item::from_row(&json!({"id": id, "title": "Try it", "url": url, "kind": "pr", "state": "open", "last_event_at": 1, "body": PREVIEW, "data": {}})).unwrap();
            let checks = vec![CheckRow { name: "build".into(), check: crate::status::Check::Failing, url: url.into() }];
            view.update(visual, |v, cx| {
                v.apply(read(vec![item]), cx);
                v.select(id.into(), cx);
                v.apply_pull(id.into(), Ok(PullDetail { reviewers: vec![], checks }), cx);
            });
            assert_eq!(click_body(visual, &format!("inbox-body-panel-{id}-{}", PREVIEW.len())), opened, "the body of {id}");
            for part in ["inbox-open-url", "inbox-check-0"] {
                let bounds = visual.debug_bounds(part).unwrap_or_else(|| panic!("{part} is drawn"));
                assert_eq!(opened_by(visual, |cx| cx.simulate_click(bounds.center(), gpui::Modifiers::none())), opened, "{part} of {id}");
            }
            let by_key = opened_by(visual, |cx| {
                act(&view, cx, "inbox.open_url", json!({})).unwrap();
            });
            assert_eq!(by_key, opened, "the o key on {id}");
        }
    }

    #[gpui::test]
    fn an_opened_pull_request_shows_its_reviewers_and_checks_and_p_closes_it(cx: &mut gpui::TestAppContext) {
        use super::pull::{CheckRow, PullDetail, Reviewer};
        use crate::status::{Check, Review};
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let detail = PullDetail {
            reviewers: vec![Reviewer { login: "octo".into(), review: Review::Approved }],
            checks: vec![CheckRow { name: "build".into(), check: Check::Failing, url: "https://ci/1".into() }],
        };
        view.update(visual, |v, cx| {
            v.apply(read(vec![pr("a", 1, false, "octo")]), cx);
            v.select("a".into(), cx);
            v.apply_updates("b".into(), Ok(json!({"events": [{"summary": "x"}]})), cx);
            assert!(v.updates.is_none(), "so are updates for another card");
            v.apply_pull("b".into(), Ok(PullDetail::default()), cx);
            assert!(v.pull.is_none(), "an answer for an item that is no longer selected is dropped");
            v.apply_pull("a".into(), Ok(detail), cx);
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-reviewers").is_some() && visual.debug_bounds("inbox-checks").is_some());
        for part in ["inbox-opened", "inbox-status-line", "inbox-open-url", "inbox-copy-link", "inbox-archive", "inbox-card-actions", "inbox-card-open-url"] {
            assert!(visual.debug_bounds(part).is_some(), "{part} is drawn");
        }
        assert!(!view.read_with(visual, |v, _| v.keyboard), "a selection by click shows the card's actions only under the pointer");
        assert_eq!(act(&view, visual, "inbox.next", json!({})), Ok(json!({"selected": "a"})));
        assert!(view.read_with(visual, |v, _| v.keyboard), "a selection by key shows its card's actions");

        assert_eq!(act(&view, visual, "inbox.details", json!({})), Ok(json!({"details": false})));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-opened").is_none() && visual.debug_bounds("inbox-reviewers").is_none());
        assert_eq!(act(&view, visual, "inbox.details", json!({"show": true})), Ok(json!({"details": true})));
    }

    fn act(view: &gpui::Entity<InboxView>, cx: &mut gpui::VisualTestContext, name: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        view.update_in(cx, |v, window, cx| v.act(name, &args, window, cx))
    }

    fn selected(view: &gpui::Entity<InboxView>, cx: &mut gpui::VisualTestContext) -> Option<String> {
        view.read_with(cx, |v, _| v.selected().map(str::to_owned))
    }

    #[test]
    fn the_sort_orders_the_list_under_its_dividers_and_unread_first_stays_inside_each() {
        let now = 10 * DAY + 12 * 3_600_000;
        let times = [now - 1000, now - 2000, now - 3000, now - DAY, now - DAY - 1000];
        let unread = [false, true, true, true, false];
        assert_eq!(arrange(&times, &unread, Sort::Newest, now, 0), vec![(Bucket::Today, vec![0, 1, 2]), (Bucket::Yesterday, vec![3, 4])]);
        assert_eq!(arrange(&times, &unread, Sort::Oldest, now, 0), vec![(Bucket::Yesterday, vec![4, 3]), (Bucket::Today, vec![2, 1, 0])], "oldest still has its dividers");
        assert_eq!(arrange(&times, &unread, Sort::Unread, now, 0), vec![(Bucket::Today, vec![1, 2, 0]), (Bucket::Yesterday, vec![3, 4])], "an unread item never leaves its day");
        assert!(arrange(&[], &[], Sort::Unread, now, 0).is_empty());
        assert_eq!([Sort::Newest.next(), Sort::Oldest.next(), Sort::Unread.next()], [Sort::Oldest, Sort::Unread, Sort::Newest]);
        assert_eq!(Sort::from_name("unread"), Some(Sort::Unread));
        assert_eq!(Sort::from_name("nope"), None);
    }

    #[gpui::test]
    fn the_reading_keys_move_through_what_the_search_and_sort_show(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![pr("a", 3, true, "octo"), pr("b", 2, false, "mona"), pr("c", 1, true, "octo")]), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-sort").is_some(), "the sort control is always there");

        let moves: Vec<_> = ["inbox.next", "inbox.next", "inbox.next", "inbox.next", "inbox.prev", "inbox.prev", "inbox.prev"]
            .iter()
            .map(|c| {
                act(&view, visual, c, json!({})).unwrap();
                selected(&view, visual)
            })
            .collect();
        assert_eq!(moves, [Some("a"), Some("b"), Some("c"), Some("c"), Some("b"), Some("a"), Some("a")].map(|s| s.map(str::to_owned)), "the first press takes the first row, and both ends hold");

        act(&view, visual, "inbox.search", json!({"query": "author:octo"})).unwrap();
        assert_eq!(view.read_with(visual, |v, _| v.visible_ids()), ["a", "c"]);
        assert_eq!(act(&view, visual, "inbox.next", json!({})).unwrap()["selected"], "c", "j skips what the search hides");
        view.read_with(visual, |v, _| assert_eq!(v.kept_query.as_str(), "author:octo"));

        act(&view, visual, "inbox.search", json!({"query": "is:unread nobody"})).unwrap();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-list-empty").is_some(), "a search that matches nothing says so");
        assert!(visual.debug_bounds("inbox-sort").is_some(), "the sort stays");

        assert_eq!(act(&view, visual, "inbox.escape", json!({})).unwrap()["query"], "", "Esc clears the search first");
        assert_eq!(selected(&view, visual), Some("c".to_owned()), "and leaves the selection");
        assert_eq!(act(&view, visual, "inbox.escape", json!({})).unwrap()["selected"], json!(null), "then the selection goes");

        let only = visual.debug_bounds("inbox-unread-only").expect("the segment is drawn");
        visual.simulate_click(only.center(), gpui::Modifiers::none());
        view.read_with(visual, |v, _| assert_eq!((v.kept_query.as_str(), v.visible_ids().len()), ("is:unread", 2), "the segment writes the search"));
        view.update_in(visual, |v, window, cx| v.show_unread_only(false, window, cx));

        assert_eq!(act(&view, visual, "inbox.sort", json!({"order": "unread"})).unwrap()["order"], "unread");
        assert_eq!(view.read_with(visual, |v, _| v.visible_ids()), ["a", "c", "b"], "unread ahead of read inside the divider");
        assert!(act(&view, visual, "inbox.sort", json!({"order": "sideways"})).is_err());
        assert_eq!(act(&view, visual, "inbox.sort", json!({})).unwrap()["order"], "newest", "no order goes to the next");
        assert!(act(&view, visual, "inbox.open_url", json!({})).is_err(), "nothing is selected, and an item with no link has nothing to open");
    }

    /// Hayden: the filter could not be clicked or typed into. The view's own mouse-down took the keyboard back from the field.
    #[gpui::test]
    fn a_click_puts_the_keyboard_in_the_filter_and_typing_searches(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![pr("a", 1, false, "octo"), pr("b", 1, false, "mona")]), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-refresh").is_some(), "Refresh sits with the bar's icons");
        let field = visual.debug_bounds("inbox-search-field").expect("the filter is drawn");
        visual.simulate_click(field.center(), gpui::Modifiers::none());
        view.update_in(visual, |v, window, cx| assert!(v.typing(window, cx), "the click leaves the keyboard in the filter"));
        visual.simulate_keystrokes("a u t h o r : o c t o");
        view.read_with(visual, |v, cx| assert_eq!(v.search.read(cx).text(cx), "author:octo"));
        assert_eq!(view.read_with(visual, |v, _| v.visible_ids()), ["a"], "the typed query filters the list");
    }

    #[gpui::test]
    fn the_keys_leave_the_letters_to_the_search_box_and_the_tab_restores_its_query_and_sort(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "query": "kind:pr", "sort": "oldest"}), window, cx));
        view.read_with(visual, |v, _| assert_eq!((v.kept_query.as_str(), v.sort, v.query.is_empty()), ("kind:pr", Sort::Oldest, false)));
        view.update_in(visual, |v, window, cx| {
            assert!(!v.typing(window, cx), "the keys apply while nothing is being typed");
            v.act("inbox.search", &json!({}), window, cx).unwrap();
            assert!(v.typing(window, cx), "/ puts the keyboard in the box, and the keys give way to it");
        });
    }

    #[test]
    fn a_pull_request_state_shows_in_the_status_words() {
        assert_eq!(state_look("open"), ("Open".to_owned(), PrState::Open.tone()));
        assert_eq!(state_look("merged").0, PrState::Merged.label());
        assert_eq!(state_look("triaged"), ("triaged".to_owned(), Tone::Neutral));
    }
}
