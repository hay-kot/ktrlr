//! The Inbox: the feeds of every machine the hub links, an open feed with its cards, and an opened card with its updates.
//!
//! The list of feeds is part of the [`Snapshot`](crate::model::Snapshot), read from `inbox.list` whenever a feed changed. An open feed
//! and an opened card each read their own op, follow the hub's `inbox` events, and read again when the link comes back. What they
//! read last stays with the hub, so a screen opens on it without a link. How a card reads is `ktrlr_card`'s to say, as on the
//! desktop. Nothing is queued: an action without a link fails with `unavailable`.

use crate::asks::{Ask, decode_ask};
use crate::hub::{Hub, Inner};
use crate::model::HubError;
use crate::rpc::Notice;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// The cards one read brings.
const PAGE: usize = 50;
/// The most `inbox_item.list` gives at once.
const PAGE_MAX: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct Feed {
    /// `<machine>/<id>`.
    pub id: String,
    pub machine: String,
    pub name: String,
    /// The names of the folders it sits in, outermost first.
    pub folders: Vec<String>,
    pub unread: u64,
    /// `every`, `urgent` or `muted`: which of its cards notify.
    pub notify: String,
    /// How much of a card its list shows: `full` or `short`.
    pub cards: String,
    /// Its machine did not answer, so this is what it said last.
    pub stale: bool,
}

/// The feeds of an `inbox.list` reply, by machine and then in the order of the desktop's tree: those in no folder first, then each
/// folder with its own. A machine that did not answer keeps the feeds it has in `last`.
pub(crate) fn decode_feeds(reply: &Value, last: &[Feed]) -> Vec<Feed> {
    let rows = |key: &str| reply[key].as_array().into_iter().flatten();
    let mut feeds = Vec::new();
    for machine in rows("machines") {
        let Some(name) = machine["name"].as_str() else { continue };
        if machine["state"] != "connected" || machine["error"].is_string() {
            feeds.extend(last.iter().filter(|feed| feed.machine == name).map(|feed| Feed { stale: true, ..feed.clone() }));
            continue;
        }
        let tree = Tree { inboxes: of_machine(rows("inboxes"), name), folders: of_machine(rows("folders"), name) };
        tree.collect(None, &mut Vec::new(), &mut feeds);
    }
    feeds
}

fn of_machine<'a>(rows: impl Iterator<Item = &'a Value>, machine: &str) -> Vec<&'a Value> {
    let mut rows: Vec<&Value> = rows.filter(|row| row["machine"] == machine).collect();
    rows.sort_by_key(|row| row["position"].as_i64().unwrap_or_default());
    rows
}

struct Tree<'a> {
    inboxes: Vec<&'a Value>,
    folders: Vec<&'a Value>,
}

impl Tree<'_> {
    /// The folder a row sits in, None at the top and for a folder that is not listed.
    fn parent<'v>(&self, row: &'v Value, key: &str) -> Option<&'v str> {
        row[key].as_str().filter(|id| self.folders.iter().any(|folder| folder["id"] == *id))
    }

    fn collect(&self, folder: Option<&str>, path: &mut Vec<(String, String)>, feeds: &mut Vec<Feed>) {
        for row in self.inboxes.iter().filter(|row| self.parent(row, "folder") == folder) {
            let word = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
            feeds.push(Feed {
                id: word("id"),
                machine: word("machine"),
                name: word("title"),
                folders: path.iter().map(|(_, name)| name.clone()).collect(),
                unread: row["unread"].as_u64().unwrap_or_default(),
                notify: word("notify"),
                cards: word("cards"),
                stale: false,
            });
        }
        for row in self.folders.iter().filter(|row| self.parent(row, "parent") == folder) {
            let (Some(id), Some(name)) = (row["id"].as_str(), row["name"].as_str()) else { continue };
            // Folders that hold each other would never end.
            if path.iter().any(|(above, _)| above == id) {
                continue;
            }
            path.push((id.to_owned(), name.to_owned()));
            self.collect(Some(id), path, feeds);
            path.pop();
        }
    }
}

/// Whether an event says that the list of feeds is out of date. An `inbox.item` alone does not: the count comes as `inbox.changed`.
pub(crate) fn changes_the_list(kind: &str) -> bool {
    matches!(kind, "inbox.changed" | "inbox.deleted" | "inbox.folder.changed" | "inbox.folder.deleted")
}

/// An image's room before its bytes are there: the widest it is drawn, and its width over its height.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct Picture {
    pub widest: f32,
    pub shape: f32,
}

