//! The inbox: a sidebar panel that lists the inboxes of every machine's workflows (`panel`) and a
//! view tab per inbox (`{ "view": "inbox", "props": { "inbox": "<machine>/<id>" } }`): its cards in one
//! column (`card`), read in place or two lines each, and the opened card in a side panel. The daemon owns everything: both only read through `inbox.*` ops
//! and read again when an `inbox.*` event moves `daemon::inbox_changes`.

mod card;
pub mod handoff;
pub mod header;
pub mod panel;
pub mod pull;
pub mod query;
mod question;

use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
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
use ktrlr_card::{Bucket, CARDS, NOTIFY, group_by_day};
use pull::PullDetail;
use query::Query;

/// The opened card. Every inbox tab shares one width.
const PANEL: Spec = Spec { key: "inbox.card", side: Side::Right, default: side_width::Size::Px(392.0), min: 280.0, max_share: 0.6 };

pub const VIEW: &str = "inbox";
/// The sidebar section id of the panel, and the content id its view answers to.
pub const SECTION: &str = "inbox";
pub const PANEL_VIEW: &str = "inbox-panel";

/// How long a pull request stays selected before the pane asks GitHub about it, so `j` held down asks nothing.
const PR_DWELL: Duration = Duration::from_millis(300);
const UNREAD: &str = "is:unread";
const SESSION_TITLE: &str = "Session inbox";
/// Items one read asks for. Paging comes with the reading keys.
const ITEM_LIMIT: usize = 200;
/// The hover group of a card: its actions show under the pointer, and its age gives them the place.
const CARD: &str = "inbox-card";
/// The card's text, the day headings and the feed's name start here: a bar's own padding, as in the conversation's header (Hayden,
/// t-52v99iuv).
const CARD_INSET: f32 = ui::shell::BAR_PAD;
/// The card actions that show under the pointer, and the gaps between them: an open card's Archive shows all the time beside them, an
/// archived card's Move back to the inbox is among them. A card keeps this room, so its actions never cover its words.
const CARD_ACTIONS: f32 = 5.0 * sidebar_icons::ROW_BUTTON + 4.0 * 2.0;
/// A list narrower than this puts a card's icon, label and time on a line of their own over its title.
const NARROW_LIST: f32 = 520.0;
/// A pane narrower than this has no room for a panel beside the list, so an opened card takes it whole.
const NARROW_PANE: f32 = PANEL.min + 360.0;
/// Narrower than this, a list's bar has no room for All and Unread: they move into its ... menu.
const FOLD_SHOW: f32 = 330.0;
/// How long a question card stays in the list after its ask ended, so the answer can be seen before the card goes to Archived.
const SETTLED_HOLD: Duration = Duration::from_millis(2500);
/// The room a day heading takes, also while it stays at the top of the list.
const DAY_ROW: f32 = tokens::size::LIST_HEADING;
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
    /// The ask of a question card as it is now. None once it is gone.
    ask: Option<Value>,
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
            Activity { summary: text(e, "summary").to_owned(), when: time::ago_at(at, now_secs), marker: ktrlr_card::update_marker(text(e, "transition")), strong: text(e, "attention") == "activity" }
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
            ask: question::ask_of(row),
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
        /// What the menu's mark entry sets, read or unread. None for an archived card.
        mark_read: Option<bool>,
        anchor: Option<Bounds<Pixels>>,
    },
    /// A setting of this inbox and its word: `notify` (`every`, `urgent`, `muted`) or `cards` (`full`, `short`).
    Set(&'static str, &'static str),
    /// Run a window command on an item from the opened card's buttons: `inbox.start_session` or `inbox.send`.
    Command(&'static str, Value),
}

impl EventEmitter<InboxViewEvent> for InboxView {}

/// What `inbox.list` says about this inbox.
#[derive(Clone, Debug, Default, PartialEq)]
struct Feed {
    /// The inbox a session has by now.
    inbox: Option<String>,
    title: Option<String>,
    notify: Option<String>,
    /// How much of a card the list shows. None, as every field here, for an inbox that no machine named.
    cards: Option<String>,
    /// Why its machine cannot be reached.
    problem: Option<String>,
}

impl Feed {
    fn from_reply(reply: &Value, inbox: &str) -> Feed {
        let listing = panel::Listing::from_reply(reply);
        let at = listing.inboxes.iter().position(|i| i.id == inbox);
        let machine = machine_of(inbox);
        Feed {
            inbox: None,
            title: at.map(|at| listing.inboxes[at].title.clone()),
            notify: at.and_then(|at| reply["inboxes"][at]["notify"].as_str()).map(str::to_owned),
            cards: at.and_then(|at| reply["inboxes"][at]["cards"].as_str()).map(str::to_owned),
            problem: listing.machines.iter().find(|m| m.name == machine).and_then(panel::MachineEntry::problem),
        }
    }
}

/// What `inbox.list` says for a session: its own inbox, or no row while it has no card.
fn session_feed(reply: &Value, session: &str) -> Feed {
    let inbox = panel::Listing::from_reply(reply).inboxes.first().map(|i| i.id.clone());
    let none_yet = format!("{}/", crate::address::machine_name(session));
    let feed = Feed::from_reply(reply, inbox.as_deref().unwrap_or(&none_yet));
    Feed { inbox, title: Some(SESSION_TITLE.to_owned()), ..feed }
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
    /// `<machine>/<id>`. The id is empty while a session has no inbox yet.
    inbox: String,
    /// The session whose own inbox shows, instead of one a person made. It gets that inbox with its first card.
    session: Option<String>,
    title: Option<String>,
    items: Vec<Item>,
    loaded: bool,
    error: Option<String>,
    /// Why the inbox's machine cannot be reached.
    problem: Option<String>,
    notify: Option<String>,
    /// How much of a card the list shows, `full` until the inbox says so.
    cards: String,
    /// The feed's settings, open under their button.
    settings: Option<(ui::MenuAt, ui::MenuList)>,
    selected: Option<String>,
    /// The archived items, read when the Archived group first opens, and again on each change after that.
    archived: Vec<Item>,
    archived_open: bool,
    archived_loaded: bool,
    /// The updates of the opened card, or why they did not load, by item id.
    updates: Option<(String, Result<Vec<Value>, String>)>,
    /// The card whose updates were asked for and have not answered yet.
    updates_asked: Option<String>,
    /// How many reads of the cards were sent, and the number of the newest one shown.
    reads_sent: u64,
    read_shown: u64,
    /// The reviewers and checks of the opened pull request, by item id.
    pull: Option<(String, ui::Load<PullDetail>)>,
    /// Whether a short feed shows the selected card in the panel (`p`). The tab keeps it.
    details: bool,
    /// Someone opened the selected card, so it stays open in a full feed and while the pane gets narrower or wider. The tab keeps which one.
    opened: bool,
    /// The opened card the tab holds in its props, so a change is kept once.
    kept_open: Option<String>,
    /// The selection moved while an opened card had the whole pane, so the list goes to it when it comes back.
    moved_unseen: bool,
    /// Its pane is the only one of its tab.
    own_tab: bool,
    /// The long cards that show their whole text in the list.
    whole: HashSet<String>,
    /// The time of the change that a card's read mark sent from here covers, before a read of the feed says so too.
    marked: HashMap<String, i64>,
    /// A card opened before it was read: it is marked once it is there.
    mark_when_read: Option<String>,
    /// How many rows are off the top of the list. None when the list went somewhere on its own, which reads nothing.
    passed: Option<usize>,
    /// The card to move out from under the day heading that stays at the top.
    uncover: Option<String>,
    pane_width: Rc<Cell<Pixels>>,
    list_width: Rc<Cell<Pixels>>,
    /// The widths the last frame drew: no room for a panel, and a narrow list.
    narrow_pane: bool,
    narrow_list: bool,
    /// The last frame's list was too narrow for All and Unread in its bar.
    fold_show: bool,
    /// The filter field shows in the bar: Search or `/` opened it, and Esc closes it. A filter that is set keeps it there.
    search_open: bool,
    /// The pictures of image cards, by item id and digest, so a picture that changed is read again.
    pictures: HashMap<(String, String), Picture>,
    questions: question::Questions,
    /// Asks the person answered here, whose cards are still open.
    answered: HashSet<String>,
    /// Question cards the daemon archived when their ask ended, still drawn in the list for a moment (`SETTLED_HOLD`).
    settling: HashSet<String>,
    /// A timer runs that lets the settling cards go.
    letting_go: bool,
    /// Their moment is over, and they wait for the pointer to leave the list.
    settled_wait_for_pointer: bool,
    /// Cards archived from this window, which leave at once.
    archived_here: HashSet<String>,
    /// The pointer is over the list: nothing leaves it from under the pointer.
    pointer_in_list: bool,
    /// The person's typing lost its field with its question. The letters still to come are text, not the list's keys.
    cut_off: bool,
    /// The selection came from the keyboard, so its card shows the hover actions.
    keyboard: bool,
    focus: FocusHandle,
    /// Items that were unread when a read brought them. They stay bold while the tab is open, and in their place in the unread
    /// filter and sort, so reading moves nothing.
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
    _pull: Option<Task<()>>,
}

