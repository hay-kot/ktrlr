//! The Inbox as the app drives it: over the demo, whose daemon changes and tells as a real one does, and over a small daemon whose
//! link a test cuts.

mod support;
use support::heard::{Listened, listener};

use ktrlr_mobile::feeds::{CardListener, CardView, Feed, FeedListener, FeedView, OpenCard, OpenFeed};
use ktrlr_mobile::hub::{Hub, HubOptions, LinkState};
use ktrlr_mobile::model::HubError;
use ktrlr_mobile::transport::{DuplexTransport, Link, LinkFactory, Transport};
use ktrlr_proto::{ErrorKind, RpcError, reply};
use serde_json::{Value, json};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

struct Told<T>(Mutex<mpsc::UnboundedSender<T>>);

impl FeedListener for Told<FeedView> {
    fn on_feed(&self, view: FeedView) {
        let _ = self.0.lock().unwrap().send(view);
    }
}

impl CardListener for Told<CardView> {
    fn on_card(&self, view: CardView) {
        let _ = self.0.lock().unwrap().send(view);
    }
}

struct Views<T>(mpsc::UnboundedReceiver<T>);

impl<T> Views<T> {
    async fn until(&mut self, wanted: impl Fn(&T) -> bool) -> T {
        loop {
            let view = self.0.recv().await.expect("the screen was dropped");
            if wanted(&view) {
                return view;
            }
        }
    }
}

fn told<T>() -> (Arc<Told<T>>, Views<T>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Told(Mutex::new(tx))), Views(rx))
}

fn open(hub: &Hub, inbox: &str) -> (Arc<OpenFeed>, Views<FeedView>) {
    let (listener, views) = told();
    (hub.open_feed(inbox.into(), listener), views)
}

fn open_card(hub: &Hub, card: &str) -> (Arc<OpenCard>, Views<CardView>) {
    let (listener, views) = told();
    (hub.open_card(card.into(), listener), views)
}

fn titles(view: &FeedView) -> Vec<&str> {
    view.open.cards.iter().map(|card| card.title.as_str()).collect()
}

async fn demo() -> (Arc<Hub>, Listened) {
    let (listener, mut heard) = listener();
    let hub = Hub::demo(listener);
    hub.start().await;
    heard.connected().await;
    heard.snapshot(|s| !s.feeds.is_empty()).await;
    (hub, heard)
}

fn feed(feeds: &[Feed], name: &str) -> Feed {
    feeds.iter().find(|feed| feed.name == name).unwrap_or_else(|| panic!("no feed {name}")).clone()
}

#[tokio::test(start_paused = true)]
async fn a_feed_that_is_read_loses_its_count_everywhere_and_stays_bold_on_this_screen() {
    let (hub, mut heard) = demo().await;
    let feeds = hub.snapshot().feeds;
    assert_eq!(
        feeds.iter().map(|f| (f.machine.as_str(), f.folders.join("/"), f.name.as_str())).collect::<Vec<_>>(),
        [("local", String::new(), "Pull requests"), ("local", "Recipes".into(), "Releases"), ("local", "Recipes".into(), "Numbers"), ("demo-box", String::new(), "Website"),]
    );
    let site = feed(&feeds, "Website");
    assert!(site.unread > 0);

    let (screen, mut views) = open(&hub, &site.id);
    assert!(!screen.view().open.is_loaded, "nothing was read yet");
    screen.reload().await.unwrap();
    let shown = views.until(|view| view.open.is_loaded).await;
    assert_eq!(
        titles(&shown),
        [
            "The nightly backup did not finish",
            "The weekly export finished",
            "How the search move went, and what is left to do before the old index can go",
            "claude asked",
            "The new pricing page",
            "Rotate the deploy key before Friday"
        ]
    );
    assert_eq!(shown.open.cards.iter().map(|c| c.unread).collect::<Vec<_>>(), [true, true, true, false, false, false]);

    screen.mark_read(shown.open.cards.iter().map(|card| card.id.clone()).collect()).await.unwrap();
    heard.snapshot(|s| feed(&s.feeds, "Website").unread == 0).await;
    let read = views.until(|view| !view.open.cards[0].unread).await;
    assert!(read.open.cards[0].was_unread && !read.open.cards[3].was_unread, "reading a card does not change its title while the feed is open");
    let (again, _views) = open(&hub, &site.id);
    again.reload().await.unwrap();
    assert!(!again.view().open.cards[0].was_unread, "the next visit starts without it");
}

