//! The demo's Inbox: feeds on both machines with one card of each kind, and the ops that read and change them.

use super::link::Demo;
use super::world::{BOX, LOCAL, World, not_found, now_ms, text};
use base64::Engine as _;
use ktrlr_proto::RpcError;
use serde_json::{Value, json};
use std::sync::Arc;

type Reply = Result<Value, RpcError>;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// A made-up pricing page, 720 by 440.
const PRICING: &[u8] = include_bytes!("../../assets/demo-pricing.png");

struct Inbox {
    id: String,
    machine: &'static str,
    title: &'static str,
    folder: Option<String>,
    notify: String,
    seen_up_to: i64,
}

struct Item {
    inbox: String,
    /// The `inbox_item.list` row without what the seen mark says.
    row: Value,
    updates: Vec<Value>,
    pull: Value,
}

impl Item {
    fn id(&self) -> &str {
        text(&self.row, "id")
    }

    fn at(&self) -> i64 {
        self.row["last_event_at"].as_i64().unwrap_or_default()
    }

    fn is_open(&self) -> bool {
        self.row["archived_at"].is_null()
    }
}

#[derive(Default)]
pub(super) struct Feeds {
    folders: Vec<Value>,
    inboxes: Vec<Inbox>,
    items: Vec<Item>,
}

impl Feeds {
    fn inbox(&mut self, id: &str) -> Result<&mut Inbox, RpcError> {
        self.inboxes.iter_mut().find(|inbox| inbox.id == id).ok_or_else(|| not_found("that inbox"))
    }

    fn item(&mut self, id: &str) -> Result<&mut Item, RpcError> {
        self.items.iter_mut().find(|item| item.id() == id).ok_or_else(|| not_found("that card"))
    }

    fn counts(&self, inbox: &Inbox) -> (usize, usize) {
        let open = || self.items.iter().filter(|item| item.inbox == inbox.id && item.is_open());
        (open().filter(|item| item.at() > inbox.seen_up_to).count(), open().count())
    }
}

/// Publishes a feed's counts and settings, as the daemon does after each change.
fn changed(world: &mut World, id: &str) -> Value {
    let Some(inbox) = world.feeds.inboxes.iter().find(|inbox| inbox.id == id) else { return Value::Null };
    let (unread, open) = world.feeds.counts(inbox);
    let machine = inbox.machine;
    let data = json!({"machine": machine, "inbox": id, "id": id, "title": inbox.title, "folder": inbox.folder, "notify": inbox.notify, "unread": unread, "open": open, "seen_up_to": inbox.seen_up_to});
    world.publish(machine, "inbox.changed", data.clone());
    data
}

pub(super) fn list(_: &Arc<Demo>, world: &mut World, _: &Value) -> Reply {
    let row = |(position, inbox): (usize, &Inbox)| {
        let (unread, open) = world.feeds.counts(inbox);
        json!({"id": inbox.id, "machine": inbox.machine, "title": inbox.title, "folder": inbox.folder, "position": position, "unread": unread, "open": open, "notify": inbox.notify, "tags": [], "folder_tags": []})
    };
    let inboxes: Vec<Value> = world.feeds.inboxes.iter().enumerate().map(row).collect();
    Ok(json!({"inboxes": inboxes, "folders": world.feeds.folders, "machines": [{"name": LOCAL, "state": "connected"}, {"name": BOX, "state": "connected"}]}))
}

pub(super) fn update(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "inbox");
    let inbox = world.feeds.inbox(id)?;
    if let Some(notify) = params["notify"].as_str() {
        inbox.notify = notify.to_owned();
    }
    Ok(changed(world, id))
}

pub(super) fn seen(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "inbox");
    world.feeds.inbox(id)?.seen_up_to = now_ms();
    Ok(changed(world, id))
}

pub(super) fn items(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "inbox");
    let seen_up_to = world.feeds.inbox(id)?.seen_up_to;
    let archived = params["archived"] == true;
    let mut rows: Vec<Value> = world.feeds.items.iter().filter(|item| item.inbox == id && item.is_open() != archived).map(|item| item.row.clone()).collect();
    for row in &mut rows {
        row["unread"] = json!(!archived && row["last_event_at"].as_i64() > Some(seen_up_to));
    }
    let order = if archived { "archived_at" } else { "last_event_at" };
    rows.sort_by_key(|row| std::cmp::Reverse(row[order].as_i64()));
    Ok(json!({"inbox": id, "items": rows, "next": null}))
}