impl InboxView {
    pub fn from_props(props: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = props["session"].as_str().filter(|_| !props["inbox"].is_string()).map(daemon::own_id);
        let inbox = session.as_ref().map_or_else(|| props["inbox"].as_str().unwrap_or_default().to_owned(), |s| format!("{}/", crate::address::machine_name(s)));
        let query_text = props["query"].as_str().unwrap_or_default().to_owned();
        let kept_open = props["open"].as_str().map(str::to_owned);
        let search = cx.new(|cx| QueryField::new("inbox-search", "Filter", &query::GRAMMAR, window, cx).sidebar("Search by title or repo#num, or filter by author: repo: kind: state: tag: is:unread"));
        search.update(cx, |s, cx| s.set_text(query_text.clone(), false, window, cx));
        let search_events = cx.subscribe_in(&search, window, |this, _, event: &QueryEvent, window, cx| match event {
            QueryEvent::Change(text) => this.set_query(text, cx),
            QueryEvent::MenuClosed => this.focus.focus(window, cx),
            QueryEvent::Escape => {
                this.search_open = false;
                this.set_query_text("", window, cx);
                this.focus.focus(window, cx);
            }
        });
        let weak = cx.entity().downgrade();
        let settings_keys = cx.intercept_keystrokes(move |event, window, cx| {
            let handled = weak.update(cx, |this, cx| this.is_focused(window, cx) && this.settings_key(&event.keystroke, window, cx));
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
            title: session.is_some().then(|| SESSION_TITLE.to_owned()),
            session,
            items: Vec::new(),
            loaded: false,
            error: None,
            problem: None,
            notify: None,
            // None yet: a feed reads as full until its row says, and its first value is no change of size.
            cards: String::new(),
            settings: None,
            selected: kept_open.clone(),
            archived: Vec::new(),
            archived_open: false,
            archived_loaded: false,
            updates: None,
            updates_asked: None,
            reads_sent: 0,
            read_shown: 0,
            pull: None,
            pictures: HashMap::new(),
            questions: HashMap::new(),
            answered: HashSet::new(),
            settling: HashSet::new(),
            letting_go: false,
            settled_wait_for_pointer: false,
            archived_here: HashSet::new(),
            pointer_in_list: false,
            cut_off: false,
            details: props["details"].as_bool().unwrap_or(true),
            opened: kept_open.is_some(),
            scroll_to: kept_open.clone(),
            kept_open,
            moved_unseen: false,
            own_tab: false,
            whole: HashSet::new(),
            marked: HashMap::new(),
            mark_when_read: None,
            passed: Some(0),
            uncover: None,
            pane_width: Rc::default(),
            list_width: Rc::default(),
            narrow_pane: false,
            narrow_list: false,
            fold_show: false,
            search_open: false,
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
            actions: Vec::new(),
            anchors: ui::Anchors::default(),
            _watch: watch,
            _events: vec![search_events, settings_keys],
            _pull: None,
        };
        cx.on_release(|this: &mut Self, cx| this.pictures.drain().for_each(|(_, picture)| free(picture, cx))).detach();
        view.load(cx);
        view
    }

    pub fn inbox(&self) -> &str {
        &self.inbox
    }

    pub fn set_own_tab(&mut self, own_tab: bool, cx: &mut Context<Self>) {
        if self.own_tab != own_tab {
            self.own_tab = own_tab;
            cx.notify();
        }
    }

    /// What a read of the inbox brings.
    #[cfg(test)]
    pub fn read_for_test(&mut self, title: &str, cards: &[Value], cx: &mut Context<Self>) {
        let feed = Feed { title: Some(title.to_owned()), ..Feed::default() };
        self.apply(Loaded { feed: Some(feed), items: Ok(cards.iter().filter_map(Item::from_row).collect()), actions: None }, cx);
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

    /// The items read again when an inbox changed, and on any news while the last read of the cards or of the opened card's
    /// updates failed (`daemon::read_again`).
    /// That read also reads the archived list and the opened card's updates again.
    fn read_again(&mut self) -> bool {
        daemon::read_again(&mut self.events_seen, daemon::inbox_changes(), self.error.is_some() || matches!(self.updates, Some((_, Err(_)))))
    }

    /// Whether the opened card shows without its updates, and nobody asked for them yet: it was restored or opened before the
    /// daemon answered, or their read failed.
    fn updates_missing(&self) -> bool {
        self.shows_details() && self.selected.as_ref().is_some_and(|id| self.updates_asked.as_ref() != Some(id) && !matches!(&self.updates, Some((shown, Ok(_))) if shown == id))
    }

    /// Takes the reply of read number `read`. Reads run side by side, so an older one can answer after a newer one, with the
    /// cards from before a change: it is dropped.
    fn apply_read(&mut self, read: u64, loaded: Loaded, cx: &mut Context<Self>) {
        if read <= self.read_shown {
            return;
        }
        self.read_shown = read;
        self.apply(loaded, cx);
    }

    /// Takes the reply of a read. A failed read keeps the cards it had, faded, with the reason in the strip.
    fn apply(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        self.loaded = true;
        if let Some(feed) = loaded.feed {
            self.inbox = feed.inbox.unwrap_or(std::mem::take(&mut self.inbox));
            self.problem = feed.problem;
            self.title = feed.title.or(self.title.take());
            self.notify = feed.notify.or(self.notify.take());
            // A machine that is away names no feed, so what it said last stays.
            if let Some(cards) = feed.cards.filter(|cards| *cards != self.cards) {
                // The panel stays as it was across a change of size, open with the same card or closed (Hayden, t-v9nrwsai). Full shows it
                // only for an opened card, and Short also for `details`, so both are set to what showed.
                let (known, shown) = (!self.cards.is_empty(), self.shows_details() && self.selected.is_some());
                self.cards = cards;
                if known {
                    self.opened = shown;
                }
                if known && !shown && !self.opens_on_ask() && self.details {
                    self.details = false;
                    cx.emit(InboxViewEvent::Keep("details", json!(false)));
                }
                self.keep_opened(cx);
                self.list.remeasure();
                self.load_opened(cx);
            }
        }
        if let Some(title) = self.title.clone().filter(|t| self.titled.as_ref() != Some(t)) {
            self.titled = Some(title.clone());
            cx.emit(InboxViewEvent::Titled(title));
        }
        if let Some(actions) = loaded.actions {
            self.actions = actions;
        }
        match loaded.items {
            Ok(mut items) => {
                self.error = None;
                self.keep_settled_questions(&mut items, cx);
                let successor = self.successor_in(&items);
                self.fresh.extend(items.iter().filter(|i| i.unread).map(|i| i.id.clone()));
                self.items = items;
                self.follow_successor(successor, cx);
                // Once a read shows the mark, a later unread is someone's own: another tab's, or another device's.
                self.marked.retain(|id, _| self.items.iter().any(|i| i.unread && &i.id == id));
                self.take_the_rows_ids();
                if let Some(id) = self.mark_when_read.take_if(|id| self.items.iter().any(|i| &i.id == id)) {
                    self.mark(vec![id], cx);
                }
                if self.updates_missing() {
                    self.load_opened(cx);
                }
                self.cards_changed(cx);
                self.list.remeasure();
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// A question card whose ask ended leaves for Archived, but stays drawn a moment so the person sees how it ended, and while the
    /// pointer is over the list, so nothing moves under it (Hayden, t-edmmurvj). A card archived from this window goes at once.
    fn keep_settled_questions(&mut self, items: &mut Vec<Item>, cx: &mut Context<Self>) {
        let left: Vec<Item> = self.items.iter().filter(|old| old.kind == "question" && !self.archived_here.contains(&old.id) && !items.iter().any(|i| i.id == old.id)).cloned().collect();
        self.archived_here.retain(|id| items.iter().any(|i| &i.id == id));
        if left.is_empty() {
            return;
        }
        for item in left {
            self.settling.insert(item.id.clone());
            items.push(item);
        }
        // A card that just left gets its own moment, also when the ones before it wait only for the pointer.
        self.settled_wait_for_pointer = false;
        items.sort_by_key(|i| std::cmp::Reverse(i.last_event_at));
        self.load_archived(cx);
        self.let_go_later(cx);
    }

    fn let_go_later(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.letting_go, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLED_HOLD).await;
            let _ = this.update(cx, |this, cx| {
                this.letting_go = false;
                // An opened card that has the whole pane hides the list, which then gets no hover-out.
                if this.narrow_pane && this.opened().is_some() {
                    this.pointer_in_list = false;
                }
                if this.pointer_in_list {
                    this.settled_wait_for_pointer = true;
                } else {
                    this.let_go(cx);
                }
            });
        })
        .detach();
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.settled_wait_for_pointer = false;
        let settling = std::mem::take(&mut self.settling);
        let items: Vec<Item> = self.items.iter().filter(|i| !settling.contains(&i.id)).cloned().collect();
        let successor = self.successor_in(&items);
        self.items = items;
        self.follow_successor(successor, cx);
        self.list.remeasure();
        cx.notify();
    }

    /// The pointer left the list: what waited for that goes now.
    fn pointer_left_list(&mut self, cx: &mut Context<Self>) {
        self.pointer_in_list = false;
        if self.settled_wait_for_pointer {
            self.let_go(cx);
        }
    }

    /// Cards an archive from this window takes out of the list, which do not wait as a settled question does.
    pub fn archived_here(&mut self, items: &[String]) {
        self.archived_here.extend(items.iter().cloned());
    }

    /// The archive of `item` failed, so it stays, and leaves later as any other card does.
    pub fn archive_failed(&mut self, item: &str) {
        self.archived_here.remove(item);
    }

    /// When the selected open card left the list, the card that takes its place: the next one down, else the one above (Hayden,
    /// t-edmmurvj). None while it is still there, Some(None) when no card is left.
    fn successor_in(&self, items: &[Item]) -> Option<Option<String>> {
        let selected = self.selected.as_ref()?;
        if items.iter().any(|i| &i.id == selected) {
            return None;
        }
        let order = self.visible_ids();
        let at = order.iter().position(|id| id == selected)?;
        Some(order[at + 1..].iter().chain(order[..at].iter().rev()).find(|id| items.iter().any(|i| &i.id == *id)).cloned())
    }

    fn follow_successor(&mut self, successor: Option<Option<String>>, cx: &mut Context<Self>) {
        match successor {
            Some(Some(next)) => {
                // A card that had the whole pane gives the list back, with the next card selected in it.
                if self.narrow_pane {
                    self.opened = false;
                }
                self.select(next.clone(), cx);
                self.scroll_to = Some(next);
            }
            Some(None) => {
                self.selected = None;
                self.keep_opened(cx);
            }
            None => {}
        }
    }

    /// A card asked for before it was read may have been named without its machine, or with it. From here on it has the id of its row.
    fn take_the_rows_ids(&mut self) {
        for asked in [&mut self.selected, &mut self.scroll_to, &mut self.mark_when_read].into_iter().flatten() {
            if let Some(row) = self.items.iter().chain(&self.archived).find(|i| header::bare(&i.id) == header::bare(asked)) {
                asked.clone_from(&row.id);
            }
        }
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
        let choices = |choices: &'static [ktrlr_card::Choice], now: Option<&str>| {
            let now = now.map(str::to_owned);
            choices.iter().map(move |choice| ui::MenuEntry::item(choice.word, choice.label, None, now.as_deref() == Some(choice.word)).detail(choice.about))
        };
        let mut entries = Vec::new();
        if self.fold_show {
            let unread = self.unread_only();
            entries.push(ui::MenuEntry::Label("Show".into()));
            entries.extend([("show:all", "All", !unread), ("show:unread", "Unread", unread)].map(|(id, label, on)| ui::MenuEntry::item(id, label, None, on)));
        }
        entries.push(ui::MenuEntry::Label("Sort".into()));
        entries.extend([Sort::Newest, Sort::Oldest, Sort::Unread].map(|sort| ui::MenuEntry::item(format!("sort:{}", sort.name()), sort.label(), None, self.sort == sort)));
        entries.push(ui::MenuEntry::Separator);
        entries.push(ui::MenuEntry::item("refresh", "Refresh", Some(Icon::Retry), false));
        entries.push(ui::MenuEntry::item("archive-read", "Archive all read", Some(Icon::Archive), false));
        // A session's inbox takes only Short and Full from a person, and it never notifies: its questions do that themselves.
        entries.push(ui::MenuEntry::Label("Cards in the list".into()));
        entries.extend(choices(&CARDS, Some(&self.cards)));
        if self.session.is_none() {
            entries.push(ui::MenuEntry::Label("Notify me about".into()));
            entries.extend(choices(&NOTIFY, self.notify.as_deref()));
        }
        entries
    }

    fn pick_setting(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id.split_once(':') {
            Some(("show", what)) => return self.show_unread_only(what == "unread", window, cx),
            Some(("sort", name)) => return Sort::from_name(name).into_iter().for_each(|sort| self.set_sort(sort, cx)),
            _ if id == "refresh" => return self.refresh(cx),
            _ if id == "archive-read" => return cx.emit(InboxViewEvent::Command("inbox.archive_read", json!({ "inbox": self.inbox }))),
            _ => {}
        }
        for (setting, choices) in [("notify", &NOTIFY[..]), ("cards", &CARDS[..])] {
            if let Some(choice) = choices.iter().find(|choice| choice.word == id) {
                cx.emit(InboxViewEvent::Set(setting, choice.word));
            }
        }
    }

    /// No workflow fills a session's inbox, so there is only its list to read again.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.refresh_session(cx) {
            cx.emit(InboxViewEvent::Refresh);
        }
    }

    /// Reads a session's inbox again. False for any other inbox.
    pub fn refresh_session(&mut self, cx: &mut Context<Self>) -> bool {
        if self.session.is_some() {
            self.load(cx);
        }
        self.session.is_some()
    }

    #[cfg(test)]
    pub fn reads_sent(&self) -> u64 {
        self.reads_sent
    }

    fn settings_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let entries = self.settings_entries();
        let Some((_, list)) = &mut self.settings else { return false };
        match list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => {
                self.pick_setting(&id, window, cx);
                self.settings = None;
            }
            ui::MenuKey::Dismiss => self.settings = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    /// Whether a card has the unread mark.
    fn unread_now(&self, item: &Item) -> bool {
        item.unread && self.marked.get(&item.id).is_none_or(|up_to| *up_to < item.last_event_at)
    }

    /// Whether a card was unread at some time in this visit.
    fn was_unread(&self, item: &Item) -> bool {
        !item.archived() && (item.unread || self.fresh.contains(&item.id))
    }

    fn is_short(&self) -> bool {
        self.cards == "short"
    }

    fn toggle_whole(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.whole.remove(id) {
            self.whole.insert(id.to_owned());
        }
        if let Some(at) = self.row_of(id) {
            self.list.remeasure_items(at..at + 1);
            // Folded from somewhere in its text, the card would leave the list at whatever comes after it.
            let top = self.list.logical_scroll_top();
            if top.item_ix == at && top.offset_in_item > px(0.0) {
                self.scroll_to_top(id.to_owned());
            }
        }
        cx.notify();
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|row| matches!(row, Row::Card(card) if card == id))
    }

    /// Marks cards read, up to the change that shows. A mark that does not reach the daemon comes off again.
    fn mark(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let marks: Vec<(String, i64)> = self.items.iter().filter(|i| ids.contains(&i.id) && self.unread_now(i)).map(|i| (i.id.clone(), i.last_event_at)).collect();
        if marks.is_empty() {
            return;
        }
        self.marked.extend(marks.iter().cloned());
        cx.notify();
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let send = move || -> Vec<String> {
                let failed =
                    |(id, up_to): &(String, i64)| daemon::call("inbox_item.mark", json!({ "item": id, "up_to": up_to })).map_err(|e| tracing::info!("inbox_item.mark: {}", e.message)).is_err();
                marks.into_iter().filter(failed).map(|(id, _)| id).collect()
            };
            let failed = cx.background_executor().spawn(async move { send() }).await;
            if !failed.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    failed.iter().for_each(|id| _ = this.marked.remove(id));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Marks a card unread again. The daemon's event brings the mark; it shows here at once.
    fn mark_unread(&mut self, id: &str, cx: &mut Context<Self>) {
        self.marked.remove(id);
        self.fresh.insert(id.to_owned());
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.unread = true;
        }
        cx.notify();
        if cfg!(test) {
            return;
        }
        let id = id.to_owned();
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = daemon::call("inbox_item.mark", json!({ "item": id, "read": false })) {
                    tracing::info!("inbox_item.mark: {}", e.message);
                }
            })
            .detach();
    }

    /// What marking a card would do now: read it, or make it unread. None for an archived card, which is neither.
    pub(super) fn mark_would_read(&self, item: &Item) -> Option<bool> {
        (!item.archived()).then(|| self.unread_now(item))
    }

    /// Marks the cards that went off the top of the list since the last frame. A list that moved on its own, to a card that was asked
    /// for, starts over from where it is.
    fn mark_passed(&mut self, cx: &mut Context<Self>) {
        // A drag of the scrollbar is a jump too: the cards it flies past were not read.
        if self.list.is_scrollbar_dragging() {
            self.passed = None;
            return;
        }
        let now = self.rows_off_the_top();
        if let Some(before) = self.passed.filter(|before| *before < now) {
            let went = self.rows[before..now].iter().filter_map(|row| if let Row::Card(id) = row { Some(id.clone()) } else { None }).collect();
            self.mark(went, cx);
        }
        self.passed = Some(now);
    }

    /// Whether the list has to draw once more on its own. The next frame can otherwise be the person's own scroll, which `settle` must not
    /// undo, and which `mark_passed` must count from the rows as they are now.
    fn needs_a_frame(&self) -> bool {
        self.uncover.is_some() || (self.passed.is_none() && !self.list.is_scrollbar_dragging())
    }

    fn rows_off_the_top(&self) -> usize {
        let top = self.list.logical_scroll_top();
        let edge = self.list.viewport_bounds().top() + self.held_heading().map_or(px(0.0), |_| z(DAY_ROW));
        let covered = |ix: &usize| self.list.bounds_for_item(*ix).is_some_and(|row| row.bottom() <= edge);
        let from = top.item_ix.min(self.rows.len());
        (from..self.rows.len()).take_while(covered).last().map_or(from, |last| last + 1)
    }

    /// The day whose heading has scrolled away while its cards still show, and how far the next heading has pushed it out.
    fn held_heading(&self) -> Option<(Bucket, Pixels)> {
        let top = self.list.logical_scroll_top();
        let heading = |row: &Row| matches!(row, Row::Day(_) | Row::Archived);
        let at = self.rows.iter().take(top.item_ix + 1).rposition(heading)?;
        let Row::Day(day) = self.rows[at] else { return None };
        if at == top.item_ix && top.offset_in_item <= px(0.0) {
            return None;
        }
        let next = self.rows.iter().skip(at + 1).position(heading).and_then(|next| self.list.bounds_for_item(at + 1 + next));
        let room = next.map_or(z(DAY_ROW), |next| next.top() - self.list.viewport_bounds().top());
        Some((day, (room - z(DAY_ROW)).min(px(0.0))))
    }

    /// Puts a card's title at the top of the list.
    fn scroll_to_top(&mut self, id: String) {
        let Some(at) = self.row_of(&id) else { return };
        self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.0) });
        self.passed = None;
        self.uncover = Some(id);
    }

    /// Moves a card that the list scrolled to out from under the day's heading. The heading's place is known only once the rows above
    /// the card are laid out, so a far jump settles one frame later.
    fn settle(&mut self, window: &mut Window) {
        let Some(id) = &self.uncover else { return };
        // The card left the list: archived elsewhere, or a filter hides it.
        let Some(at) = self.row_of(id) else {
            self.uncover = None;
            return;
        };
        // An opened card has the pane and the list is not drawn: no frame would bring the row's place until the list comes back.
        if self.narrow_pane && self.opened().is_some() {
            self.uncover = None;
            self.moved_unseen = true;
            return;
        }
        // The person scrolled past it.
        if at < self.list.logical_scroll_top().item_ix {
            self.uncover = None;
            return;
        }
        let Some(card) = self.list.bounds_for_item(at) else {
            window.request_animation_frame();
            return;
        };
        self.uncover = None;
        let edge = self.list.viewport_bounds().top() + self.held_heading().map_or(px(0.0), |_| z(DAY_ROW));
        if card.top() < edge {
            self.list.scroll_by(card.top() - edge);
            self.passed = None;
        }
    }

    /// The open list as the view draws it: filtered by the query, under its dividers, in the chosen order.
    fn open_layout(&self) -> Vec<(Bucket, Vec<&Item>)> {
        let shown: Vec<&Item> = self.items.iter().filter(|i| self.query.matches(i, self.was_unread(i))).collect();
        let times: Vec<i64> = shown.iter().map(|i| i.last_event_at).collect();
        let unread: Vec<bool> = shown.iter().map(|i| self.was_unread(i)).collect();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        arrange(&times, &unread, self.sort, now_ms, time::local_offset_now()).into_iter().map(|(b, at)| (b, at.into_iter().map(|i| shown[i]).collect())).collect()
    }

    /// The archived items the query lets through, by when they were archived, newest first unless the sort says oldest.
    fn archived_shown(&self) -> Vec<&Item> {
        let mut shown: Vec<&Item> = self.archived.iter().filter(|i| !self.settling.contains(&i.id) && self.query.matches(i, false)).collect();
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
        // At the end of the list nothing moved, so the hidden list keeps its place.
        if self.narrow_pane && self.opened().is_some() && self.selected.as_ref() == Some(&id) {
            return Some(id);
        }
        self.keyboard = true;
        self.select(id.clone(), cx);
        self.moved_unseen = self.narrow_pane && self.opened().is_some();
        self.scroll_to = Some(id.clone());
        Some(id)
    }

    /// Selects a card, opens it in the panel and scrolls to it: from a notification, or `inbox.open` with an item.
    pub fn open_card(&mut self, item: &str, cx: &mut Context<Self>) {
        let known = self.items.iter().chain(&self.archived).find(|i| header::bare(&i.id) == header::bare(item)).map(|i| i.id.clone());
        let read = known.is_none();
        let id = known.unwrap_or_else(|| header::bare(item).to_owned());
        self.keyboard = false;
        self.select(id.clone(), cx);
        self.opened = true;
        self.show_details(true, cx);
        self.scroll_to = Some(id);
        if read {
            self.load(cx);
        }
    }

    /// Opens or closes the selected card. A short feed in a wide pane also shows or hides its panel, which follows the selection.
    fn show_details(&mut self, show: bool, cx: &mut Context<Self>) {
        self.opened = show && self.selected.is_some();
        if !self.opens_on_ask() && self.details != show {
            self.details = show;
            cx.emit(InboxViewEvent::Keep("details", json!(show)));
        }
        if !show && std::mem::take(&mut self.moved_unseen) {
            self.scroll_to = self.selected.clone();
        }
        self.keep_opened(cx);
        self.load_opened(cx);
        cx.notify();
    }

    /// Has the tab hold the opened card, so a restart shows it again.
    fn keep_opened(&mut self, cx: &mut Context<Self>) {
        let open = self.selected.clone().filter(|_| self.opened);
        if self.kept_open != open {
            self.kept_open = open.clone();
            cx.emit(InboxViewEvent::Keep("open", json!(open)));
        }
    }

    fn opens_on_ask(&self) -> bool {
        !self.is_short() || self.narrow_pane
    }

    fn shows_details(&self) -> bool {
        // A card can be opened before the feed's row says that its cards are short.
        self.opened || (!self.opens_on_ask() && self.details)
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
                    None => self.open_search(window, cx),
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
                if self.opens_on_ask() && self.opened().is_some() {
                    self.show_details(false, cx);
                } else if !self.query.is_empty() || self.search_open {
                    self.search_open = false;
                    self.set_query_text("", window, cx);
                } else if self.selected.take().is_some() {
                    self.opened = false;
                    self.keep_opened(cx);
                    self.updates = None;
                    self.pull = None;
                    cx.notify();
                }
                Ok(json!({ "query": self.kept_query, "selected": self.selected }))
            }
            "inbox.details" => {
                // A key binding gives its argument as text.
                let show = args["show"].as_bool().or_else(|| args["show"].as_str()?.parse().ok()).unwrap_or(!self.shows_details());
                self.show_details(show, cx);
                Ok(json!({ "details": self.shows_details() }))
            }
            "inbox.mark" => {
                let id = args["item"].as_str().or(self.selected.as_deref()).ok_or("no card is selected")?;
                let item = self.items.iter().find(|i| header::bare(&i.id) == header::bare(id)).ok_or("only an open card of this inbox can be marked")?;
                let (id, read) = (item.id.clone(), args["read"].as_bool().unwrap_or(self.unread_now(item)));
                if read {
                    self.mark(vec![id.clone()], cx)
                } else {
                    self.mark_unread(&id, cx)
                }
                Ok(json!({ "item": id, "read": read }))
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
            // A settling card shows how its ask ended: the archived copy has the ask as it is now.
            for held in self.items.iter_mut().filter(|i| self.settling.contains(&i.id)) {
                if let Some(now) = items.iter().find(|i| i.id == held.id) {
                    held.clone_from(now);
                }
            }
            self.archived = items;
            self.take_the_rows_ids();
            self.archived_loaded = true;
            self.mark_when_read.take_if(|id| self.archived.iter().any(|i| &i.id == id));
            // In neither list: the card is gone, and the next one selected was not opened.
            if self.opened && self.loaded && self.error.is_none() && self.selected_item().is_none() {
                self.opened = false;
                self.keep_opened(cx);
            }
            self.cards_changed(cx);
        }
        cx.notify();
    }

    /// The opened card, when the panel shows one.
    fn opened(&self) -> Option<&Item> {
        self.selected_item().filter(|_| self.shows_details())
    }

    /// Reads what the panel shows beyond the card: its updates, and a pull request's reviewers and checks.
    fn load_opened(&mut self, cx: &mut Context<Self>) {
        if !self.shows_details() {
            return;
        }
        let Some(id) = self.selected.clone() else { return };
        self.updates_asked = Some(id.clone());
        if cfg!(test) {
            return;
        }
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
        self.updates_asked.take_if(|asked| *asked == item);
        if self.selected.as_deref() != Some(item.as_str()) {
            return;
        }
        let events = result.map(|reply| reply["events"].as_array().cloned().unwrap_or_default()).inspect_err(|e| tracing::info!("inbox_item.show {item}: {e}"));
        // A failed refresh keeps the updates already shown: the next change of the inbox reads them again.
        if events.is_err() && matches!(&self.updates, Some((shown, Ok(_))) if *shown == item) {
            return;
        }
        self.updates = Some((item, events));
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
        self.reads_sent += 1;
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let (inbox, session) = (self.inbox.clone(), self.session.clone());
        let read = self.reads_sent;
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_executor().spawn(async move { fetch(&inbox, session.as_deref()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.apply_read(read, loaded, cx);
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

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.items.iter().any(|i| i.id == id) {
            self.mark(vec![id.clone()], cx);
        }
        let known = self.items.iter().chain(&self.archived).any(|i| i.id == id);
        self.mark_when_read = (!known).then(|| id.clone());
        self.selected = Some(id);
        self.scroll_to = None;
        self.updates = None;
        self.pull = None;
        self._pull = None;
        self.moved_unseen = false;
        self.keep_opened(cx);
        self.load_opened(cx);
        cx.notify();
    }

    /// The rows the column has now.
    fn layout(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let days = self.open_layout();
        // One section needs no heading, since each card has its time, but its last cards need the heading's Mark as read. A card that
        // was unread counts for the whole visit, so the heading does not go while the feed is read.
        let headed = days.len() > 1 || days.iter().flat_map(|(_, items)| items).any(|i| self.was_unread(i));
        for (day, items) in days {
            if headed {
                rows.push(Row::Day(day));
            }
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
            self.passed = None;
            // The list holds on to the row at its top, so cards that land above it would open the feed at its end.
            if top.item_ix == 0 && top.offset_in_item == px(0.0) {
                self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
            }
        }
        let Some(id) = self.scroll_to.take_if(|id| self.rows.iter().any(|row| matches!(row, Row::Card(card) if card == id))) else { return };
        // A full feed is read title by title. A short one only brings the card in sight.
        if !self.is_short() {
            return self.scroll_to_top(id);
        }
        // A row that was never laid out has no height to reveal it by, so the feed goes right to it.
        match self.row_of(&id).filter(|at| self.list.bounds_for_item(*at).is_some()) {
            Some(at) => {
                self.list.scroll_to_reveal_item(at);
                self.passed = None;
                self.uncover = Some(id);
            }
            None => self.scroll_to_top(id),
        }
    }

    /// A day's heading, in its row or held at the top of the list: Mark as read stands at its end while the day has an unread card.
    fn day_heading(&self, day: Bucket, held: bool, cx: &mut Context<Self>) -> Div {
        let unread: Vec<String> = self.open_layout().into_iter().filter(|(d, _)| *d == day).flat_map(|(_, items)| items).filter(|i| self.unread_now(i)).map(|i| i.id.clone()).collect();
        let button = (!unread.is_empty()).then(|| {
            let id = SharedString::from(format!("inbox-day-read{}-{}", if held { "-held" } else { "" }, day.label()));
            ui::Button::new(id, "Mark as read", ui::ButtonKind::Secondary).in_row().on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.mark(unread.clone(), cx);
            }))
        });
        heading_row()
            .debug_selector(move || if held { "inbox-day-held" } else { "inbox-day" }.into())
            // Cards scroll under the held heading, so it needs an edge. In its row the card above already draws the rule.
            .when(held, |d| d.border_b_1().border_color(c("border")))
            .child(heading_words(day.label()))
            .child(div().flex_1())
            .children(button)
    }

    fn draw_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = match self.rows.get(ix).cloned() {
            Some(Row::Day(day)) => self.day_heading(day, false, cx).into_any_element(),
            Some(Row::Card(id)) => match self.items.iter().chain(&self.archived).find(|i| i.id == id).cloned() {
                Some(item) => self.card(&item, window, cx),
                None => div().into_any_element(),
            },
            Some(Row::Empty) => self.empty().into_any_element(),
            Some(Row::Unreached) => {
                let machine = self.machine_name();
                note(ui::empty_state(format!("No cards from {machine} yet"), Some("They show here when it can be reached.".into())), "inbox-unreached").into_any_element()
            }
            Some(Row::NoMatch) => div().child(ui::empty_hint("No card matches the search.").px(z(CARD_INSET))).debug_selector(|| "inbox-list-empty".into()).into_any_element(),
            Some(Row::Archived) => self.archived_group(cx).into_any_element(),
            None => div().into_any_element(),
        };
        div().w_full().child(row).into_any_element()
    }

    /// Follows the widths the last frame had. A width of nothing is a pane that was not laid out yet.
    fn sync_widths(&mut self, cx: &mut Context<Self>) {
        let under = |width: &Rc<Cell<Pixels>>, limit: f32| width.get() > px(0.0) && width.get() < z(limit);
        let (pane, list) = (under(&self.pane_width, NARROW_PANE), under(&self.list_width, NARROW_LIST));
        if self.narrow_list != list {
            self.narrow_list = list;
            self.list.remeasure();
        }
        self.fold_show = under(&self.list_width, FOLD_SHOW);
        if self.narrow_pane != pane {
            self.narrow_pane = pane;
            if !pane && std::mem::take(&mut self.moved_unseen) {
                self.scroll_to = self.selected.clone();
                cx.notify();
            }
            self.load_opened(cx);
        }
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
        if self.session.is_some() {
            return note(ui::empty_state("No cards yet", Some("Questions and results of this session show up here.".into())), "inbox-empty");
        }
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
        heading_row()
            .id("inbox-archived-group")
            .debug_selector(|| "inbox-archived-group".into())
            .cursor_pointer()
            .hover(|s| s.bg(c("selected")))
            .child(heading_words("Archived"))
            .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).children(count))
            .child(ui::icon(if self.archived_open { Icon::ChevronDown } else { Icon::ChevronRight }, sidebar_icons::CHEVRON, c("dim")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_archived(cx)))
    }

    fn card(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(item.id.as_str());
        // The keyboard's card shows its actions as the pointer's does, so `j` then a click on Open works without a hover.
        let actions_shown = selected && self.keyboard;
        let (unread, was_unread) = (self.unread_now(item), self.was_unread(item));
        let selector = format!("inbox-card-{}", item.id);
        // The age gives its place to the actions while those show, so nothing moves.
        let age = card::flags(item).child(div().debug_selector(|| "inbox-card-age".into()).child(time::ago_ms(item.last_event_at)));
        let age = if actions_shown { age.opacity(0.0) } else { ui::hidden_on_hover(age, CARD) };
        // The actions come up on a small surface of their own, so they read over the card's words without a fill on the card.
        let surface = div().flex().items_center().px(z(2.0)).rounded(z(tokens::radius::SM)).bg(c("popover")).child(self.item_actions(item, header::Place::Card, cx));
        let actions = div().debug_selector(|| "inbox-card-actions".into()).absolute().top_0().bottom_0().right_0().flex().items_center().child(surface);
        let actions = if actions_shown { actions } else { ui::hover_only(actions, CARD) };
        let place = div().relative().flex().flex_none().items_center().justify_end().min_w(z(CARD_ACTIONS)).h_full().child(age).child(actions);
        let archive = (!item.archived()).then(|| self.archive_button(item, header::Place::Card, cx));
        let trailing = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(7.0))
            .h(z(sidebar_icons::ROW_BUTTON))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(place)
            .children(archive)
            .child(card::dot(unread));
        let short = self.is_short();
        let title_lines = match (short, self.narrow_list) {
            (true, false) => 1,
            (false, true) => 4,
            _ => 2,
        };
        let top = if self.narrow_list { card::stacked(item, was_unread, title_lines, trailing) } else { card::line(item, was_unread, title_lines, trailing) };
        let content = self.content(item, if short { card::Size::Short } else { card::Size::Full }, window, cx);
        let id = item.id.clone();
        let row = div().id(SharedString::from(selector.clone())).debug_selector(move || selector.clone()).group(CARD).relative().w_full().cursor_pointer();
        // Hayden (t-52v99iuv): a tall full card takes no fill under the pointer, and a short row only a faint one.
        let faint = {
            let mut step = c("row_step");
            step.a /= 2.0;
            step
        };
        let row = if selected {
            ui::quiet_selection(row)
        } else if short {
            row.hover(move |s| s.bg(faint))
        } else {
            row
        };
        row.pl(z(CARD_INSET))
            .pr(z(ui::shell::BAR_PAD))
            .py(z(if short { 7.0 } else { 9.0 }))
            .flex()
            .flex_col()
            .gap(z(2.0))
            .border_b_1()
            .border_color(c("border"))
            .child(top)
            .child(content)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.keyboard = false;
                this.select(id.clone(), cx);
                // Full opens the card beside the list as Short does (Hayden, t-52v99iuv).
                this.show_details(true, cx);
            }))
            .into_any_element()
    }

    /// The feed's bar (Hayden, t-52v99iuv, header 2): its name, All and Unread as words, Search, and one ... menu with the sort, Refresh
    /// and the feed's settings. Another machine's feed names it after the name.
    fn bar(&self, cx: &mut Context<Self>) -> Div {
        let unread_only = self.unread_only();
        let unread = self.items.iter().filter(|i| self.unread_now(i)).count();
        let button = |id: &'static str, icon: Icon, words: &'static str| sidebar_icons::header_button(id, icon).debug_selector(move || id.into()).tooltip(ui::tip(words));
        let word = |id: &'static str, words: String, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .cursor_pointer()
                .text_size(z(tokens::text::BODY))
                .text_color(c(if on { "foreground" } else { "muted" }))
                .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                .hover(|s| s.text_color(c("foreground")))
                .child(words)
        };
        let place = (machine_of(&self.inbox) != daemon::LOCAL_MACHINE).then(|| self.place());
        // A session's inbox opened in its own tab has no name to read: All then starts at the cards' edge, with no empty gap before it.
        let name = self.name().filter(|name| !name.is_empty());
        let named = name.is_some();
        ui::shell::bar()
            .children(name.map(|name| {
                div()
                    .debug_selector(|| "inbox-name".into())
                    .flex_none()
                    .max_w(relative(if self.narrow_list { 0.35 } else { 0.4 }))
                    .truncate()
                    .text_size(z(tokens::text::TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name)
            }))
            .children(place.map(|place| div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(place)))
            .children((!self.fold_show).then(|| {
                let unread_words = if unread > 0 { format!("Unread {unread}") } else { "Unread".to_owned() };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(z(12.0))
                    .when(named, |d| d.ml(z(4.0)))
                    .child(word("inbox-all", "All".to_owned(), !unread_only).on_click(cx.listener(|this, _, window, cx| this.show_unread_only(false, window, cx))))
                    .child(word("inbox-unread-only", unread_words, unread_only).on_click(cx.listener(|this, _, window, cx| this.show_unread_only(true, window, cx))))
            }))
            .child(div().flex_1())
            .when(self.shows_search(), |d| d.child(div().min_w(z(if self.narrow_list { 64.0 } else { 110.0 })).w(z(220.0)).child(self.search.clone())))
            .when(!self.shows_search(), |d| d.child(button("inbox-search-open", Icon::Search, "Search (/)").on_click(cx.listener(|this, _, window, cx| this.open_search(window, cx)))))
            .child(button("inbox-settings", Icon::More, "Sort, refresh and settings").relative().child(self.anchors.track("inbox-settings")).on_click(cx.listener(
                move |this, event: &ClickEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.settings = Some((this.anchors.below("inbox-settings", event.position()), ui::MenuList::default()));
                    cx.notify();
                },
            )))
    }

    /// Whether the filter field shows: opened, or holding a filter besides Unread, which shows as its word.
    fn shows_search(&self) -> bool {
        self.search_open || self.kept_query.split_whitespace().any(|term| term != UNREAD)
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        self.search.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn settings_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, list) = self.settings.as_ref()?;
        let view = cx.entity().downgrade();
        let menu = ui::menu("inbox-settings-menu", *at, list, self.settings_entries(), cx.listener(|this, id: &SharedString, window, cx| this.pick_setting(id, window, cx)), move |_, cx| {
            let _ = view.update(cx, |this, cx| {
                this.settings = None;
                cx.notify();
            });
        });
        Some(menu.into_any_element())
    }

    /// The card's updates, newest first. The heading stays while they load, so the panel does not jump.
    fn updates(&self, item: &str) -> Div {
        let (events, failed) = match self.updates.as_ref().filter(|(id, _)| id == item) {
            Some((_, Ok(events))) => (events.as_slice(), None),
            Some((_, Err(e))) => (&[][..], Some(e.clone())),
            None => (&[][..], None),
        };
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
        let failed = failed.map(|e| div().debug_selector(|| "inbox-updates-failed".into()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("The updates did not load: {e}")));
        div().debug_selector(|| "inbox-updates".into()).flex().flex_col().gap(z(6.0)).child(ui::section_label("Updates")).children(rows).children(failed)
    }

    /// The opened card: its actions in the bar, then all of it.
    fn opened_card(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let content = self.content(item, card::Size::Panel, window, cx);
        let pull = self.pull.as_ref().filter(|(id, _)| *id == item.id).map(|(_, load)| {
            let machine = item.machine();
            pull::sections(load, move |url, cx: &mut App| crate::links::open_url_from(&url, machine.as_deref(), cx))
        });
        // Where the card has the whole pane, the way out is back to the list, at the left.
        let (glyph, words) = if self.narrow_pane { (Icon::ChevronLeft, "Back to the list (Esc)") } else { (Icon::Close, "Close (p)") };
        let close = sidebar_icons::row_button("inbox-close", glyph)
            .debug_selector(|| "inbox-close".into())
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(words.into())).into())
            .on_click(cx.listener(|this, _, _, cx| this.show_details(false, cx)));
        let (back, close) = if self.narrow_pane { (Some(close), None) } else { (None, Some(close)) };
        let age = div().flex_none().child(time::ago_ms(item.last_event_at));
        div().flex().flex_col().child(ui::shell::bar().gap(z(2.0)).children(back).child(div().flex_1()).child(self.item_actions(item, header::Place::Panel, cx)).children(close)).child(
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
                .child(div().flex().flex_col().gap(z(6.0)).child(card::lead(item, age)).child(card::title(item)).child(content))
                .children(self.linked_sessions(item, cx))
                .children(pull)
                .child(self.updates(&item.id)),
        )
    }
}