/// The facts of a pull request or an issue. The words are the daemon's, for the status table to read.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct CardFacts {
    pub state: String,
    /// `owner/repo #12`.
    pub place: String,
    pub ci: String,
    pub review: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub branch: String,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct Card {
    /// `<machine>/<id>`.
    pub id: String,
    pub kind: String,
    pub title: String,
    /// The page it opens; None when it has none a browser can open.
    pub url: Option<String>,
    /// `info`, `success` or `error`.
    pub level: String,
    pub urgent: bool,
    pub at_ms: i64,
    /// Nobody read it since it last changed, here or on another device.
    pub unread: bool,
    /// It was unread at some time while its feed is open. Its title stays bold that long, so reading it moves no text.
    pub was_unread: bool,
    /// The one label of the lead line (`ktrlr_card::lead_label`): `Done`, `Note`, `Release · 2.14.0`.
    pub lead: String,
    /// What a full list shows of the body.
    pub excerpt: String,
    /// What opens the rest of a very long body in place, in words. None when the excerpt is all of it.
    pub show_all: Option<String>,
    /// What a short list says under the title, as plain text for two lines.
    pub short: String,
    /// The whole body, as Markdown.
    pub body: String,
    pub highlights: Vec<String>,
    /// A pull request's or an issue's.
    pub facts: Option<CardFacts>,
    /// A chart's data as JSON, for `chart_card` and `chart_plot`.
    pub chart: Option<String>,
    pub picture: Option<Picture>,
    /// The same picture in a list, where it is lower.
    pub list_picture: Option<Picture>,
    /// What an image shows, in words.
    pub alt: String,
    /// Changes when an image does.
    pub digest: String,
    /// Why it left the feed: Merged, Closed or Archived. None while it is in it.
    pub archived: Option<String>,
    /// The ask of a `question` card as it is now, open or settled. None for the other kinds and for a question that is gone.
    #[uniffi(default = None)]
    pub ask: Option<Ask>,
}

pub(crate) fn decode_card(row: &Value) -> Option<Card> {
    let word = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let (kind, data, body) = (word("kind"), &row["data"], word("body"));
    let (excerpt, left_out) = ktrlr_card::full_body(&kind, &body);
    let archived = (!row["archived_at"].is_null()).then(|| ktrlr_card::archived_badge(row["archived_reason"].as_str()).to_owned());
    let of = |key: &str| ktrlr_card::field(data, key).to_owned();
    let facts = matches!(kind.as_str(), "pr" | "issue").then(|| CardFacts {
        state: word("state"),
        place: ktrlr_card::place(data),
        ci: of("ci"),
        review: of("review"),
        additions: data["additions"].as_u64(),
        deletions: data["deletions"].as_u64(),
        branch: of("branch"),
        labels: ktrlr_card::texts(data, "labels").into_iter().map(str::to_owned).collect(),
    });
    let picture = |tallest: f32| {
        (kind == "image").then(|| {
            let (widest, shape) = ktrlr_card::picture_box(data["width"].as_f64().unwrap_or_default(), data["height"].as_f64().unwrap_or_default(), tallest);
            Picture { widest, shape }
        })
    };
    let ask = decode_ask(&row["ask"]);
    let unread = row["unread"] == true && archived.is_none();
    Some(Card {
        id: row["id"].as_str()?.to_owned(),
        title: ask.as_ref().map_or_else(|| word("title"), |_| ktrlr_card::who_asks(&row["ask"])),
        url: Some(word("url")).filter(|url| ktrlr_card::can_open(url)),
        level: word("level"),
        urgent: row["urgent"] == true,
        at_ms: row["last_event_at"].as_i64().unwrap_or_default(),
        unread,
        was_unread: unread,
        lead: ktrlr_card::lead_label(&kind, &word("level"), data),
        excerpt,
        show_all: (left_out > 0).then(|| ktrlr_card::show_all_label(left_out)),
        short: ask.as_ref().map_or_else(|| ktrlr_card::short_text(&kind, data, &body), |ask| ask.questions[0].question.clone()),
        highlights: ktrlr_card::texts(data, "highlights").into_iter().map(str::to_owned).collect(),
        facts,
        chart: (kind == "chart").then(|| data.to_string()),
        picture: picture(ktrlr_card::IMAGE_MAX),
        list_picture: picture(ktrlr_card::PHONE_LIST_IMAGE_MAX),
        alt: of("alt"),
        digest: of("digest"),
        archived,
        ask,
        kind,
        body: body.trim().to_owned(),
    })
}