pub(super) fn show(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let item = world.feeds.item(text(params, "item"))?;
    let mut shown = item.row.clone();
    shown["events"] = json!(item.updates);
    shown["inboxes"] = json!([item.inbox]);
    Ok(shown)
}

pub(super) fn archive(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let item = world.feeds.item(text(params, "item"))?;
    let archived = params["archived"] != false;
    item.row["archived_at"] = if archived { json!(now_ms()) } else { Value::Null };
    item.row["archived_reason"] = if archived { json!("manual") } else { Value::Null };
    let (id, inbox, machine) = (item.id().to_owned(), item.inbox.clone(), item.row["machine"].clone());
    let from = if machine == BOX { BOX } else { LOCAL };
    world.publish(from, "inbox.item", json!({"machine": machine, "item": id, "inboxes": [inbox]}));
    changed(world, &inbox);
    Ok(json!({"id": id, "machine": machine, "archived": archived}))
}

pub(super) fn image(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let item = world.feeds.item(text(params, "item"))?;
    if item.row["kind"] != "image" {
        return Err(not_found("an image of that card"));
    }
    Ok(json!({"id": item.id(), "media_type": "image/png", "base64": base64::engine::general_purpose::STANDARD.encode(PRICING)}))
}

pub(super) fn pull(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    Ok(world.feeds.item(text(params, "item"))?.pull.clone())
}

fn folder(world: &mut World, name: &str) -> String {
    let id = format!("{LOCAL}/fo-{}", world.next_id());
    world.feeds.folders.push(json!({"id": id, "machine": LOCAL, "name": name, "parent": null, "position": 0, "collapsed": false, "tags": []}));
    id
}

fn inbox(world: &mut World, machine: &'static str, title: &'static str, folder: Option<&str>, seen_ago: i64) -> String {
    let id = format!("{machine}/in-{}", world.next_id());
    world.feeds.inboxes.push(Inbox { id: id.clone(), machine, title, folder: folder.map(str::to_owned), notify: "urgent".into(), seen_up_to: now_ms() - seen_ago });
    id
}

struct Card<'a> {
    kind: &'a str,
    level: &'a str,
    title: &'a str,
    body: &'a str,
    ago: i64,
    data: Value,
}

impl Card<'_> {
    /// Puts the card in a feed and returns its item, for what only some cards have.
    fn post<'w>(self, world: &'w mut World, inbox: &str) -> &'w mut Item {
        let machine = if inbox.starts_with(BOX) { BOX } else { LOCAL };
        let (id, at) = (format!("{machine}/i-{}", world.next_id()), now_ms() - self.ago);
        let row = json!({
            "id": id, "machine": machine, "title": self.title, "url": "", "body": self.body, "level": self.level, "urgent": false, "kind": self.kind,
            "state": "", "data": self.data, "last_event_at": at, "archived_at": null, "archived_reason": null, "tags": [],
        });
        let mut item = Item { inbox: inbox.to_owned(), row, updates: Vec::new(), pull: json!({"reviewers": [], "checks": []}) };
        happened(&mut item, "Posted", at, "none");
        world.feeds.items.push(item);
        world.feeds.items.last_mut().expect("a card was just added")
    }
}

fn happened(item: &mut Item, summary: &str, at: i64, transition: &str) {
    item.updates.insert(0, json!({"kind": "updated", "summary": summary, "created_at": at, "attention": "activity", "transition": transition, "detail": {}}));
}

pub(super) fn seed(world: &mut World) {
    let pulls = inbox(world, LOCAL, "Pull requests", None, 3 * HOUR);
    let recipes = folder(world, "Recipes");
    let releases = inbox(world, LOCAL, "Releases", Some(&recipes), DAY);
    let numbers = inbox(world, LOCAL, "Numbers", Some(&recipes), 0);
    let site = inbox(world, BOX, "Website", None, 2 * HOUR);
    pull_requests(world, &pulls);
    release(world, &releases);
    chart(world, &numbers);
    website(world, &site);
}