/// The row that parts the list into days, and off the archived cards: a quiet label, not a band (Hayden, t-tdbf66sl). It is opaque
/// in the list's own colour, because cards scroll under the held one.
fn heading_row() -> Div {
    div().w_full().flex().items_center().gap(z(6.0)).h(z(DAY_ROW)).pl(z(CARD_INSET)).pr(z(ui::shell::BAR_PAD)).bg(c("surface"))
}

/// The quiet group label of the sidebar and the palette.
fn heading_words(words: &'static str) -> Div {
    div().text_size(z(tokens::text::DETAIL)).font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child(words)
}

/// Keeps a side's width as it is laid out, and draws again when it changed.
fn measured(kept: &Rc<Cell<Pixels>>) -> impl IntoElement {
    let kept = Rc::clone(kept);
    let measure = move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
        if kept.replace(bounds.size.width) != bounds.size.width {
            // A refresh asked for while the frame draws is dropped.
            window.on_next_frame(|window, _| window.refresh());
        }
    };
    canvas(measure, |_, _, _, _| {}).absolute().size_full()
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

fn fetch(inbox: &str, session: Option<&str>) -> Loaded {
    if let Some(session) = session {
        return fetch_session(session);
    }
    let feed = daemon::call("inbox.list", json!({})).map_err(|e| tracing::info!("inbox.list: {}", e.message)).ok().map(|reply| Feed::from_reply(&reply, inbox));
    let actions = crate::actions::fetch_item_actions().map_err(|e| tracing::info!("action.list: {e}")).ok();
    Loaded { feed, items: fetch_items(inbox, false), actions }
}