#[tokio::test(start_paused = true)]
async fn a_card_is_marked_read_alone_and_unread_again() {
    let (hub, mut heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    let (screen, mut views) = open(&hub, &site.id);
    screen.reload().await.unwrap();
    let unread = |view: &FeedView| view.open.cards.iter().map(|card| card.unread).collect::<Vec<_>>();
    let ids: Vec<String> = screen.view().open.cards.iter().map(|card| card.id.clone()).collect();

    screen.mark_read(vec![ids[1].clone(), ids[3].clone()]).await.unwrap();
    assert_eq!(unread(&screen.view()), [true, false, true, false, false, false], "at once, and a card that was read is left alone");
    heard.snapshot(|s| feed(&s.feeds, "Website").unread == 2).await;

    screen.mark_unread(ids[3].clone()).await.unwrap();
    views.until(|view| view.open.cards[3].unread).await;
    screen.mark_unread(ids[1].clone()).await.unwrap();
    assert_eq!(unread(&views.until(|view| view.open.cards[1].unread).await), [true, true, true, true, false, false]);

    screen.mark_read(vec![ids[1].clone()]).await.unwrap();
    screen.reload().await.unwrap();
    let (desktop, _seen) = open(&hub, &site.id);
    desktop.mark_unread(ids[1].clone()).await.unwrap();
    screen.reload().await.unwrap();
    assert!(screen.view().open.cards[1].unread, "marked unread on another device");

    let (card, _views) = open_card(&hub, &ids[0]);
    card.reload().await.unwrap();
    card.mark_read().await.unwrap();
    assert!(!views.until(|view| !view.open.cards[0].unread).await.open.cards[0].unread, "an opened card is read in its feed too");
}

#[tokio::test(start_paused = true)]
async fn how_much_a_feed_shows_of_a_card_reaches_the_hub_and_comes_back_in_the_list() {
    let (hub, mut heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    assert_eq!(site.cards, "full");
    hub.set_feed_cards(site.id, "short".into()).await.unwrap();
    heard.snapshot(|s| feed(&s.feeds, "Website").cards == "short").await;
}

#[tokio::test(start_paused = true)]
async fn an_archived_card_moves_to_the_archive_and_back() {
    let (hub, _heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    let (screen, mut views) = open(&hub, &site.id);
    screen.reload().await.unwrap();
    screen.load_more(true).await.unwrap();
    let before = screen.view();
    assert!(before.archived.is_loaded && before.archived.cards.is_empty());

    let card = before.open.cards[0].id.clone();
    hub.archive_card(card.clone(), true).await.unwrap();
    let moved = views.until(|view| view.archived.cards.len() == 1).await;
    assert_eq!((moved.open.cards.len(), moved.archived.cards[0].archived.as_deref()), (before.open.cards.len() - 1, Some("Archived")));

    hub.archive_card(card, false).await.unwrap();
    let back = views.until(|view| view.archived.cards.is_empty()).await;
    assert_eq!(titles(&back), titles(&before));
}

#[tokio::test(start_paused = true)]
async fn the_notify_setting_reaches_the_hub_and_comes_back_in_the_list() {
    let (hub, mut heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    assert_eq!(site.notify, "urgent");
    hub.set_feed_notify(site.id, "muted".into()).await.unwrap();
    heard.snapshot(|s| feed(&s.feeds, "Website").notify == "muted").await;
}

#[tokio::test(start_paused = true)]
async fn an_opened_card_starts_from_its_feed_and_reads_its_updates_and_checks() {
    let (hub, _heard) = demo().await;
    let pulls = feed(&hub.snapshot().feeds, "Pull requests");
    let (screen, _views) = open(&hub, &pulls.id);
    screen.reload().await.unwrap();
    let row = screen.view().open.cards[0].clone();

    let (card, mut views) = open_card(&hub, &row.id);
    let first = card.view();
    assert_eq!(first.card.as_ref().map(|c| c.title.as_str()), Some("Import a recipe from a link"), "no blank page while it reads");
    assert!(!first.is_loaded);
    card.reload().await.unwrap();
    let read = views.until(|view| view.pull.is_some()).await;
    assert_eq!(read.updates.iter().map(|u| u.summary.as_str()).collect::<Vec<_>>(), ["Approved by robin", "Posted"]);
    let pull = read.pull.unwrap();
    assert_eq!((pull.reviewers[0].login.as_str(), pull.checks[0].state.as_str(), pull.checks[1].url.clone()), ("robin", "failing", None));

    hub.archive_card(row.id, true).await.unwrap();
    views.until(|view| view.card.as_ref().is_some_and(|c| c.archived.is_some())).await;
}

#[tokio::test(start_paused = true)]
async fn a_card_that_changed_while_it_was_closed_opens_as_its_feed_shows_it() {
    let (hub, _heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    let (screen, mut feeds) = open(&hub, &site.id);
    screen.reload().await.unwrap();
    let row = screen.view().open.cards[0].id.clone();

    let (card, mut views) = open_card(&hub, &row);
    card.reload().await.unwrap();
    hub.archive_card(row.clone(), true).await.unwrap();
    let last = views.until(|view| view.card.as_ref().is_some_and(|c| c.archived.is_some())).await;
    feeds.until(|view| view.open.cards.iter().all(|c| c.id != row)).await;
    drop((card, views));

    hub.archive_card(row.clone(), false).await.unwrap();
    feeds.until(|view| view.open.cards.iter().any(|c| c.id == row)).await;
    let again = open_card(&hub, &row).0.view();
    assert_eq!(again.card.unwrap().archived, None, "without a link nothing would correct it");
    assert_eq!(again.updates, last.updates, "what was read of it stays");
}

#[tokio::test(start_paused = true)]
async fn the_bytes_of_an_image_come_decoded() {
    let (hub, _heard) = demo().await;
    let site = feed(&hub.snapshot().feeds, "Website");
    let (screen, _views) = open(&hub, &site.id);
    screen.reload().await.unwrap();
    let image = screen.view().open.cards.into_iter().find(|card| card.kind == "image").unwrap();
    assert!(hub.card_image(image.id).await.unwrap().starts_with(b"\x89PNG"));
    let note = screen.view().open.cards[0].clone();
    assert!(hub.card_image(note.id).await.is_err());
}

/// A daemon with one feed, whose link is up or down as the test says.
#[derive(Default)]
struct Site {
    is_down: bool,
    titles: Vec<String>,
    /// What `inbox_item.list` answers in place of the cards.
    refusal: Option<String>,
    /// GitHub never answers.
    holds_pull: bool,
    links: JoinSet<()>,
}

#[derive(Clone, Default)]
struct Links(Arc<Mutex<Site>>);

impl LinkFactory for Links {
    fn open(&self) -> Pin<Box<dyn Future<Output = io::Result<Link>> + Send + '_>> {
        let (client, daemon) = DuplexTransport::pair();
        let mut site = self.0.lock().unwrap();
        if site.is_down {
            return Box::pin(async { Err(io::Error::other("no route to the hub")) });
        }
        site.links.spawn(serve(self.0.clone(), daemon));
        Box::pin(client.open())
    }
}

async fn serve(site: Arc<Mutex<Site>>, stream: DuplexStream) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let request: Value = serde_json::from_str(&line).unwrap();
        if request["method"] == "inbox_item.pr" && site.lock().unwrap().holds_pull {
            continue;
        }
        let mut out = reply(request["id"].clone(), answer(&site.lock().unwrap(), &request)).to_string();
        out.push('\n');
        if write.write_all(out.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn answer(site: &Site, request: &Value) -> Result<Value, RpcError> {
    let params = &request["params"];
    Ok(match request["method"].as_str().unwrap() {
        "inbox.list" => {
            json!({"machines": [{"name": "local", "state": "connected"}], "folders": [], "inboxes": [{"id": "local/in-1", "machine": "local", "title": "CI", "position": 0, "unread": 0, "notify": "every"}]})
        }
        "inbox_item.list" => {
            if let Some(words) = &site.refusal {
                return Err(RpcError::new(ErrorKind::Internal, words.clone()));
            }
            let from: usize = params["before"].as_str().map_or(0, |next| next.parse().unwrap());
            let to = (from + params["limit"].as_u64().unwrap() as usize).min(site.titles.len());
            let items: Vec<Value> = (from..to).map(|i| json!({"id": format!("local/i-{i}"), "title": site.titles[i], "kind": "note", "data": {}})).collect();
            json!({"items": items, "next": (to < site.titles.len()).then(|| to.to_string())})
        }
        "inbox_item.show" => json!({"id": params["item"], "title": site.titles[0], "kind": "pr", "data": {}, "events": []}),
        method => support::scripted_daemon::answer(method),
    })
}

async fn site(titles: &[&str]) -> (Links, Arc<Hub>, Listened) {
    let links = Links::default();
    links.0.lock().unwrap().titles = titles.iter().map(|t| (*t).to_owned()).collect();
    let (listener, mut heard) = listener();
    let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::from_secs(1), ..HubOptions::default() };
    let hub = Hub::new_with(Arc::new(links.clone()), None, listener, None, options);
    hub.start().await;
    heard.connected().await;
    (links, hub, heard)
}

#[tokio::test(start_paused = true)]
async fn without_a_link_the_cards_stay_an_action_says_so_and_the_link_brings_what_is_new() {
    let (links, hub, mut heard) = site(&["Red", "Green"]).await;
    let (screen, mut views) = open(&hub, "local/in-1");
    screen.reload().await.unwrap();
    views.until(|view| view.open.cards.len() == 2).await;

    {
        let mut site = links.0.lock().unwrap();
        site.is_down = true;
        site.links.abort_all();
    }
    heard.link(|link| matches!(link, LinkState::Offline { .. })).await;
    let refused = [hub.archive_card("local/i-0".into(), true).await, hub.set_feed_notify("local/in-1".into(), "muted".into()).await, screen.reload().await];
    for result in refused {
        assert!(matches!(result, Err(HubError::Failed { ref kind, .. }) if kind == "unavailable"), "{result:?}");
    }
    assert_eq!((titles(&screen.view()), screen.view().problem), (vec!["Red", "Green"], None), "the link's own strip says it is down");
    assert_eq!(titles(&open(&hub, "local/in-1").0.view()), ["Red", "Green"], "a feed that was read opens without a link");

    {
        let mut site = links.0.lock().unwrap();
        site.is_down = false;
        site.titles.insert(0, "Blue".into());
    }
    hub.wake();
    let back = views.until(|view| view.open.cards.len() == 3).await;
    assert_eq!(titles(&back), ["Blue", "Red", "Green"], "nobody asked for it");
}

#[tokio::test(start_paused = true)]
async fn a_read_the_hub_refuses_says_why_over_the_cards_that_were_there() {
    let (links, hub, _heard) = site(&["Red"]).await;
    let (screen, _views) = open(&hub, "local/in-1");
    screen.reload().await.unwrap();
    links.0.lock().unwrap().refusal = Some("attic cannot be reached".into());
    screen.reload().await.unwrap_err();
    assert_eq!((titles(&screen.view()), screen.view().problem.as_deref()), (vec!["Red"], Some("attic cannot be reached")));
    links.0.lock().unwrap().refusal = None;
    screen.reload().await.unwrap();
    assert_eq!(screen.view().problem, None);
}

#[tokio::test(start_paused = true)]
async fn a_feed_is_current_only_while_its_last_read_worked_since_it_opened() {
    let (links, hub, _heard) = site(&["Red"]).await;
    let (screen, _views) = open(&hub, "local/in-1");
    screen.reload().await.unwrap();
    assert!(screen.view().is_current);
    let (again, _views) = open(&hub, "local/in-1");
    assert_eq!((titles(&again.view()), again.view().is_current), (vec!["Red"], false), "what an earlier screen read is not what the hub has now");
    links.0.lock().unwrap().refusal = Some("attic cannot be reached".into());
    screen.reload().await.unwrap_err();
    assert!(!screen.view().is_current);
}

#[tokio::test(start_paused = true)]
async fn a_card_follows_the_hub_while_github_does_not_answer() {
    let (links, hub, _heard) = site(&["Import a recipe"]).await;
    links.0.lock().unwrap().holds_pull = true;
    let (screen, mut views) = open_card(&hub, "local/i-0");
    let mut reads = JoinSet::new();
    let first = screen.clone();
    reads.spawn(async move { first.reload().await });
    views.until(|view| view.is_loaded).await;
    links.0.lock().unwrap().titles[0] = "Import two recipes".into();
    reads.spawn(async move { screen.reload().await });
    let changed = views.until(|view| view.card.as_ref().is_some_and(|card| card.title == "Import two recipes"));
    tokio::time::timeout(Duration::from_secs(60), changed).await.expect("the change waits for GitHub");
}

#[tokio::test(start_paused = true)]
async fn a_new_read_keeps_more_cards_than_the_hub_gives_at_once() {
    let names: Vec<String> = (0..600).map(|i| format!("Card {i}")).collect();
    let (_links, hub, _heard) = site(&names.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let (screen, _views) = open(&hub, "local/in-1");
    screen.reload().await.unwrap();
    while screen.view().open.has_more {
        screen.load_more(false).await.unwrap();
    }
    screen.reload().await.unwrap();
    assert_eq!(screen.view().open.cards.len(), 600);
}

#[tokio::test(start_paused = true)]
async fn older_cards_come_a_page_at_a_time_and_a_new_read_keeps_them() {
    let names: Vec<String> = (0..120).map(|i| format!("Card {i}")).collect();
    let (_links, hub, _heard) = site(&names.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let (screen, _views) = open(&hub, "local/in-1");
    screen.reload().await.unwrap();
    assert_eq!((screen.view().open.cards.len(), screen.view().open.has_more), (50, true));
    screen.load_more(false).await.unwrap();
    assert_eq!(screen.view().open.cards.len(), 100);
    screen.reload().await.unwrap();
    assert_eq!(screen.view().open.cards.len(), 100, "a read does not throw the reader back to the first page");
    screen.load_more(false).await.unwrap();
    screen.load_more(false).await.unwrap();
    assert_eq!((titles(&screen.view()).len(), screen.view().open.has_more), (120, false));
}