fn pull_requests(world: &mut World, inbox: &str) {
    let data =
        json!({"repo": "acme/recipes", "num": 214, "author": "demo", "branch": "feat/import-from-url", "ci": "failing", "review": "approved", "additions": 148, "deletions": 23, "labels": ["import"]});
    let body = "Paste a link and the recipe comes in with its photo, its steps and the address it came from.\n\n- Reads the page's own recipe data first\n- Falls back to the text when there is none";
    let item = Card { kind: "pr", level: "info", title: "Import a recipe from a link", body, ago: 25 * MINUTE, data }.post(world, inbox);
    item.row["state"] = json!("open");
    item.row["url"] = json!("https://example.com/acme/recipes/pull/214");
    item.pull = json!({
        "reviewers": [{"login": "robin", "state": "approved"}, {"login": "sam", "state": "requested"}],
        "checks": [{"name": "e2e", "state": "failing", "url": "https://example.com/checks/3"}, {"name": "lint", "state": "passing", "url": ""}, {"name": "test", "state": "passing", "url": ""}],
    });
    happened(item, "Approved by robin", now_ms() - 25 * MINUTE, "none");

    let data = json!({"repo": "acme/recipes", "num": 209, "author": "robin", "labels": ["bug", "units"]});
    let item = Card { kind: "issue", level: "info", title: "Doubling a recipe shows 6 teaspoons", body: "It should say **2 tablespoons**. The same happens with cups and pints.", ago: 5 * HOUR, data }
        .post(world, inbox);
    item.row["state"] = json!("open");
    item.row["url"] = json!("https://example.com/acme/recipes/issues/209");

    let data = json!({"repo": "acme/website", "num": 88, "author": "demo", "branch": "feat/dark-mode", "ci": "passing", "review": "approved", "additions": 41, "deletions": 12, "labels": []});
    let item = Card { kind: "pr", level: "success", title: "Follow the system's dark setting", body: "", ago: DAY, data }.post(world, inbox);
    item.row["state"] = json!("merged");
    item.row["archived_at"] = json!(now_ms() - DAY);
    item.row["archived_reason"] = json!("merged");
    happened(item, "Merged", now_ms() - DAY, "entered-terminal");
}

fn release(world: &mut World, inbox: &str) {
    let data = json!({"version": "v2.14.0", "highlights": ["Import a recipe from a link", "Shopping lists merge the same ingredient", "Photos load four times faster"]});
    let body = "## Import\n\nPaste a link to a recipe and it lands in your book, photo included.\n\n## Shopping lists\n\nTwo recipes that need onions now add up to one line.\n\n## Photos\n\n| Page | Before | Now |\n| --- | --- | --- |\n| Recipe | 3.1 s | 0.7 s |\n| Search | 4.4 s | 1.1 s |";
    let item = Card { kind: "release", level: "success", title: "v2.14.0 is live", body, ago: 70 * MINUTE, data }.post(world, inbox);
    item.row["url"] = json!("https://example.com/acme/recipes/releases/v2.14.0");
}

fn chart(world: &mut World, inbox: &str) {
    let visits = [310, 295, 340, 420, 510, 640, 720, 690, 610, 655, 780, 905];
    let start = now_ms() / 1000 - 12 * 3600;
    let data = json!({
        "title": "Visits an hour", "fill": "area", "start": start, "step": 3600,
        "series": [{"name": "Today", "values": visits}, {"name": "Last week", "values": visits.map(|v| v * 4 / 5)}],
        "thresholds": [{"value": 850, "label": "Busy"}],
    });
    Card { kind: "chart", level: "info", title: "Visits passed 900 an hour", body: "The newsletter went out at noon. The import page takes most of it.", ago: 40 * MINUTE, data }.post(world, inbox);
}

fn website(world: &mut World, inbox: &str) {
    let item = Card {
        kind: "note",
        level: "error",
        title: "The nightly backup did not finish",
        body: "The disk is full: 212 of 214 GB. Old photo copies take 96 GB of it.\n\n```\n/srv/photos/old   96G\n/srv/backup       61G\n```",
        ago: 12 * MINUTE,
        data: json!({}),
    }
    .post(world, inbox);
    item.row["urgent"] = json!(true);
    let data =
        json!({"media_type": "image/png", "width": 720, "height": 440, "size": PRICING.len(), "digest": "demo-pricing", "alt": "The pricing page with its three plans. Family stands out in red."});
    Card { kind: "image", level: "info", title: "The new pricing page", body: "Ready for a look before it goes live.", ago: 4 * HOUR, data }.post(world, inbox);
}