/// One list of a feed: the cards in it or the archived ones, newest first.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct CardList {
    pub cards: Vec<Card>,
    /// Older cards wait at the hub.
    pub has_more: bool,
    /// It was read at least once.
    pub is_loaded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct FeedView {
    pub open: CardList,
    /// Read when the person first asks for it.
    pub archived: CardList,
    /// Why the last read failed, until one works. A link that is down is not one: the hub's link state says that.
    pub problem: Option<String>,
    /// The cards were read since the feed opened and since the link came up, so what the hub counts as unread is on the screen.
    pub is_current: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CardUpdate {
    pub summary: String,
    pub at_ms: i64,
    /// What it did to the card's life: Finished or Reopened.
    pub marker: Option<String>,
    /// It matters more than the others.
    pub is_strong: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CardReviewer {
    pub login: String,
    pub review: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CardCheck {
    pub name: String,
    pub state: String,
    pub url: Option<String>,
}

/// Who reviews a pull request and what checks it, read from GitHub when the card opens.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct CardPull {
    pub reviewers: Vec<CardReviewer>,
    pub checks: Vec<CardCheck>,
}

#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct CardView {
    /// None until the first read of a card that no feed on this phone had.
    pub card: Option<Card>,
    /// Newest first.
    pub updates: Vec<CardUpdate>,
    pub is_loaded: bool,
    /// None until GitHub answered, and for a card that is no pull request.
    pub pull: Option<CardPull>,
    /// Why GitHub's answer did not come.
    pub pull_problem: Option<String>,
    /// As `FeedView.problem`.
    pub problem: Option<String>,
}

fn decode_updates(reply: &Value) -> Vec<CardUpdate> {
    let mut updates: Vec<CardUpdate> = reply["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|event| CardUpdate {
            summary: event["summary"].as_str().unwrap_or_default().to_owned(),
            at_ms: event["created_at"].as_i64().unwrap_or_default(),
            marker: event["transition"].as_str().and_then(ktrlr_card::update_marker).map(str::to_owned),
            is_strong: event["attention"] == "activity",
        })
        .collect();
    updates.sort_by_key(|update| std::cmp::Reverse(update.at_ms));
    updates
}

fn decode_pull(reply: &Value) -> CardPull {
    let rows = |key: &str| reply[key].as_array().into_iter().flatten();
    let word = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    CardPull {
        reviewers: rows("reviewers").map(|row| CardReviewer { login: word(row, "login"), review: word(row, "state") }).collect(),
        checks: rows("checks").map(|row| CardCheck { name: word(row, "name"), state: word(row, "state"), url: Some(word(row, "url")).filter(|url| ktrlr_card::can_open(url)) }).collect(),
    }
}

#[uniffi::export(with_foreign)]
pub trait FeedListener: Send + Sync {
    /// The whole feed after a change. The listener must not call the feed before it returns.
    fn on_feed(&self, view: FeedView);
}

#[uniffi::export(with_foreign)]
pub trait CardListener: Send + Sync {
    /// The whole card after a change. The listener must not call the card before it returns.
    fn on_card(&self, view: CardView);
}