fn fetch_session(session: &str) -> Loaded {
    let actions = crate::actions::fetch_item_actions().map_err(|e| tracing::info!("action.list: {e}")).ok();
    match daemon::call("inbox.list", json!({ "session": session })) {
        Ok(reply) => {
            let feed = session_feed(&reply, session);
            let items = session_items(&feed, |inbox| fetch_items(inbox, false));
            Loaded { feed: Some(feed), items, actions }
        }
        Err(e) => Loaded { feed: None, items: Err(e.message), actions },
    }
}

/// The cards of a session's inbox. It has none before its first card, unless its machine is away: then nobody knows.
fn session_items(feed: &Feed, read: impl FnOnce(&str) -> Result<Vec<Item>, String>) -> Result<Vec<Item>, String> {
    match (&feed.inbox, &feed.problem) {
        (Some(inbox), _) => read(inbox),
        (None, Some(problem)) => Err(problem.clone()),
        (None, None) => Ok(Vec::new()),
    }
}

impl Render for InboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("inbox", cx);
        // Another inbox tab may have dragged the one shared width since this tab last drew.
        self.panel_width.reload();
        self.sync_widths(cx);
        self.settle(window);
        self.mark_passed(cx);
        self.sync_rows();
        if self.needs_a_frame() {
            window.request_animation_frame();
        }
        let strip = match &self.problem {
            Some(why) => ui::connection_strip::strip("inbox-connection", vec![ui::connection_strip::line(&self.machine_name(), why)]),
            None => ui::connection_strip::errors("inbox-errors", self.error.iter().map(|e| format!("Couldn't load this inbox: {e}")).collect()),
        };
        let stale = (self.error.is_some() || self.problem.is_some()) && !self.items.is_empty();
        // The reading keys (`j`, `e`, `/` ...) leave the letters to the search box or a question while it has the keyboard.
        let mut keys = KeyContext::default();
        keys.add("View");
        keys.set("view", VIEW);
        // So does the settings menu while it is open.
        let keys_apply = !self.sync_questions(window, cx) && !self.cut_off && !self.typing(window, cx) && self.settings.is_none();
        let opened = self.opened().cloned();
        let alone = self.narrow_pane && opened.is_some();
        let opened = opened.map(|item| {
            let card = self.opened_card(&item, window, cx).size_full();
            if alone {
                return div().flex_1().min_w_0().h_full().child(card).into_any_element();
            }
            self.panel_width.panel("inbox-card-edge", |v: &mut Self| &mut v.panel_width, cx).child(card).into_any_element()
        });
        let held = self.held_heading().map(|(day, pushed)| div().absolute().top(pushed).left_0().right_0().block_mouse_except_scroll().child(self.day_heading(day, true, cx)));
        let cards = div()
            .id("inbox-cards")
            .debug_selector(|| "inbox-cards".into())
            .relative()
            .flex_1()
            .min_h_0()
            .when(stale, |d| d.opacity(tokens::fade::INACTIVE))
            .child(list(self.list.clone(), cx.processor(|this, ix, window, cx| this.draw_row(ix, window, cx))).size_full())
            .overflow_hidden()
            .children(held)
            // A press on the scrollbar's track jumps without a drag. What the list passed before the press is marked already.
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.passed = None))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered {
                    this.pointer_in_list = true;
                } else {
                    this.pointer_left_list(cx);
                }
            }))
            .child(div().absolute().inset_0().child(gpui_base::Scrollbar::vertical(&self.list).id("inbox-scrollbar").viewport_from_layout()));
        let feed = (!alone).then(|| {
            div().debug_selector(|| "inbox-feed".into()).relative().flex_1().min_w_0().h_full().flex().flex_col().child(measured(&self.list_width)).child(self.bar(cx)).child(cards).children(strip)
        });
        div()
            .id("inbox-view")
            .track_focus(&self.focus)
            .when(keys_apply, |d| d.key_context(keys))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.heed_keys(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "escape" | "up" | "down" | "left" | "right") {
                    this.heed_keys(cx);
                }
            }))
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
            .relative()
            .child(measured(&self.pane_width))
            .children(feed)
            .children(opened)
            .children(self.settings_menu(cx))
            .when(self.panel_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.panel_width, cx)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{Bucket, Feed, InboxView, InboxViewEvent, Item, Loaded, Row, Sort, arrange, changed_rows, check_inbox, state_look, timeline};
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

    fn feed_of(cards: &str) -> Feed {
        Feed { cards: Some(cards.into()), ..Feed::default() }
    }

    /// A read of a feed that shows two lines of a card, with the opened one in the panel.
    fn read(items: Vec<Item>) -> Loaded {
        Loaded { feed: Some(feed_of("short")), items: Ok(items), actions: None }
    }

    fn read_full(items: Vec<Item>) -> Loaded {
        Loaded { feed: Some(feed_of("full")), ..read(items) }
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn drawn(cx: &mut gpui::VisualTestContext, part: &'static str) -> bool {
        cx.debug_bounds(part).is_some()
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
    fn an_archived_row_keeps_why_it_left_and_is_never_unread() {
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
            "inboxes": [{"id": "in-1", "machine": "local", "title": "Here", "notify": "urgent", "cards": "short"}, {"id": "box/in-1", "machine": "box", "title": "Mine", "notify": "muted"}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}, {"name": "attic", "state": "offline", "error": "timed out"}],
        });
        let feed = |title: &str, notify: &str| Feed { inbox: None, title: Some(title.into()), notify: Some(notify.into()), cards: None, problem: None };
        assert_eq!(Feed::from_reply(&reply, "local/in-1"), Feed { cards: Some("short".into()), ..feed("Here", "urgent") }, "the app keeps this machine's ids bare");
        assert_eq!(Feed::from_reply(&reply, "box/in-1"), feed("Mine", "muted"), "the same id on another machine is another feed");
        assert_eq!(Feed::from_reply(&reply, "attic/in-1"), Feed { problem: Some("timed out".into()), ..Feed::default() });
    }

    #[test]
    fn a_sessions_feed_has_its_inbox_once_there_is_a_card_and_says_why_its_machine_is_away() {
        let has = json!({"inboxes": [{"id": "box/in-9", "machine": "box", "title": "fix menu", "cards": "full", "notify": "muted"}], "machines": [{"name": "box", "state": "connected"}]});
        let feed = super::session_feed(&has, "box/s-1");
        assert_eq!((feed.inbox.as_deref(), feed.title.as_deref(), feed.cards.as_deref()), (Some("box/in-9"), Some("Session inbox"), Some("full")));
        let none = super::session_feed(&json!({"inboxes": [], "machines": [{"name": "box", "state": "connected"}]}), "box/s-1");
        assert_eq!((none.inbox, none.problem), (None, None));
        let away = json!({"inboxes": [], "machines": [{"name": "box", "state": "offline", "error": "timed out"}]});
        assert_eq!(super::session_feed(&away, "box/s-1").problem.as_deref(), Some("timed out"));
    }

    #[gpui::test]
    fn a_sessions_inbox_is_empty_until_its_first_card_and_has_no_notify_setting(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"session": "box/s-1"}), window, cx));
        view.update(visual, |v, cx| v.apply(Loaded { feed: Some(Feed::default()), ..read(vec![]) }, cx));
        draw(visual);
        assert!(drawn(visual, "inbox-empty"));
        view.update(visual, |v, cx| {
            assert_eq!((v.inbox(), v.machine_name().as_str()), ("box/", "box"));
            v.apply(Loaded { feed: Some(Feed { inbox: Some("box/in-9".into()), ..feed_of("full") }), ..read(vec![note("a", 1, false)]) }, cx);
            assert_eq!(v.inbox(), "box/in-9");
        });
        draw(visual);
        assert!(drawn(visual, "inbox-card-a") && !drawn(visual, "inbox-empty"));
    }

    #[gpui::test]
    fn a_sessions_inbox_offers_short_and_full_and_no_other_setting(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"session": "box/s-1"}), window, cx));
        view.update(visual, |v, cx| v.apply(Loaded { feed: Some(Feed { inbox: Some("box/in-9".into()), ..feed_of("full") }), ..read(vec![note("a", 1, false)]) }, cx));
        let open_menu = |visual: &mut gpui::VisualTestContext| {
            let gear = visual.debug_bounds("inbox-settings").unwrap().center();
            visual.simulate_click(gear, gpui::Modifiers::none());
            visual.run_until_parked();
            view.read_with(visual, |v, _| {
                let labels = v.settings_entries().into_iter().filter_map(|e| if let crate::ui::MenuEntry::Label(l) = e { Some(l.to_string()) } else { None });
                (v.settings.is_some(), labels.collect::<Vec<_>>())
            })
        };
        resize(visual, 600.0);
        assert_eq!(open_menu(visual), (true, vec!["Sort".to_owned(), "Cards in the list".to_owned()]), "the daemon takes only the cards of a session's inbox");
        view.update(visual, |v, cx| {
            v.settings = None;
            cx.notify();
        });
        resize(visual, 260.0);
        assert_eq!(open_menu(visual), (true, vec!["Show".to_owned(), "Sort".to_owned(), "Cards in the list".to_owned()]));
    }

    #[test]
    fn a_sessions_cards_come_from_its_inbox_and_an_away_machine_is_no_empty_list() {
        let read = |inbox: &str| if inbox == "box/in-9" { Ok(vec![note("a", 1, false)]) } else { Err(format!("read {inbox}")) };
        let ids = |feed: &Feed| super::session_items(feed, read).map(|items| items.into_iter().map(|i| i.id).collect::<Vec<_>>());
        let away = Some("timed out".to_owned());
        assert_eq!(ids(&Feed { inbox: Some("box/in-9".into()), problem: away.clone(), ..Feed::default() }), Ok(vec!["a".to_owned()]));
        assert_eq!(ids(&Feed { problem: away, ..Feed::default() }), Err("timed out".to_owned()));
        assert_eq!(ids(&Feed::default()), Ok(vec![]), "no card yet");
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
        let feed = Feed { title: Some("Mine".into()), notify: Some("urgent".into()), ..feed_of("short") };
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
                if let InboxViewEvent::Set(setting, word) = event {
                    log.borrow_mut().push((*setting, *word));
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
        // Newest, Oldest, Unread first, Refresh and Archive all read come first.
        visual.simulate_keystrokes("down down down down down down down enter");
        assert_eq!(*asked.borrow(), [("cards", "short")], "a heading is no choice");
        assert!(view.read_with(visual, |v, _| v.settings.is_none()));
        open(visual);
        visual.simulate_keystrokes("escape");
        assert!(view.read_with(visual, |v, _| v.settings.is_none()));
        assert_eq!(asked.borrow().len(), 1, "Esc picks nothing");
        open(visual);
        visual.simulate_keystrokes("down down down down down down down down down enter");
        assert_eq!(asked.borrow().last(), Some(&("notify", "urgent")));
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
            (json!({"id": "f", "title": "f", "kind": "note", "level": "success", "data": {}}), "inbox-card-icon"),
        ] {
            let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
            view.update(visual, |v, cx| v.apply(read_full(vec![Item::from_row(&row).unwrap()]), cx));
            draw(visual);
            assert!(drawn(visual, part), "{part} is drawn for {row}");
        }
    }

    #[gpui::test]
    fn a_day_heading_shows_only_between_sections_and_has_the_archived_rows_shape(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let row = |id: &str, at: u64| Item::from_row(&json!({"id": id, "title": id, "kind": "note", "last_event_at": at, "data": {}})).unwrap();
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "details": false}), window, cx));
        view.update(visual, |v, _| v.title = Some("Builds".into()));
        view.update(visual, |v, cx| v.apply(read(vec![row("a", 1), row("b", 2)]), cx));
        draw(visual);
        assert!(visual.debug_bounds("inbox-day").is_none(), "one section has no heading");
        let unread = Item::from_row(&json!({"id": "new", "title": "new", "kind": "note", "unread": true, "last_event_at": now, "data": {}})).unwrap();
        view.update(visual, |v, cx| v.apply(read(vec![unread, row("a", 1)]), cx));
        draw(visual);
        let (day, archived, name) =
            (visual.debug_bounds("inbox-day").expect("two sections get headings"), visual.debug_bounds("inbox-archived-group").unwrap(), visual.debug_bounds("inbox-name").unwrap());
        assert_eq!(day.size.height, archived.size.height);
        assert_eq!(day.size.height, crate::settings::z(super::DAY_ROW), "a quiet label's height, not a list row's");
        let read = visual.debug_bounds("inbox-day-read-Today").expect("the day's unread card brings Mark as read");
        assert!(read.size.height < day.size.height, "Mark as read fits in the heading: {read:?} in {day:?}");
        assert_eq!(day.left(), archived.left());
        assert!(day.left() < name.left(), "the heading's row spans the pane; its inset is the feed name's");
    }

    #[gpui::test]
    fn a_column_card_is_one_line_that_spans_the_pane_from_the_feeds_name_to_its_last_button(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let row = |id: &str| json!({"id": id, "title": id, "kind": "note", "level": "error", "urgent": true, "unread": true, "last_event_at": 1, "data": {}});
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "details": false}), window, cx));
        view.update(visual, |v, _| v.title = Some("Builds".into()));
        view.update(visual, |v, cx| v.apply(read(vec![Item::from_row(&row("a")).unwrap(), Item::from_row(&row("b")).unwrap()]), cx));
        draw(visual);
        let at = |visual: &mut gpui::VisualTestContext, part: &'static str| visual.debug_bounds(part).unwrap_or_else(|| panic!("{part} is drawn"));
        let (name, last, icon, title, urgent, age, dot) = (
            at(visual, "inbox-name"),
            at(visual, "inbox-settings"),
            at(visual, "inbox-card-icon"),
            at(visual, "inbox-card-title"),
            at(visual, "inbox-card-urgent"),
            at(visual, "inbox-card-age"),
            at(visual, "inbox-unread"),
        );
        let (card, next) = (at(visual, "inbox-card-a"), at(visual, "inbox-card-b"));
        assert_eq!(icon.left(), name.left(), "no centred column and no gutter: the card starts on the feed name's line");
        assert_eq!(dot.right(), last.right(), "and ends on the line of the header's last button");
        assert!((icon.center().y - title.center().y).abs() < gpui::px(2.0), "the icon and the title share one line");
        assert!(icon.right() < title.left() && title.right() <= urgent.left() && urgent.right() <= age.left() && age.right() <= dot.left(), "Urgent, the age, then the dot at the end");
        assert!(next.top() - card.top() < gpui::px(44.0), "a card without a body is one line high: {:?}", next.top() - card.top());
        let with_body = json!({"id": "c", "title": "c", "kind": "note", "last_event_at": 1, "body": "One line of body.", "data": {}});
        view.update(visual, |v, cx| v.apply(read_full(vec![Item::from_row(&with_body).unwrap()]), cx));
        draw(visual);
        let (card, icon, body) = (at(visual, "inbox-card-c"), at(visual, "inbox-card-icon"), at(visual, "inbox-body"));
        let (above, below) = (icon.top() - card.top(), card.bottom() - body.bottom());
        assert!((above - below).abs() <= gpui::px(4.0), "as much room above the first line as under the last: {above:?} and {below:?}");
    }

    #[gpui::test]
    fn a_full_card_is_read_in_the_list_and_a_very_long_one_opens_in_place(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let paragraph = "word ".repeat(90).trim_end().to_owned();
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        visual.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(3000.0)));
        let height = |visual: &mut gpui::VisualTestContext| visual.debug_bounds("inbox-card-a").unwrap().size.height;
        view.update(visual, |v, cx| v.apply(read_full(vec![Item { body: vec![paragraph.as_str(); 3].join("\n\n"), ..note("a", 1, false) }]), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-body") && !drawn(visual, "inbox-more"), "it is whole, so there is nothing to press");
        view.update(visual, |v, cx| v.apply(read_full(vec![Item { body: vec![paragraph.as_str(); 9].join("\n\n"), ..note("a", 1, false) }]), cx));
        draw(visual);
        let cut = height(visual);
        for (whole, what) in [(true, "Show all"), (false, "Show less")] {
            let more = visual.debug_bounds("inbox-more-a").unwrap_or_else(|| panic!("{what} is drawn"));
            visual.simulate_click(more.center(), gpui::Modifiers::none());
            draw(visual);
            assert_eq!(height(visual) > cut, whole, "after {what}");
            assert_eq!(selected(&view, visual), None, "{what} does not select the card");
        }
        view.update(visual, |v, cx| v.apply(read_full(vec![Item { body: paragraph.clone(), ..pr("a", 1, false, "octo") }]), cx));
        draw(visual);
        assert!(!drawn(visual, "inbox-body"), "a pull request card is its facts");
        view.update(visual, |v, cx| v.open_card("a", cx));
        draw(visual);
        assert!(drawn(visual, "inbox-body"), "opened, it has its description");
    }

    #[gpui::test]
    fn a_short_card_has_two_lines_and_a_click_opens_a_short_or_full_card_in_the_panel(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let chart = json!({"id": "a", "title": "a", "kind": "chart", "last_event_at": 1, "body": "word ".repeat(400), "data": {"title": "p95", "start": 0, "step": 60, "series": [{"name": "p95", "values": [1, 2]}]}});
        let cards = || vec![Item::from_row(&chart).unwrap()];
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let click = |visual: &mut gpui::VisualTestContext| {
            let title = visual.debug_bounds("inbox-card-title").unwrap();
            visual.simulate_click(title.center(), gpui::Modifiers::none());
            draw(visual);
        };
        view.update(visual, |v, cx| v.apply(read(cards()), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-short") && !drawn(visual, "inbox-chart") && !drawn(visual, "inbox-body"));
        assert!(visual.debug_bounds("inbox-card-a").unwrap().size.height < gpui::px(90.0), "a title and two lines");
        click(visual);
        assert!(drawn(visual, "inbox-opened"), "a short card opens beside the list");

        view.update(visual, |v, cx| v.apply(read_full(cards()), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-opened") && drawn(visual, "inbox-chart"), "the panel stays open as the card gets whole in the list");
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        draw(visual);
        click(visual);
        assert!(drawn(visual, "inbox-opened") && drawn(visual, "inbox-chart"), "a click opens a full card beside the list too (t-52v99iuv)");
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        draw(visual);
        act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
        draw(visual);
        assert!(drawn(visual, "inbox-opened"), "Enter opens it");
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        draw(visual);
        assert!(!drawn(visual, "inbox-opened"));
        assert_eq!(selected(&view, visual), Some("a".to_owned()), "Esc closes the panel first");
    }

    /// t-lmbqn3bu: in a Short feed a click on a card opens it beside the list, whatever its kind, wherever on the card, also after
    /// the panel was closed, after the feed came from Full, and in a narrow pane.
    #[gpui::test]
    fn a_click_on_a_short_card_always_opens_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let rows = [
            json!({"id": "a", "title": "a", "kind": "note", "body": "Two lines of words.", "last_event_at": 1, "data": {}}),
            json!({"id": "a", "title": "a", "kind": "note", "url": "https://example.com/a", "body": "A link.", "last_event_at": 1, "data": {}}),
            json!({"id": "a", "title": "a", "kind": "chart", "last_event_at": 1, "body": "p95", "data": {"title": "p95", "start": 0, "step": 60, "series": [{"name": "p95", "values": [1, 2]}]}}),
            json!({"id": "a", "title": "a", "kind": "pr", "url": "https://github.com/o/r/pull/1", "last_event_at": 1, "data": {}}),
        ];
        for row in rows {
            for details in [true, false] {
                for part in ["inbox-card-title", "inbox-short", "inbox-card-a"] {
                    let kind = row["kind"].as_str().unwrap().to_owned();
                    let cards = || vec![Item::from_row(&row).unwrap()];
                    let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "details": details}), window, cx));
                    let click = |visual: &mut gpui::VisualTestContext| {
                        let Some(at) = visual.debug_bounds(part).or_else(|| visual.debug_bounds("inbox-card-title")) else { panic!("{kind}: no {part}") };
                        // The card's own room: its left edge, under the title.
                        let point = if part == "inbox-card-a" { gpui::point(at.left() + gpui::px(4.0), at.bottom() - gpui::px(4.0)) } else { at.center() };
                        visual.simulate_click(point, gpui::Modifiers::none());
                        draw(visual);
                    };
                    let case = format!("{kind}, details {details}, a click on {part}");
                    view.update(visual, |v, cx| v.apply(read_full(cards()), cx));
                    draw(visual);
                    view.update(visual, |v, cx| v.apply(read(cards()), cx));
                    draw(visual);
                    click(visual);
                    assert!(drawn(visual, "inbox-opened"), "{case}: the card opens");
                    let close = visual.debug_bounds("inbox-close").unwrap();
                    visual.simulate_click(close.center(), gpui::Modifiers::none());
                    draw(visual);
                    assert!(!drawn(visual, "inbox-opened"), "{case}: Close closes it");
                    click(visual);
                    assert!(drawn(visual, "inbox-opened"), "{case}: a click opens it again after Close");
                    act(&view, visual, "inbox.escape", json!({})).unwrap();
                    draw(visual);
                    click(visual);
                    assert!(drawn(visual, "inbox-opened"), "{case}: a click opens it again after Esc");
                    resize(visual, 400.0);
                    act(&view, visual, "inbox.escape", json!({})).unwrap();
                    draw(visual);
                    click(visual);
                    assert!(drawn(visual, "inbox-opened"), "{case}: a click opens it in a narrow pane");
                }
            }
        }
    }

    /// t-v9nrwsai: a change between Short and Full keeps the panel as it was, open with the same card or closed, and the tab keeps
    /// that for a restart.
    #[gpui::test]
    fn a_change_of_card_size_keeps_the_panel_open_or_closed(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let cards = || vec![note("a", DAY, false), note("b", DAY, false)];
        for (from, to) in [("short", "full"), ("full", "short")] {
            for open in [true, false] {
                let case = format!("{from} to {to}, panel {}", if open { "open" } else { "closed" });
                let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-a"}), window, cx));
                let read = |cards_of: &str| Loaded { feed: Some(feed_of(cards_of)), items: Ok(cards()), actions: None };
                view.update(visual, |v, cx| v.apply(read(from), cx));
                draw(visual);
                act(&view, visual, "inbox.next", json!({})).unwrap();
                act(&view, visual, "inbox.details", json!({"show": open})).unwrap();
                draw(visual);
                assert_eq!(drawn(visual, "inbox-opened"), open, "{case}: before");
                view.update(visual, |v, cx| v.apply(read(to), cx));
                draw(visual);
                assert_eq!(drawn(visual, "inbox-opened"), open, "{case}: after");
                view.read_with(visual, |v, _| {
                    assert_eq!(v.selected.as_deref(), Some("a"), "{case}: the same card");
                    assert_eq!(v.kept_open.is_some(), open, "{case}: the tab keeps it for a restart");
                });
                if open {
                    act(&view, visual, "inbox.escape", json!({})).unwrap();
                    draw(visual);
                    assert!(!drawn(visual, "inbox-opened"), "{case}: Esc still closes it");
                }
            }
        }
    }

    /// Reads of the cards run side by side, so an older one can answer last. It holds the cards from before a change, so it is
    /// dropped (t-hql4c3a6).
    #[gpui::test]
    fn an_older_read_of_the_cards_that_answers_last_is_dropped(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-a"}), window, cx));
        view.update(visual, |v, cx| {
            v.apply_read(2, read_full(vec![note("a", DAY, true), note("b", DAY, true)]), cx);
            v.apply_read(1, read_full(vec![note("a", DAY, true)]), cx);
            assert_eq!(v.item_ids(), vec!["a", "b"], "the newer read's cards stay");
            v.apply_read(3, read_full(vec![note("b", DAY, true)]), cx);
            assert_eq!(v.item_ids(), vec!["b"]);
        });
    }

    /// After a restart the pane comes back with its card before the daemon answers (t-hql4c3a6: its Updates stayed empty). A read of
    /// the updates that failed shows why, makes the next news read again, and the next read of the cards asks for them again. The
    /// card stays unread: no person opened it.
    #[gpui::test]
    fn a_restored_card_reads_its_updates_again_once_the_daemon_answers(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-a", "open": "a"}), window, cx));
        view.update(visual, |v, cx| {
            v.apply_updates("a".into(), Err("the daemon is not running".into()), cx);
            assert!(v.read_again(), "a failed read of the updates reads again on the next news");
            v.apply(read_full(vec![note("a", DAY, true), note("b", DAY, true)]), cx);
            assert_eq!(v.updates_asked.as_deref(), Some("a"), "the read of the cards asks for the updates again");
        });
        draw(visual);
        assert!(drawn(visual, "inbox-updates-failed"), "the reason shows until the updates come");
        view.update(visual, |v, cx| {
            v.apply_updates("a".into(), Ok(json!({"events": [{"summary": "Added", "created_at": DAY}]})), cx);
            assert!(!v.read_again(), "nothing left to read again");
            v.apply(read_full(vec![note("a", DAY, true), note("b", DAY, true)]), cx);
            assert_eq!(v.updates_asked, None, "updates that came are not asked for again");
            v.apply_updates("a".into(), Err("the daemon is not running".into()), cx);
            assert!(matches!(&v.updates, Some((_, Ok(events))) if events.len() == 1), "a failed refresh keeps the updates shown");
        });
        draw(visual);
        assert!(!drawn(visual, "inbox-updates-failed"));
        assert_eq!(unread_ids(&view, visual), vec!["a".to_owned(), "b".to_owned()], "a card opened by props or a restart stays unread");
    }

    /// Unread cards `i-0`, `i-1` and on, a day apart in pairs.
    fn unread_cards(count: i64) -> Vec<Item> {
        (0..count).map(|n| Item { body: "A line of text.\n\n".repeat(6), ..note(&format!("i-{n}"), (1000 - n / 20) * DAY, true) }).collect()
    }

    fn unread_ids(view: &gpui::Entity<InboxView>, visual: &gpui::VisualTestContext) -> Vec<String> {
        view.read_with(visual, |v, _| v.items.iter().filter(|i| v.unread_now(i)).map(|i| i.id.clone()).collect())
    }

    fn wheel(visual: &mut gpui::VisualTestContext, by: f32) {
        let position = visual.debug_bounds("inbox-feed").unwrap().center();
        visual.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(by))), ..Default::default() });
        draw(visual);
    }

    #[gpui::test]
    fn an_unread_from_elsewhere_shows_and_an_archived_card_leaves_no_mark_for_later(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let unread = |v: &InboxView, id: &str| v.items.iter().find(|i| i.id == id).is_some_and(|i| v.unread_now(i));
        view.update(visual, |v, cx| {
            v.apply(read_full(vec![note("a", 1000, true)]), cx);
            v.mark(vec!["a".into()], cx);
            v.apply(read_full(vec![note("a", 1000, true)]), cx);
            assert!(!unread(v, "a"), "a read that started before the mark does not undo it");
            v.apply(read_full(vec![note("a", 1000, false)]), cx);
            v.apply(read_full(vec![note("a", 1000, true)]), cx);
            assert!(unread(v, "a"), "marked unread on another device");

            v.apply_archived(Ok(vec![note("old", 500, false)]), cx);
            v.select("old".into(), cx);
            v.select("a".into(), cx);
            v.apply(read_full(vec![note("old", 9000, true), note("a", 1000, false)]), cx);
            assert!(unread(v, "old"), "it came back with a change nobody saw");
        });
    }

    #[gpui::test]
    fn a_scroll_after_a_step_stays_and_a_step_under_an_opened_card_asks_for_no_frames(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let cards = || (0..60).map(|n| note(&format!("c{n:02}"), 60_000 - n, false)).collect::<Vec<_>>();
        view.update(visual, |v, cx| v.apply(read(cards()), cx));
        draw(visual);
        draw(visual);
        act(&view, visual, "inbox.next", json!({})).unwrap();
        draw(visual);
        wheel(visual, -900.0);
        draw(visual);
        let top = view.read_with(visual, |v, _| v.list.logical_scroll_top().item_ix);
        assert!(top > 0, "the list stays where the person scrolled it");
        assert!(view.read_with(visual, |v, _| v.uncover.is_none()));

        visual.simulate_resize(gpui::size(gpui::px(372.0), gpui::px(600.0)));
        view.update(visual, |v, cx| v.open_card("c01", cx));
        draw(visual);
        for _ in 0..20 {
            act(&view, visual, "inbox.next", json!({})).unwrap();
            draw(visual);
        }
        draw(visual);
        assert!(view.read_with(visual, |v, _| v.uncover.is_none()), "nothing waits for a list that is not drawn");
    }

    #[gpui::test]
    fn a_card_is_read_once_it_went_off_the_top_and_reading_moves_nothing(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "sort": "unread"}), window, cx));
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(30)), cx));
        draw(visual);
        draw(visual);
        assert_eq!(unread_ids(&view, visual).len(), 30, "an open feed alone reads nothing");
        let card = visual.debug_bounds("inbox-card-i-0").unwrap().size.height;
        wheel(visual, -20.0);
        assert_eq!(unread_ids(&view, visual).len(), 30, "a card that is partly there is not read");
        wheel(visual, -f32::from(card) * 2.0);
        draw(visual);
        let left = unread_ids(&view, visual);
        assert!(!left.contains(&"i-0".to_owned()) && !left.contains(&"i-1".to_owned()) && left.contains(&"i-3".to_owned()), "{left:?}");
        assert!(drawn(visual, "inbox-day-held"), "its day stays at the top");
        view.read_with(visual, |v, _| {
            assert_eq!(v.visible_ids()[..2], ["i-0", "i-1"], "a card that was read keeps its place in the sort");
            assert!(v.was_unread(&v.items[0]), "and stays bold");
        });
        let mut newer = unread_cards(30);
        newer[0].last_event_at += 1;
        view.update(visual, |v, cx| v.apply(read_full(newer), cx));
        assert!(unread_ids(&view, visual).contains(&"i-0".to_owned()), "a change after the mark is unread");
    }

    #[gpui::test]
    fn a_jump_to_a_card_reads_that_card_and_not_the_ones_it_passed(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.open_card("i-40", cx));
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
        for _ in 0..3 {
            draw(visual);
        }
        let left = unread_ids(&view, visual);
        assert_eq!(left.len(), 59);
        assert!(!left.contains(&"i-40".to_owned()), "it was opened before it was read, and is marked once it is there");
        let (card, held) = (visual.debug_bounds("inbox-card-i-40").unwrap(), visual.debug_bounds("inbox-day-held"));
        assert!(held.is_none_or(|held| card.top() >= held.bottom()), "its title is not under the day's heading");
        act(&view, visual, "inbox.mark", json!({})).unwrap();
        assert_eq!(unread_ids(&view, visual).len(), 60, "u makes it unread again");
    }

    #[gpui::test]
    fn new_rows_are_drawn_once_more_so_the_first_scroll_counts(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(30)), cx));
        // The window drew the cards as they came. It has no frame clock, so each draw here stands for a frame the view asks for.
        let mut frames = 0;
        while view.read_with(visual, |v, _| v.needs_a_frame()) {
            assert!(frames < 5, "it settles");
            draw(visual);
            frames += 1;
        }
        let card = visual.debug_bounds("inbox-card-i-0").unwrap().size.height;
        wheel(visual, -f32::from(card) * 2.5);
        draw(visual);
        assert!(!unread_ids(&view, visual).contains(&"i-0".to_owned()), "the first scroll went past it");
    }

    #[gpui::test]
    fn a_card_that_left_before_the_list_reached_it_asks_for_no_more_frames(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
        draw(visual);
        draw(visual);
        // The test window lays a row out at once, so the wait for a far card is set by hand.
        view.update(visual, |v, cx| {
            v.uncover = Some("i-50".into());
            v.apply(read_full(unread_cards(40)), cx);
        });
        for _ in 0..3 {
            draw(visual);
        }
        assert!(!view.read_with(visual, |v, _| v.needs_a_frame()));
    }

    #[gpui::test]
    fn a_press_on_the_scrollbar_track_reads_nothing(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
        for _ in 0..3 {
            draw(visual);
        }
        // The bar shows, and takes a press, once the list moved.
        wheel(visual, -2.0);
        draw(visual);
        let list = view.read_with(visual, |v, _| v.list.viewport_bounds());
        let track = gpui::point(list.right() - gpui::px(6.0), list.bottom() - gpui::px(6.0));
        visual.simulate_mouse_move(track, None, gpui::Modifiers::none());
        draw(visual);
        visual.simulate_click(track, gpui::Modifiers::none());
        draw(visual);
        draw(visual);
        let top = view.read_with(visual, |v, _| (v.list.logical_scroll_top().item_ix, v.list.max_offset_for_scrollbar(), v.list.viewport_bounds()));
        assert!(top.0 > 2, "the press moved the list past some cards: {top:?}");
        assert_eq!(unread_ids(&view, visual).len(), 60);
    }

    #[gpui::test]
    fn a_day_marks_its_own_cards_read(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read_full(vec![note("new", now, true), note("old", 1, true)]), cx));
        draw(visual);
        let button = visual.debug_bounds("inbox-day-read-Today").expect("a day with an unread card has the button");
        visual.simulate_click(button.center(), gpui::Modifiers::none());
        draw(visual);
        assert_eq!(unread_ids(&view, visual), ["old"]);
        assert!(!drawn(visual, "inbox-day-read-Today") && drawn(visual, "inbox-day"), "the row stays without it");
    }

    #[gpui::test]
    fn a_narrow_pane_gives_the_title_the_whole_width_and_an_opened_card_the_whole_pane(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, _| v.title = Some("Builds".into()));
        visual.simulate_resize(gpui::size(gpui::px(372.0), gpui::px(640.0)));
        let long = Item { title: "The nightly backup of the photo library did not finish and needs a look".into(), urgent: true, ..note("a", 2, true) };
        view.update(visual, |v, cx| v.apply(read_full(vec![long, note("b", 1, false)]), cx));
        for _ in 0..3 {
            draw(visual);
        }
        let at = |visual: &mut gpui::VisualTestContext, part: &'static str| visual.debug_bounds(part).unwrap_or_else(|| panic!("{part} is drawn"));
        view.update(visual, |v, _| assert!(v.narrow_list && v.narrow_pane));
        let (lead, name, settings, feed) = (at(visual, "inbox-card-lead"), at(visual, "inbox-name"), at(visual, "inbox-settings"), at(visual, "inbox-feed"));
        let titles = at(visual, "inbox-card-title");
        assert_eq!((lead.left(), titles.left()), (name.left(), name.left()), "the label and the title share the card's left edge");
        assert!(settings.right() <= feed.right(), "the bar fits: {settings:?} in {feed:?}");
        act(&view, visual, "inbox.next", json!({})).unwrap();
        act(&view, visual, "inbox.details", json!({"show": "true"})).unwrap();
        draw(visual);
        draw(visual);
        assert!(!drawn(visual, "inbox-feed"));
        assert_eq!(at(visual, "inbox-opened").size.width, gpui::px(372.0));
        let back = at(visual, "inbox-close");
        visual.simulate_click(back.center(), gpui::Modifiers::none());
        draw(visual);
        assert!(drawn(visual, "inbox-feed") && !drawn(visual, "inbox-opened"));
    }

    #[gpui::test]
    fn an_inbox_with_no_name_starts_its_bar_at_the_cards_edge(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-session"}), window, cx));
        view.update(visual, |v, cx| v.apply(Loaded { feed: Some(Feed { title: None, ..feed_of("full") }), ..read(vec![note("a", 2, true)]) }, cx));
        draw(visual);
        draw(visual);
        let at = |visual: &mut gpui::VisualTestContext, part: &'static str| visual.debug_bounds(part).unwrap_or_else(|| panic!("{part} is drawn"));
        assert!(!drawn(visual, "inbox-name"), "no empty name takes a gap");
        let (all, icon) = (at(visual, "inbox-all"), at(visual, "inbox-card-icon"));
        assert_eq!(all.left(), icon.left(), "All and the cards share one left edge");
    }

    fn resize(visual: &mut gpui::VisualTestContext, width: f32) {
        visual.simulate_resize(gpui::size(gpui::px(width), gpui::px(640.0)));
        for _ in 0..3 {
            draw(visual);
        }
    }

    #[gpui::test]
    fn an_opened_card_stays_open_while_the_pane_gets_narrower_and_wider(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        for full in [true, false] {
            let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
            resize(visual, 1000.0);
            let cards = vec![note("a", 2, false), note("b", 1, false)];
            view.update(visual, |v, cx| v.apply(if full { read_full(cards) } else { read(cards) }, cx));
            act(&view, visual, "inbox.next", json!({})).unwrap();
            resize(visual, 400.0);
            assert!(drawn(visual, "inbox-feed") && !drawn(visual, "inbox-opened"), "a card that was only selected does not cover the list (full: {full})");
            act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
            for (width, list_too) in [(1000.0, true), (400.0, false), (1000.0, true)] {
                resize(visual, width);
                assert_eq!((drawn(visual, "inbox-opened"), drawn(visual, "inbox-feed")), (true, list_too), "{width} px, full: {full}");
            }
            act(&view, visual, "inbox.details", json!({"show": false})).unwrap();
            resize(visual, 400.0);
            assert!(!drawn(visual, "inbox-opened"), "a closed card stays closed (full: {full})");
        }
    }

    #[gpui::test]
    fn a_narrow_bar_keeps_its_menu_button_which_takes_all_and_unread(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| {
            v.read_for_test("Dependency updates of every repository", &[], cx);
            v.apply(read_full(vec![note("a", 1, false)]), cx);
        });
        for (width, show) in [(520.0, true), (331.0, true), (329.0, false), (260.0, false)] {
            resize(visual, width);
            assert_eq!(drawn(visual, "inbox-unread-only"), show, "{width} px");
            let gear = visual.debug_bounds("inbox-settings").unwrap();
            assert!(gear.right() <= gpui::px(width), "{width} px: the button ends at {:?}", gear.right());
        }
        let pick = |visual: &mut gpui::VisualTestContext, id: &str| {
            view.update_in(visual, |v, window, cx| {
                assert!(v.settings_entries().iter().any(|e| matches!(e, crate::ui::MenuEntry::Item { id: i, .. } if i.as_ref() == id)), "{id} is in the menu");
                v.pick_setting(id, window, cx);
            });
            visual.run_until_parked();
        };
        pick(visual, "show:unread");
        pick(visual, "sort:oldest");
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        let _watch = visual.update(|_, cx| cx.subscribe(&view, move |_, event: &InboxViewEvent, _| count.set(count.get() + usize::from(matches!(event, InboxViewEvent::Refresh)))));
        pick(visual, "refresh");
        assert_eq!(asked.get(), 1, "the row refreshes, as the button did");
        view.read_with(visual, |v, _| assert!(v.unread_only() && v.sort == Sort::Oldest));
        pick(visual, "show:all");
        view.read_with(visual, |v, _| assert!(!v.unread_only()));
        resize(visual, 600.0);
        // Sort and its three orders, a separator, Refresh, Archive all read, and the two settings with their labels.
        view.read_with(visual, |v, _| assert_eq!(v.settings_entries().len(), 9 + super::CARDS.len() + super::NOTIFY.len(), "a wide bar has All and Unread itself"));
    }

    /// Hayden (t-edmmurvj): every open card shows Archive without a hover, and after an archive the selection goes to the next card.
    #[gpui::test]
    fn an_open_card_shows_archive_and_the_selection_goes_on_after_an_archive(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        let three = || vec![note("a", 3, false), note("b", 2, false), note("c", 1, false)];
        view.update(visual, |v, cx| v.apply(read_full(three()), cx));
        draw(visual);
        assert!(drawn(visual, "inbox-card-archive"), "Archive shows with no pointer over the card");
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let _watch = visual.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &InboxViewEvent, _| match event {
                InboxViewEvent::Archive { item, archived } => log.borrow_mut().push((item.clone(), *archived)),
                InboxViewEvent::Command(name, args) => log.borrow_mut().push((format!("{name} {args}"), true)),
                _ => {}
            })
        });
        let archive = visual.debug_bounds("inbox-card-archive").unwrap().center();
        visual.simulate_click(archive, gpui::Modifiers::none());
        draw(visual);
        assert_eq!(asked.borrow().first().map(|(_, archived)| *archived), Some(true), "a click on it archives the card");
        assert!(!drawn(visual, "inbox-opened"), "and opens nothing");

        for _ in 0..2 {
            act(&view, visual, "inbox.next", json!({})).unwrap();
        }
        assert_eq!(selected(&view, visual).as_deref(), Some("b"));
        for (left, then, why) in [(vec!["a", "c"], Some("c"), "the next card down"), (vec!["a"], Some("a"), "the last card's place goes to the one above"), (vec![], None, "nothing is left")] {
            let items = three().into_iter().filter(|i| left.contains(&i.id.as_str())).collect();
            view.update(visual, |v, cx| v.apply(read_full(items), cx));
            assert_eq!(selected(&view, visual).as_deref(), then, "{why}");
        }

        view.update_in(visual, |v, window, cx| v.pick_setting("archive-read", window, cx));
        assert_eq!(asked.borrow().last(), Some(&(format!("inbox.archive_read {}", json!({"inbox": "box/in-mine"})), true)), "the menu's Archive all read asks the window");
    }

    #[gpui::test]
    fn back_from_a_card_the_list_is_where_it_was_or_at_the_card_the_keys_went_to(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        resize(visual, 400.0);
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
        resize(visual, 400.0);
        view.update(visual, |v, cx| v.open_card("i-30", cx));
        resize(visual, 400.0);
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        resize(visual, 400.0);
        let top = |visual: &mut gpui::VisualTestContext| view.update(visual, |v, _| (v.list.logical_scroll_top().item_ix, v.list.logical_scroll_top().offset_in_item));
        wheel(visual, 30.0);
        let before = top(visual);
        act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
        resize(visual, 400.0);
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        resize(visual, 400.0);
        assert_eq!(top(visual), before, "Esc goes back to the same place");
        assert_eq!(selected(&view, visual).as_deref(), Some("i-30"));

        act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
        for _ in 0..20 {
            act(&view, visual, "inbox.next", json!({})).unwrap();
            draw(visual);
            assert!(drawn(visual, "inbox-opened") && !drawn(visual, "inbox-feed"), "J goes to the next card without the list");
        }
        let now = selected(&view, visual).unwrap();
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        resize(visual, 400.0);
        shows_the_top_of(&view, visual, &now);
    }

    #[gpui::test]
    fn a_key_at_the_end_of_the_feed_leaves_the_hidden_list_where_it_was(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        resize(visual, 400.0);
        view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
        view.update(visual, |v, cx| v.open_card("i-59", cx));
        resize(visual, 400.0);
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        resize(visual, 400.0);
        wheel(visual, 120.0);
        let top = |visual: &mut gpui::VisualTestContext| view.update(visual, |v, _| (v.list.logical_scroll_top().item_ix, v.list.logical_scroll_top().offset_in_item));
        let before = top(visual);
        act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
        resize(visual, 400.0);
        act(&view, visual, "inbox.next", json!({})).unwrap();
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        resize(visual, 400.0);
        assert_eq!((selected(&view, visual).as_deref(), top(visual)), (Some("i-59"), before));
    }

    fn shows_the_top_of(view: &gpui::Entity<InboxView>, visual: &mut gpui::VisualTestContext, id: &str) {
        let (card, held) = view.update(visual, |v, _| (v.list.bounds_for_item(v.row_of(id).unwrap()), v.held_heading().is_some()));
        let feed = visual.debug_bounds("inbox-cards").unwrap();
        let edge = feed.top() + if held { crate::settings::z(super::DAY_ROW) } else { gpui::px(0.0) };
        assert!(card.is_some_and(|c| c.top() >= edge - gpui::px(1.0) && c.top() < feed.bottom()), "{id} shows in the list: {card:?} in {feed:?}");
    }

    /// The day heading that stays at the top covered the card's first lines after a restart or a notification.
    #[gpui::test]
    fn a_card_opened_over_a_hidden_list_is_not_under_the_day_heading_when_the_list_comes_back(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        for (kept, wide) in [(true, false), (true, true), (false, false), (false, true)] {
            for id in ["i-30", "i-31"] {
                let props = if kept { json!({"inbox": "box/in-mine", "open": id}) } else { json!({"inbox": "box/in-mine"}) };
                let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&props, window, cx));
                resize(visual, 400.0);
                view.update(visual, |v, cx| v.apply(read_full(unread_cards(60)), cx));
                if !kept {
                    view.update(visual, |v, cx| v.open_card(id, cx));
                }
                resize(visual, 400.0);
                assert!(!drawn(visual, "inbox-feed"));
                if !wide {
                    act(&view, visual, "inbox.escape", json!({})).unwrap();
                }
                resize(visual, if wide { 1000.0 } else { 400.0 });
                shows_the_top_of(&view, visual, id);
            }
        }
    }

    #[gpui::test]
    fn a_tab_brings_its_opened_card_back(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let kept: std::rc::Rc<std::cell::RefCell<Vec<serde_json::Value>>> = Default::default();
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine", "open": "b"}), window, cx));
        let into = kept.clone();
        visual.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &InboxViewEvent, _| {
                if let InboxViewEvent::Keep("open", id) = event {
                    into.borrow_mut().push(id.clone());
                }
            })
            .detach();
        });
        resize(visual, 400.0);
        view.update(visual, |v, cx| v.apply(read_full(vec![note("a", 2, false), note("b", 1, false)]), cx));
        resize(visual, 400.0);
        assert!(drawn(visual, "inbox-opened") && kept.borrow().is_empty());
        act(&view, visual, "inbox.prev", json!({})).unwrap();
        act(&view, visual, "inbox.escape", json!({})).unwrap();
        visual.run_until_parked();
        assert_eq!(*kept.borrow(), [json!("a"), json!(null)], "the tab holds the card the keys went to, then none");
        act(&view, visual, "inbox.details", json!({"show": true})).unwrap();
        // Gone from the feed and from its archive.
        view.update(visual, |v, cx| {
            v.apply(read_full(vec![note("b", 1, false)]), cx);
            v.apply_archived(Ok(Vec::new()), cx);
            v.select("b".into(), cx);
        });
        resize(visual, 400.0);
        assert!(!drawn(visual, "inbox-opened"), "the next card was not opened");
    }

    #[gpui::test]
    fn a_notification_opens_its_card_also_before_the_cards_are_read(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "local/in-mine", "details": false}), window, cx));
        view.update(visual, |v, cx| v.open_card("local/i-30", cx));
        view.update(visual, |v, cx| v.apply(read((0..40).map(|n| note(&format!("i-{n}"), 100 - n, false)).collect()), cx));
        draw(visual);
        assert_eq!(selected(&view, visual), Some("i-30".to_owned()), "either form of the id is this card");
        let named = |unread: bool| note("i-41", 200, unread);
        view.update(visual, |v, cx| v.open_card("local/i-41", cx));
        view.update(visual, |v, cx| v.apply(read(vec![Item { id: "local/i-41".into(), ..named(true) }]), cx));
        assert_eq!(selected(&view, visual), Some("local/i-41".to_owned()), "and it takes the id of its row");
        assert!(unread_ids(&view, visual).is_empty(), "so opening it reads it");
        view.update(visual, |v, cx| v.open_card("local/i-30", cx));
        view.update(visual, |v, cx| v.apply(read((0..40).map(|n| note(&format!("i-{n}"), 100 - n, false)).collect()), cx));
        draw(visual);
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
        view.update(visual, |v, cx| v.apply(read_full(vec![Item::from_row(&chart).unwrap()]), cx));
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
            view.update(visual, |v, cx| v.apply(read_full(vec![Item::from_row(&row).unwrap()]), cx));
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
    fn a_search_with_no_match_says_so_where_the_cards_start(cx: &mut gpui::TestAppContext) {
        use super::CARD_INSET;
        use crate::ui::section::{Drawn, probe};
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![pr("a", 3, true, "octo")]), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        act(&view, visual, "inbox.search", json!({"query": "nobody"})).unwrap();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        probe::take();
        visual.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let hint = probe::take().into_iter().find(|(d, _)| *d == Drawn::Hint).expect("the hint is drawn").1;
        let list = visual.debug_bounds("inbox-list-empty").expect("a search that matches nothing says so");
        let at = f32::from(hint.left() - list.left()) / crate::settings::zoom();
        assert!((at - CARD_INSET).abs() < 0.6, "the hint starts at {at}, the cards at {CARD_INSET}");
    }

    #[gpui::test]
    fn the_reading_keys_move_through_what_the_search_and_sort_show(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|window, cx| InboxView::from_props(&json!({"inbox": "box/in-mine"}), window, cx));
        view.update(visual, |v, cx| v.apply(read(vec![pr("a", 3, true, "octo"), pr("b", 2, false, "mona"), pr("c", 1, true, "octo")]), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-settings").is_some(), "the menu with the sort is always there");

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
        assert!(visual.debug_bounds("inbox-settings").is_some(), "the menu stays");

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
        assert!(!drawn(visual, "inbox-search-field"), "the filter waits behind Search");
        let search = visual.debug_bounds("inbox-search-open").expect("Search is in the bar");
        visual.simulate_click(search.center(), gpui::Modifiers::none());
        draw(visual);
        assert!(drawn(visual, "inbox-search-field"), "Search opens the filter");
        let field = visual.debug_bounds("inbox-search-field").unwrap();
        visual.simulate_click(field.center(), gpui::Modifiers::none());
        view.update_in(visual, |v, window, cx| assert!(v.typing(window, cx), "the click leaves the keyboard in the filter"));
        visual.simulate_keystrokes("a u t h o r : o c t o");
        view.read_with(visual, |v, cx| assert_eq!(v.search.read(cx).text(cx), "author:octo"));
        assert_eq!(view.read_with(visual, |v, _| v.visible_ids()), ["a"], "the typed query filters the list");
        view.update(visual, |v, cx| {
            v.search_open = false;
            cx.notify();
        });
        draw(visual);
        assert!(drawn(visual, "inbox-search-field"), "a filter that is set keeps the field in the bar");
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