/// The daemon names a machine's own ids bare in events (`in-1`) and its lists qualify them (`local/in-1`).
fn bare(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

fn is_same(event: &Value, id: &str) -> bool {
    event.as_str().is_some_and(|named| bare(named) == bare(id))
}

#[derive(Clone, Default)]
struct Pages {
    list: CardList,
    /// Where the next page starts.
    next: Option<Value>,
}

impl Pages {
    /// Adds the next page.
    fn take(&mut self, reply: &Value) {
        let read = reply["items"].as_array().into_iter().flatten().filter_map(decode_card);
        let held: HashSet<String> = self.list.cards.iter().map(|card| card.id.clone()).collect();
        self.list.cards.extend(read.filter(|card| !held.contains(&card.id)));
        self.next = Some(&reply["next"]).filter(|next| !next.is_null()).cloned();
        self.list.has_more = self.next.is_some();
        self.list.is_loaded = true;
    }
}

#[derive(Clone, Default)]
struct FeedState {
    open: Pages,
    archived: Pages,
    /// The cards that were unread while the feed is open.
    fresh: HashSet<String>,
    /// The time of the change that a card's read mark from this phone covers, before a read of the feed says so too.
    marked: HashMap<String, i64>,
    problem: Option<String>,
    is_current: bool,
}

impl FeedState {
    fn view(&self) -> FeedView {
        let mut open = self.open.list.clone();
        for card in &mut open.cards {
            card.unread &= self.marked.get(&card.id).is_none_or(|up_to| *up_to < card.at_ms);
            card.was_unread = card.unread || self.fresh.contains(&card.id);
        }
        FeedView { open, archived: self.archived.list.clone(), problem: self.problem.clone(), is_current: self.is_current }
    }
}

/// Reads asked for while one runs become one more, and no two run at once.
#[derive(Default)]
struct Reads {
    is_wanted: AtomicBool,
    running: tokio::sync::Mutex<()>,
}

struct FeedShared {
    hub: Arc<Inner>,
    inbox: String,
    listener: Arc<dyn FeedListener>,
    state: Mutex<FeedState>,
    /// Held while the listener is told, so it never hears an older view after a newer one.
    push: Mutex<()>,
    reads: Reads,
}

/// A failure that the screen shows. A link that is down shows as that, over what was read before.
fn problem_of(error: &HubError, hub: &Inner) -> Option<String> {
    let HubError::Failed { message, .. } = error;
    hub.client().is_some().then(|| message.clone())
}

impl FeedShared {
    fn push(&self) {
        let _order = self.push.lock().unwrap();
        let view = self.state.lock().unwrap().view();
        self.listener.on_feed(view);
    }

    /// Whether an `inbox` event changes what this feed shows.
    fn is_about(&self, kind: &str, data: &Value) -> bool {
        match kind {
            "inbox.item" => {
                let held = || {
                    let state = self.state.lock().unwrap();
                    state.open.list.cards.iter().chain(&state.archived.list.cards).any(|card| is_same(&data["item"], &card.id))
                };
                data["inboxes"].as_array().is_some_and(|inboxes| inboxes.iter().any(|inbox| is_same(inbox, &self.inbox))) || held()
            }
            "inbox.changed" | "inbox.deleted" => is_same(&data["inbox"], &self.inbox),
            _ => false,
        }
    }

    async fn page(&self, archived: bool, limit: usize, before: Option<Value>) -> Result<Value, HubError> {
        let mut params = json!({"inbox": self.inbox, "limit": limit, "archived": archived});
        if let Some(before) = before {
            params["before"] = before;
        }
        self.hub.call("inbox_item.list", params).await
    }

    /// The newest cards of one list, as many as the screen has. The hub cuts a long answer, so that can take several.
    async fn newest(&self, archived: bool, shown: usize) -> Result<Pages, HubError> {
        let mut pages = Pages::default();
        loop {
            let missing = shown.saturating_sub(pages.list.cards.len());
            let reply = self.page(archived, missing.clamp(PAGE, PAGE_MAX), pages.next.take()).await?;
            pages.take(&reply);
            if pages.next.is_none() || pages.list.cards.len() >= shown {
                return Ok(pages);
            }
        }
    }

    /// Reads as many cards as the screen has, and the archived ones when it has them.
    async fn read(&self) -> Result<(), HubError> {
        self.reads.is_wanted.store(true, Ordering::SeqCst);
        let _one = self.reads.running.lock().await;
        if !self.reads.is_wanted.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let (open, archived) = {
            let state = self.state.lock().unwrap();
            (state.open.list.cards.len(), state.archived.list.is_loaded.then_some(state.archived.list.cards.len()))
        };
        let read = async {
            let open = self.newest(false, open).await?;
            let archived = match archived {
                Some(shown) => Some(self.newest(true, shown).await?),
                None => None,
            };
            Ok((open, archived))
        };
        let read = read.await;
        self.state.lock().unwrap().is_current = read.is_ok();
        self.settle(read, |state, (open, archived)| {
            state.open = open;
            if let Some(archived) = archived {
                state.archived = archived;
            }
        })
    }

    async fn read_more(&self, archived: bool) -> Result<(), HubError> {
        let _one = self.reads.running.lock().await;
        let before = {
            let state = self.state.lock().unwrap();
            let pages = if archived { &state.archived } else { &state.open };
            if pages.list.is_loaded && pages.next.is_none() {
                return Ok(());
            }
            pages.next.clone()
        };
        let read = self.page(archived, PAGE, before).await;
        self.settle(read, |state, reply| if archived { &mut state.archived } else { &mut state.open }.take(&reply))
    }

    /// Applies what a read brought, or keeps what was there and says why nothing came.
    fn settle<T>(&self, read: Result<T, HubError>, apply: impl FnOnce(&mut FeedState, T)) -> Result<(), HubError> {
        let result = {
            let mut state = self.state.lock().unwrap();
            let result = match read {
                Ok(read) => {
                    apply(&mut state, read);
                    let unread: HashSet<String> = state.open.list.cards.iter().filter(|card| card.unread).map(|card| card.id.clone()).collect();
                    // Once a read shows the mark, a later unread is someone's own: the desktop's, or another phone's.
                    state.marked.retain(|id, _| unread.contains(id));
                    state.fresh.extend(unread);
                    state.problem = None;
                    Ok(())
                }
                Err(error) => {
                    state.problem = problem_of(&error, &self.hub);
                    Err(error)
                }
            };
            self.hub.feeds.keep_feed(&self.inbox, &state);
            result
        };
        self.push();
        result
    }
}

struct CardShared {
    hub: Arc<Inner>,
    item: String,
    listener: Arc<dyn CardListener>,
    state: Mutex<CardView>,
    push: Mutex<()>,
    reads: Reads,
    pulls: Reads,
}

impl CardShared {
    fn push(&self) {
        let _order = self.push.lock().unwrap();
        let view = self.state.lock().unwrap().clone();
        self.listener.on_card(view);
    }

    fn change(&self, change: impl FnOnce(&mut CardView)) {
        {
            let mut state = self.state.lock().unwrap();
            change(&mut state);
            self.hub.feeds.keep_card(&self.item, &state);
        }
        self.push();
    }

    async fn read(&self) -> Result<(), HubError> {
        self.reads.is_wanted.store(true, Ordering::SeqCst);
        let one = self.reads.running.lock().await;
        if !self.reads.is_wanted.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let reply = match self.hub.call("inbox_item.show", json!({"item": self.item})).await {
            Ok(reply) => reply,
            Err(error) => {
                self.change(|view| view.problem = problem_of(&error, &self.hub));
                return Err(error);
            }
        };
        let card = decode_card(&reply);
        let is_pull = card.as_ref().is_some_and(|card| card.kind == "pr");
        self.change(|view| {
            // The feed it opened from marks it, and the op of one card does not say.
            let unread = view.card.as_ref().is_some_and(|shown| shown.unread);
            view.card = card.map(|card| Card { unread, was_unread: unread, ..card });
            view.updates = decode_updates(&reply);
            view.is_loaded = true;
            view.problem = None;
        });
        // GitHub can take long, and the card itself must follow the hub meanwhile.
        drop(one);
        if is_pull {
            self.read_pull().await;
        }
        Ok(())
    }

    async fn read_pull(&self) {
        self.pulls.is_wanted.store(true, Ordering::SeqCst);
        let _one = self.pulls.running.lock().await;
        if !self.pulls.is_wanted.swap(false, Ordering::SeqCst) {
            return;
        }
        let pull = self.hub.call("inbox_item.pr", json!({"item": self.item})).await;
        self.change(|view| match pull {
            Ok(reply) => (view.pull, view.pull_problem) = (Some(decode_pull(&reply)), None),
            // What GitHub said before still helps more than its error.
            Err(error) => view.pull_problem = problem_of(&error, &self.hub).filter(|_| view.pull.is_none()),
        });
    }
}

#[derive(Default)]
struct Kept {
    feeds: HashMap<String, FeedState>,
    cards: BTreeMap<String, CardView>,
}

/// The open feeds and cards of a hub, told of each `inbox` event, and what they read last.
#[derive(Default)]
pub(crate) struct Registry {
    feeds: Mutex<Vec<Weak<FeedShared>>>,
    cards: Mutex<Vec<Weak<CardShared>>>,
    kept: Mutex<Kept>,
}

fn add<T>(open: &Mutex<Vec<Weak<T>>>, shared: &Arc<T>) {
    let mut open = open.lock().unwrap();
    open.retain(|weak| weak.strong_count() > 0);
    open.push(Arc::downgrade(shared));
}

fn live<T>(open: &Mutex<Vec<Weak<T>>>) -> Vec<Arc<T>> {
    open.lock().unwrap().iter().filter_map(Weak::upgrade).collect()
}

impl Registry {
    /// A card that was opened before takes the feed's newer words too: it may have changed while it was closed.
    fn keep_feed(&self, inbox: &str, state: &FeedState) {
        let state = FeedState { fresh: HashSet::new(), marked: HashMap::new(), problem: None, is_current: false, ..state.clone() };
        let mut kept = self.kept.lock().unwrap();
        for card in state.open.list.cards.iter().chain(&state.archived.list.cards) {
            if let Some(view) = kept.cards.get_mut(&card.id) {
                view.card = Some(card.clone());
            }
        }
        kept.feeds.insert(inbox.to_owned(), state);
    }

    fn keep_card(&self, item: &str, view: &CardView) {
        let kept = CardView { pull_problem: None, problem: None, ..view.clone() };
        self.kept.lock().unwrap().cards.insert(item.to_owned(), kept);
    }

    /// The card as a feed on this phone had it last.
    fn known(&self, item: &str) -> CardView {
        let kept = self.kept.lock().unwrap();
        if let Some(view) = kept.cards.get(item) {
            return view.clone();
        }
        let mut cards = kept.feeds.values().flat_map(|feed| feed.open.list.cards.iter().chain(&feed.archived.list.cards));
        CardView { card: cards.find(|card| card.id == item).cloned(), ..CardView::default() }
    }

    /// Reads again what one notice of the events stream says has changed.
    pub(crate) fn route(&self, notice: &Notice) {
        let kind = notice.params["type"].as_str().unwrap_or_default();
        if notice.method != "event" || !kind.starts_with("inbox.") {
            return;
        }
        let data = &notice.params["data"];
        for feed in live(&self.feeds).into_iter().filter(|feed| feed.is_about(kind, data)) {
            tokio::spawn(async move { feed.read().await });
        }
        for card in live(&self.cards).into_iter().filter(|card| kind == "inbox.item" && is_same(&data["item"], &card.item)) {
            tokio::spawn(async move { card.read().await });
        }
    }

    /// Reads every open feed and card again: the link was new, or events were lost.
    pub(crate) fn reload(&self) {
        for feed in live(&self.feeds) {
            feed.state.lock().unwrap().is_current = false;
            feed.push();
            tokio::spawn(async move { feed.read().await });
        }
        for card in live(&self.cards) {
            tokio::spawn(async move { card.read().await });
        }
    }
}

/// A feed on the screen. It follows the hub until it is dropped.
#[derive(uniffi::Object)]
pub struct OpenFeed {
    shared: Arc<FeedShared>,
}

/// A card on the screen. It follows the hub until it is dropped.
#[derive(uniffi::Object)]
pub struct OpenCard {
    shared: Arc<CardShared>,
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Opens feed `inbox` on what this phone read of it last, which `view` has at once. `reload` reads it, and so does a link that
    /// comes back.
    pub fn open_feed(&self, inbox: String, listener: Arc<dyn FeedListener>) -> Arc<OpenFeed> {
        let hub = self.inner();
        let state = hub.feeds.kept.lock().unwrap().feeds.get(&inbox).cloned().unwrap_or_default();
        let shared = Arc::new(FeedShared { hub: hub.clone(), inbox, listener, state: Mutex::new(state), push: Mutex::new(()), reads: Reads::default() });
        add(&hub.feeds.feeds, &shared);
        Arc::new(OpenFeed { shared })
    }

    /// Opens card `item` on what this phone knows of it, which `view` has at once.
    pub fn open_card(&self, item: String, listener: Arc<dyn CardListener>) -> Arc<OpenCard> {
        let hub = self.inner();
        let state = hub.feeds.known(&item);
        let shared = Arc::new(CardShared { hub: hub.clone(), item, listener, state: Mutex::new(state), push: Mutex::new(()), reads: Reads::default(), pulls: Reads::default() });
        add(&hub.feeds.cards, &shared);
        Arc::new(OpenCard { shared })
    }

    /// Takes a card out of its feeds, or puts it back. The hub's event moves it on every screen.
    pub async fn archive_card(&self, item: String, archived: bool) -> Result<(), HubError> {
        self.inner().call("inbox_item.archive", json!({"item": item, "archived": archived})).await.map(drop)
    }

    /// Which cards of a feed notify: `every`, `urgent` or `muted`.
    pub async fn set_feed_notify(&self, inbox: String, notify: String) -> Result<(), HubError> {
        self.inner().call("inbox.update", json!({"inbox": inbox, "notify": notify})).await.map(drop)
    }

    /// How much of a card a feed's list shows, on every device: `full` or `short`.
    pub async fn set_feed_cards(&self, inbox: String, cards: String) -> Result<(), HubError> {
        self.inner().call("inbox.update", json!({"inbox": inbox, "cards": cards})).await.map(drop)
    }

    /// The bytes of an image card.
    pub async fn card_image(&self, item: String) -> Result<Vec<u8>, HubError> {
        let reply = self.inner().call("inbox_item.image", json!({"item": item})).await?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(reply["base64"].as_str().unwrap_or_default());
        bytes.map_err(|error| HubError::Failed { kind: "internal".into(), message: format!("the image cannot be read: {error}") })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl OpenFeed {
    pub fn view(&self) -> FeedView {
        self.shared.state.lock().unwrap().view()
    }

    pub async fn reload(&self) -> Result<(), HubError> {
        self.shared.read().await
    }

    /// Reads the next older cards. The first call for the archived ones reads their first page.
    pub async fn load_more(&self, archived: bool) -> Result<(), HubError> {
        self.shared.read_more(archived).await
    }

    /// Marks cards of the feed read on every device, up to the change this screen shows. They are read here at once, and unread again
    /// when the hub did not take it.
    pub async fn mark_read(&self, items: Vec<String>) -> Result<(), HubError> {
        let marks: Vec<(String, i64)> = {
            let mut state = self.shared.state.lock().unwrap();
            let unread = state.view().open.cards.into_iter().filter(|card| card.unread && items.contains(&card.id));
            let marks: Vec<(String, i64)> = unread.map(|card| (card.id, card.at_ms)).collect();
            state.marked.extend(marks.iter().cloned());
            marks
        };
        if marks.is_empty() {
            return Ok(());
        }
        self.shared.push();
        let mut result = Ok(());
        for (item, up_to) in marks {
            if let Err(error) = self.shared.hub.call("inbox_item.mark", json!({"item": item, "up_to": up_to})).await {
                self.shared.state.lock().unwrap().marked.remove(&item);
                result = Err(error);
            }
        }
        if result.is_err() {
            self.shared.push();
        }
        result
    }

    /// Marks a card unread again on every device. The hub's event brings the mark.
    pub async fn mark_unread(&self, item: String) -> Result<(), HubError> {
        self.shared.hub.call("inbox_item.mark", json!({"item": item, "read": false})).await?;
        self.shared.state.lock().unwrap().marked.remove(&item);
        self.shared.read().await
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl OpenCard {
    pub fn view(&self) -> CardView {
        self.shared.state.lock().unwrap().clone()
    }

    /// Marks the card read on every device, up to the change this screen shows.
    pub async fn mark_read(&self) -> Result<(), HubError> {
        let Some(card) = self.view().card.filter(|card| card.archived.is_none()) else { return Ok(()) };
        self.shared.hub.call("inbox_item.mark", json!({"item": self.shared.item, "up_to": card.at_ms})).await.map(drop)
    }

    pub async fn reload(&self) -> Result<(), HubError> {
        self.shared.read().await
    }
}

/// A day over the cards of a feed, and how many of them sit under it.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CardDay {
    pub label: String,
    pub count: u32,
}

/// The days over cards of these times, which come newest first. `offset_secs` is the phone's zone ahead of UTC.
#[uniffi::export]
pub fn card_days(times_ms: Vec<i64>, now_ms: i64, offset_secs: i64) -> Vec<CardDay> {
    ktrlr_card::group_by_day(&times_ms, now_ms, offset_secs).into_iter().map(|(day, cards)| CardDay { label: day.label().to_owned(), count: cards.len() as u32 }).collect()
}

/// One choice of a feed's setting.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FeedOption {
    /// The daemon's word, as `Feed.notify` and `Feed.cards` have it.
    pub word: String,
    pub label: String,
    pub about: String,
}

fn feed_options(choices: &[ktrlr_card::Choice]) -> Vec<FeedOption> {
    choices.iter().map(|choice| FeedOption { word: choice.word.into(), label: choice.label.into(), about: choice.about.into() }).collect()
}

#[uniffi::export]
pub fn notify_options() -> Vec<FeedOption> {
    feed_options(&ktrlr_card::NOTIFY)
}

#[uniffi::export]
pub fn card_options() -> Vec<FeedOption> {
    feed_options(&ktrlr_card::CARDS)
}

/// A count of unread cards: empty at zero and `99+` past two digits.
#[uniffi::export]
pub fn unread_label(unread: u64) -> String {
    ktrlr_card::unread_label(unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inbox(id: &str, folder: Value, position: i64) -> Value {
        json!({"id": id, "machine": id.split('/').next(), "title": id.to_uppercase(), "folder": folder, "position": position, "unread": 1, "notify": "urgent"})
    }

    #[test]
    fn feeds_come_in_the_order_of_the_desktops_tree_with_the_folders_they_sit_in() {
        let folder = |id: &str, parent: Value, position: i64| json!({"id": id, "machine": "local", "name": id.rsplit('/').next(), "parent": parent, "position": position});
        let reply = json!({
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "connected"}],
            "folders": [folder("local/ci", json!("local/work"), 0), folder("local/work", json!(null), 1), folder("local/home", json!(null), 0)],
            "inboxes": [
                inbox("local/deep", json!("local/ci"), 0), inbox("local/late", json!(null), 5), inbox("local/first", json!(null), 1),
                inbox("local/garden", json!("local/home"), 0), inbox("local/lost", json!("local/gone"), 9), inbox("box/far", json!(null), 0),
            ],
        });
        let feeds = decode_feeds(&reply, &[]);
        let shown: Vec<(&str, String)> = feeds.iter().map(|feed| (feed.id.as_str(), feed.folders.join("/"))).collect();
        let shown: Vec<(&str, &str)> = shown.iter().map(|(id, folders)| (*id, folders.as_str())).collect();
        assert_eq!(
            shown,
            [("local/first", ""), ("local/late", ""), ("local/lost", ""), ("local/garden", "home"), ("local/deep", "work/ci"), ("box/far", "")],
            "a feed in a folder that is not listed is not lost"
        );
    }

    #[test]
    fn folders_that_hold_each_other_end() {
        let folder = |id: &str, parent: &str| json!({"id": id, "machine": "local", "name": id, "parent": parent, "position": 0});
        let reply = json!({"machines": [{"name": "local", "state": "connected"}], "folders": [folder("a", "a")], "inboxes": [inbox("local/x", json!(null), 0)]});
        assert_eq!(decode_feeds(&reply, &[]).len(), 1);
    }

    #[test]
    fn a_machine_that_does_not_answer_keeps_its_feeds_and_one_that_is_gone_does_not() {
        let last = ["attic/a", "box/b", "old/c"].map(|id| Feed { id: id.into(), machine: id.split('/').next().unwrap().into(), unread: 3, ..Feed::default() });
        let reply = json!({"machines": [{"name": "attic", "state": "offline"}, {"name": "box", "state": "connected", "error": "timed out"}], "inboxes": [], "folders": []});
        let feeds = decode_feeds(&reply, &last);
        assert_eq!(feeds.iter().map(|feed| (feed.id.as_str(), feed.stale, feed.unread)).collect::<Vec<_>>(), [("attic/a", true, 3), ("box/b", true, 3)]);
    }

    #[test]
    fn each_kind_of_card_brings_what_its_screen_draws() {
        let card = |row: Value| decode_card(&row).unwrap();
        let pull = card(
            json!({"id": "local/i-1", "kind": "pr", "title": "T", "body": "Long", "url": "https://x/1", "state": "open", "data": {"repo": "acme/api", "num": 4, "ci": "failing", "additions": 3, "labels": ["bug"]}}),
        );
        let facts = pull.facts.unwrap();
        assert_eq!((facts.place.as_str(), facts.ci.as_str(), facts.additions, facts.labels), ("acme/api #4", "failing", Some(3), vec!["bug".to_owned()]));
        assert_eq!((pull.excerpt.as_str(), pull.body.as_str()), ("", "Long"), "the feed keeps to the facts");
        let image = card(json!({"id": "i", "kind": "image", "data": {"width": 100, "height": 50, "alt": "A door"}}));
        assert_eq!((image.picture, image.alt.as_str(), image.url), (Some(Picture { widest: 100.0, shape: 2.0 }), "A door", None));
        let tall = card(json!({"id": "i", "kind": "image", "data": {"width": 800, "height": 800}}));
        assert_eq!((tall.picture.unwrap().widest, tall.list_picture.unwrap().widest), (340.0, 170.0), "lower in the list than opened");
        let long = card(json!({"id": "i", "kind": "note", "body": "One line.\n\n".repeat(50), "data": {}}));
        assert_eq!((long.show_all.as_deref(), long.short.starts_with("One line. One line.")), (Some("Show all, 30 more lines"), true));
        let chart = card(json!({"id": "i", "kind": "chart", "data": {"title": "T"}}));
        assert_eq!(chart.chart.as_deref(), Some("{\"title\":\"T\"}"));
        let archived = card(json!({"id": "i", "kind": "note", "unread": true, "archived_at": 5, "archived_reason": "merged", "data": {}}));
        assert_eq!((archived.archived.as_deref(), archived.unread), (Some("Merged"), false));
        let done = card(json!({"id": "i", "kind": "note", "level": "success", "urgent": true, "data": {}}));
        let release = card(json!({"id": "i", "kind": "release", "level": "success", "data": {"version": "v2"}}));
        assert_eq!((done.lead.as_str(), release.lead.as_str()), ("Done", "Release \u{b7} v2"), "one label, the shared rule's");
        assert_eq!(decode_card(&json!({"title": "no id"})), None);
    }

    #[test]
    fn an_older_page_adds_only_what_is_new_and_the_last_one_ends_the_list() {
        let page = |ids: &[&str], next: Value| json!({"items": ids.iter().map(|id| json!({"id": id, "data": {}})).collect::<Vec<_>>(), "next": next});
        let mut pages = Pages::default();
        pages.take(&page(&["c", "b"], json!("b")));
        assert!(pages.list.has_more);
        pages.take(&page(&["b", "a"], json!(null)));
        assert_eq!(pages.list.cards.iter().map(|card| card.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
        assert!(!pages.list.has_more);
    }
}
