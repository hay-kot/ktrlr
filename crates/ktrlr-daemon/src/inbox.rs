//! `inbox.*`: workflow sheets read from `<config home>/inbox/*.yaml`, a poller that runs their GitHub search sources through `gh`,
//! and the items and seen marks in `inbox.db`. Every daemon runs its own inbox with its own `gh` login and never copies it to
//! another machine; the hub merges and routes them (`machines::route`).
//!
//! The sheets, their source statuses and the store sit in `State`, so one lock covers every read and write and a handler never
//! holds two. `gh` runs with the lock released.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ::inbox::sheet::{self, Github, Node, NodeKind, Sheet};
use ::inbox::{ARCHIVED_RETENTION_MS, Cursor, EVENTS_PER_ITEM, InboxError, InboxStore, Item, Observation, Outcome};
use ktrlr_ops::core::inbox::{DEFAULT_ITEM_LIMIT, InboxItemArchive, InboxItemArchiveIn, InboxItemArchiveOut, InboxItemEvent, InboxItemList, InboxItemListIn, InboxItemListOut, InboxItemRow, InboxItemShow, InboxItemShowIn, FolderRow, InboxItemShowOut, InboxList, InboxListIn, InboxListOut, InboxRefresh, InboxRefreshIn, InboxRefreshOut, InboxRow, InboxSeen, InboxSeenIn, InboxSeenOut, SheetRow, SourceRow};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use notify::{RecursiveMode, Watcher};
use serde_json::{Value, json};

use sessions::{ItemKind, LOCAL_MACHINE};

use crate::agent_sessions::session_error;
use crate::machines::capture_command_capped;
use crate::{Ctx, Inner, Router, State, lock};

pub(crate) const DIR: &str = "inbox";
const SHEET_EXTENSION: &str = "yaml";
/// Editors save in several steps; one reload after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);
const POLL_TIMEOUT: Duration = Duration::from_secs(20);
/// A page of a hundred pull requests with labels is a few hundred KiB; a larger answer is not a search result.
const MAX_ANSWER: usize = 4 << 20;
/// The poller looks again at least this often, so it notices a stop, and the sheet folder appearing, without a wake.
const LONGEST_NAP: Duration = Duration::from_secs(1);
const SHORTEST_NAP: Duration = Duration::from_millis(50);
/// How often the poller deletes expired archived items and surplus events.
const RETENTION_EVERY_MS: i64 = 5 * 60 * 1000;
/// Items a poll asks the source about when the search no longer returns them: more would make one oversized query, and the
/// rest wait for the next poll.
const MAX_ABSENCE_LOOKUPS: usize = 50;
/// The events `inbox_item.show` returns.
const SHOWN_EVENTS: usize = 100;

pub fn inbox_handlers(router: &mut Router) {
    router.bind::<InboxList>(|ctx: &mut Ctx, input| list(ctx.state, &input));
    router.bind::<InboxItemList>(|ctx: &mut Ctx, input| item_list(ctx.state, &input));
    router.bind::<InboxItemShow>(|ctx: &mut Ctx, input| item_show(ctx.state, &input));
    router.bind::<InboxItemArchive>(|ctx: &mut Ctx, input| archive(ctx.state, &input));
    router.bind::<InboxSeen>(|ctx: &mut Ctx, input| seen(ctx.state, &input));
    // Free: the wake takes no state lock, and the poller must not find the lock held when it runs.
    router.bind_free::<InboxRefresh>(|inner, _, input| refresh(inner, &input));
}

/// What the daemon keeps of the inbox beside the store.
pub(crate) struct InboxState {
    pub(crate) store: InboxStore,
    /// The last good version of each sheet, by id.
    sheets: BTreeMap<String, Sheet>,
    /// Why the newest text of a sheet file was refused.
    errors: BTreeMap<String, String>,
    /// What each file held when it was last read, so an event that changes nothing reloads nothing.
    read_text: BTreeMap<String, String>,
    /// By source address, `<sheet>/<node>`.
    sources: BTreeMap<String, SourceStatus>,
}

impl InboxState {
    pub(crate) fn new(store: InboxStore) -> Self {
        InboxState { store, sheets: BTreeMap::new(), errors: BTreeMap::new(), read_text: BTreeMap::new(), sources: BTreeMap::new() }
    }

    pub(crate) fn in_memory() -> Self {
        Self::new(InboxStore::open_in_memory().expect("an in-memory database opens"))
    }

    fn inbox_nodes(&self) -> impl Iterator<Item = (&Sheet, &Node, &sheet::InboxNode)> {
        self.sheets.values().flat_map(|sheet| {
            sheet.nodes.iter().filter_map(move |node| match &node.kind {
                NodeKind::Inbox(inbox) => Some((sheet, node, inbox)),
                NodeKind::Github(_) => None,
            })
        })
    }

    pub(crate) fn has_inbox(&self, address: &str) -> bool {
        self.inbox_nodes().any(|(sheet, node, _)| sheet.address(&node.id) == address)
    }

    /// Whether a sheet has an inbox node in the folder `<sheet>/<folder>`.
    pub(crate) fn has_folder(&self, address: &str) -> bool {
        self.inbox_nodes().any(|(sheet, _, inbox)| inbox.folder.as_deref().is_some_and(|folder| format!("{}/{folder}", sheet.id) == address))
    }
}

#[derive(Default)]
struct SourceStatus {
    /// The source's settings and wiring, so an edit that changes either polls at once.
    signature: String,
    last_poll_at: Option<i64>,
    started: Option<Instant>,
    error: Option<String>,
    force: bool,
}

/// What `Inner` holds for the inbox: the poller's wake and the sheet folder's watch.
#[derive(Default)]
pub(crate) struct Runtime {
    wake: Mutex<Option<Sender<()>>>,
    watch: Mutex<Option<Watch>>,
    /// One reload at a time: the watcher and the poller both reload, and two that read the same edit would apply it twice.
    reloading: Mutex<()>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn store_error(error: InboxError) -> RpcError {
    match error {
        InboxError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message).hint("inbox.list shows the inboxes"),
        InboxError::TooNew => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        InboxError::Db(cause) => {
            tracing::error!(error = %cause, "inbox store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

fn no_inbox(inbox: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no inbox {inbox:?}")).hint("inbox.list shows the inboxes")
}

fn counts_json(state: &State, inbox: &str) -> Option<Value> {
    match state.inbox.store.counts(inbox) {
        Ok(counts) => Some(json!({ "machine": LOCAL, "inbox": inbox, "unread": counts.unread, "open": counts.open })),
        Err(e) => {
            tracing::warn!(error = %e, inbox, "cannot count an inbox");
            None
        }
    }
}

/// Tells subscribers an inbox's items or mark changed, with the counts the sidebar shows. Published under the state lock, so an event
/// never reaches a client before the write it reports.
fn publish_changed(state: &mut State, inbox: &str) {
    if let Some(data) = counts_json(state, inbox) {
        state.hub.publish(Topic::Inbox, "inbox.changed", data);
    }
}

/// The `inbox` snapshot: the counts of every inbox of the sheets in force.
pub(crate) fn snapshot(state: &State) -> Vec<Value> {
    state.inbox.inbox_nodes().filter_map(|(sheet, node, _)| counts_json(state, &sheet.address(&node.id))).collect()
}

fn list(state: &mut State, _: &InboxListIn) -> Result<InboxListOut, RpcError> {
    let mut sheets: Vec<SheetRow> = state
        .inbox
        .sheets
        .values()
        .map(|sheet| SheetRow { id: sheet.id.clone(), machine: LOCAL.to_owned(), name: sheet.name.clone(), error: state.inbox.errors.get(&sheet.id).cloned() })
        .collect();
    // A file that never read has no sheet; it still shows with its error.
    sheets.extend(state.inbox.errors.iter().filter(|(id, _)| !state.inbox.sheets.contains_key(*id)).map(|(id, error)| SheetRow { id: id.clone(), machine: LOCAL.to_owned(), name: id.clone(), error: Some(error.clone()) }));
    sheets.sort_by(|a, b| a.id.cmp(&b.id));

    let mut inboxes = Vec::new();
    let mut folders: Vec<FolderRow> = Vec::new();
    let mut sources = Vec::new();
    for sheet in state.inbox.sheets.values() {
        for node in &sheet.nodes {
            let address = sheet.address(&node.id);
            match &node.kind {
                NodeKind::Inbox(inbox) => {
                    let counts = state.inbox.store.counts(&address).map_err(store_error)?;
                    let tags = state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Inbox, &address)).map_err(session_error)?;
                    let folder_tags = match &inbox.folder {
                        Some(folder) => {
                            let id = format!("{}/{folder}", sheet.id);
                            let tags = state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Folder, &id)).map_err(session_error)?;
                            if !folders.iter().any(|row| row.sheet == sheet.id && row.name == *folder) {
                                folders.push(FolderRow { id, machine: LOCAL.to_owned(), sheet: sheet.id.clone(), name: folder.clone(), tags: tags.clone() });
                            }
                            tags
                        }
                        None => Vec::new(),
                    };
                    inboxes.push(InboxRow { id: address, machine: LOCAL.to_owned(), sheet: sheet.id.clone(), node: node.id.clone(), title: inbox.title.clone(), folder: inbox.folder.clone(), unread: counts.unread, open: counts.open, tags, folder_tags });
                }
                NodeKind::Github(_) => {
                    let status = state.inbox.sources.get(&address);
                    sources.push(SourceRow { id: address, machine: LOCAL.to_owned(), sheet: sheet.id.clone(), node: node.id.clone(), kind: "github".to_owned(), last_poll_at: status.and_then(|s| s.last_poll_at), error: status.and_then(|s| s.error.clone()) });
                }
            }
        }
    }
    folders.sort_by(|a, b| (&a.sheet, &a.name).cmp(&(&b.sheet, &b.name)));
    Ok(InboxListOut { sheets, inboxes, folders, sources, machines: Vec::new() })
}

fn item_list(state: &mut State, input: &InboxItemListIn) -> Result<InboxItemListOut, RpcError> {
    if !state.inbox.has_inbox(&input.inbox) {
        return Err(no_inbox(&input.inbox));
    }
    let limit = input.limit.unwrap_or(DEFAULT_ITEM_LIMIT);
    let before = match input.before.as_deref() {
        None => None,
        Some(text) => Some(Cursor::parse(text).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("before {text:?} is not a cursor")).hint("pass the next of the previous answer"))?),
    };
    let mut rows = state.inbox.store.list(&input.inbox, input.archived, limit + 1, before.as_ref()).map_err(store_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let sort_key = |item: &Item| if input.archived { item.archived_at.unwrap_or_default() } else { item.last_event_at };
    let next = more.then(|| rows.last().map(|row| Cursor { at: sort_key(&row.item), id: row.item.id.clone() }.to_string())).flatten();
    let items = rows
        .into_iter()
        .map(|row| InboxItemRow { id: row.item.id, machine: LOCAL.to_owned(), title: row.item.title, url: row.item.url, kind: row.item.kind, state: row.item.state, last_event_at: row.item.last_event_at, unread: row.unread, archived_at: row.item.archived_at, archived_actor: row.item.archived_actor, archived_reason: row.item.archived_reason, payload: row.item.payload })
        .collect();
    Ok(InboxItemListOut { machine: LOCAL.to_owned(), inbox: input.inbox.clone(), items, next })
}

fn item_show(state: &mut State, input: &InboxItemShowIn) -> Result<InboxItemShowOut, RpcError> {
    let item = state.inbox.store.get(&input.item).map_err(store_error)?;
    let inboxes = state.inbox.store.inboxes_of(&item.id).map_err(store_error)?;
    let events = state.inbox.store.events(&item.id, SHOWN_EVENTS).map_err(store_error)?;
    let events = events.into_iter().map(|e| InboxItemEvent { kind: e.kind, transition: e.transition, attention: e.attention, summary: e.summary, detail: e.detail, created_at: e.created_at }).collect();
    Ok(InboxItemShowOut {
        id: item.id,
        machine: LOCAL.to_owned(),
        title: item.title,
        url: item.url,
        kind: item.kind,
        state: item.state,
        key_kind: item.key_kind,
        key_scope: item.key_scope,
        key_id: item.key_id,
        first_seen_at: item.first_seen_at,
        last_event_at: item.last_event_at,
        payload: item.payload,
        inboxes,
        archived_at: item.archived_at,
        archived_actor: item.archived_actor,
        archived_reason: item.archived_reason,
        events,
    })
}

fn archive(state: &mut State, input: &InboxItemArchiveIn) -> Result<InboxItemArchiveOut, RpcError> {
    let done = state.inbox.store.set_archived(&input.item, input.archived, now_ms()).map_err(store_error)?;
    if done.changed {
        announce_item(state, &done.item.id).map_err(store_error)?;
    }
    let item = done.item;
    Ok(InboxItemArchiveOut { id: item.id, machine: LOCAL.to_owned(), archived: item.archived_at.is_some(), archived_at: item.archived_at, archived_actor: item.archived_actor, archived_reason: item.archived_reason })
}

/// Tells subscribers an item changed and what the counts of its inboxes are now. Published under the state lock, like every
/// inbox event.
fn announce_item(state: &mut State, id: &str) -> Result<(), InboxError> {
    let inboxes = state.inbox.store.inboxes_of(id)?;
    state.hub.publish(Topic::Inbox, "inbox.item", json!({ "machine": LOCAL, "item": id, "inboxes": inboxes }));
    inboxes.iter().for_each(|inbox| publish_changed(state, inbox));
    Ok(())
}

fn seen(state: &mut State, input: &InboxSeenIn) -> Result<InboxSeenOut, RpcError> {
    if !state.inbox.has_inbox(&input.inbox) {
        return Err(no_inbox(&input.inbox));
    }
    let up_to = input.up_to.unwrap_or_else(now_ms);
    state.inbox.store.set_seen(&input.inbox, up_to).map_err(store_error)?;
    publish_changed(state, &input.inbox);
    let counts = state.inbox.store.counts(&input.inbox).map_err(store_error)?;
    Ok(InboxSeenOut { machine: LOCAL.to_owned(), inbox: input.inbox.clone(), seen_up_to: up_to, unread: counts.unread, open: counts.open })
}

fn refresh(inner: &Arc<Inner>, input: &InboxRefreshIn) -> Result<InboxRefreshOut, RpcError> {
    let mut state = inner.state();
    let inbox = &mut state.inbox;
    let wanted: Vec<String> = match (&input.sheet, &input.inbox) {
        (Some(id), _) => {
            let sheet = inbox.sheets.get(id).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no inbox sheet {id:?}")).hint("inbox.list shows the sheets"))?;
            sources_of(sheet, None)
        }
        (None, Some(address)) => {
            if !inbox.has_inbox(address) {
                return Err(no_inbox(address));
            }
            inbox.sheets.values().flat_map(|sheet| sources_of(sheet, Some(address))).collect()
        }
        (None, None) => inbox.sheets.values().flat_map(|sheet| sources_of(sheet, None)).collect(),
    };
    for address in &wanted {
        if let Some(status) = inbox.sources.get_mut(address) {
            status.force = true;
        }
    }
    drop(state);
    wake(inner);
    Ok(InboxRefreshOut { machine: LOCAL.to_owned(), sources: wanted })
}

/// The addresses of a sheet's polled sources: the github nodes wired to an inbox, narrowed to those feeding `inbox` when given.
fn sources_of(sheet: &Sheet, inbox: Option<&str>) -> Vec<String> {
    sheet
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, NodeKind::Github(_)))
        .filter(|node| {
            let fed = sheet.inboxes_of(&node.id);
            !fed.is_empty() && inbox.is_none_or(|address| fed.iter().any(|target| sheet.address(&target.id) == address))
        })
        .map(|node| sheet.address(&node.id))
        .collect()
}

// ---- sheet files -------------------------------------------------------------

fn dir(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(DIR)
}

/// Reads every sheet file again and applies what changed: a good file replaces its sheet, a bad one keeps the last good version and
/// gets an `.error` file, and a file that is gone takes its sheet away.
fn reload(inner: &Arc<Inner>) {
    let _one_at_a_time = lock(&inner.inbox.reloading);
    let folder = dir(inner);
    let mut present: Vec<(String, std::io::Result<String>)> = Vec::new();
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || path.extension().is_none_or(|ext| ext != SHEET_EXTENSION) || path.is_dir() {
            continue;
        }
        if let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) {
            present.push((stem, std::fs::read_to_string(&path)));
        }
    }
    present.sort_by(|a, b| a.0.cmp(&b.0));

    for (stem, text) in &present {
        let text = match text {
            Ok(text) => text.clone(),
            Err(e) => {
                refuse(inner, stem, &format!("cannot read {}: {e}", folder.join(format!("{stem}.{SHEET_EXTENSION}")).display()), None);
                continue;
            }
        };
        if inner.state().inbox.read_text.get(stem) == Some(&text) {
            continue;
        }
        match sheet::parse(stem, &text) {
            Ok(sheet) => accept(inner, &folder, sheet, text),
            Err(error) => refuse(inner, stem, &format!("inbox/{stem}.{SHEET_EXTENSION}: {error}"), Some(text)),
        }
    }

    let gone: Vec<String> = {
        let state = inner.state();
        let known = state.inbox.read_text.keys().chain(state.inbox.sheets.keys()).chain(state.inbox.errors.keys());
        let mut gone: Vec<String> = known.filter(|id| !present.iter().any(|(stem, _)| stem == *id)).cloned().collect();
        gone.sort();
        gone.dedup();
        gone
    };
    for stem in gone {
        remove(inner, &folder, &stem);
    }
}

fn error_file(folder: &Path, stem: &str) -> PathBuf {
    folder.join(format!("{stem}.error"))
}

fn accept(inner: &Arc<Inner>, folder: &Path, sheet: Sheet, text: String) {
    let _ = std::fs::remove_file(error_file(folder, &sheet.id));
    let id = sheet.id.clone();
    let live: Vec<String> = sheet.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Github(_))).map(|node| sheet.address(&node.id)).collect();
    {
        let mut state = inner.state();
        state.inbox.errors.remove(&id);
        state.inbox.read_text.insert(id.clone(), text);
        state.inbox.sheets.insert(id.clone(), sheet);
        sync_sources(&mut state.inbox);
        match state.inbox.store.retain_sources(&id, &live) {
            Ok(lost) => lost.iter().for_each(|inbox| publish_changed(&mut state, inbox)),
            Err(e) => tracing::warn!(error = %e, sheet = %id, "cannot drop the items of sources that left a sheet"),
        }
        state.hub.publish(Topic::Inbox, "inbox.sheet", json!({ "machine": LOCAL, "sheet": id, "error": null }));
    }
    wake(inner);
}

/// A sheet file that does not read: the last good version stays in force, and the reason goes beside the file and to subscribers.
fn refuse(inner: &Arc<Inner>, stem: &str, error: &str, text: Option<String>) {
    tracing::warn!(sheet = stem, %error, "inbox sheet not applied");
    if let Err(e) = std::fs::write(error_file(&dir(inner), stem), format!("{error}\n")) {
        tracing::warn!(error = %e, sheet = stem, "cannot write the sheet's error file");
    }
    let mut state = inner.state();
    state.inbox.errors.insert(stem.to_owned(), error.to_owned());
    if let Some(text) = text {
        state.inbox.read_text.insert(stem.to_owned(), text);
    }
    state.hub.publish(Topic::Config, "config.invalid", json!({ "file": format!("{DIR}/{stem}.{SHEET_EXTENSION}"), "error": error }));
    state.hub.publish(Topic::Inbox, "inbox.sheet", json!({ "machine": LOCAL, "sheet": stem, "error": error }));
}

fn remove(inner: &Arc<Inner>, folder: &Path, stem: &str) {
    let _ = std::fs::remove_file(error_file(folder, stem));
    let mut state = inner.state();
    state.inbox.sheets.remove(stem);
    state.inbox.errors.remove(stem);
    state.inbox.read_text.remove(stem);
    sync_sources(&mut state.inbox);
    match state.inbox.store.retain_sources(stem, &[]) {
        Ok(lost) => lost.iter().for_each(|inbox| publish_changed(&mut state, inbox)),
        Err(e) => tracing::warn!(error = %e, sheet = stem, "cannot drop the items of a removed sheet"),
    }
    state.hub.publish(Topic::Inbox, "inbox.sheet", json!({ "machine": LOCAL, "sheet": stem, "error": null }));
}

enum Signal {
    Change,
    /// The watch is live: read the folder again, because a change before this point produced no event.
    WatchLive,
    Stop,
}

/// Keeps the sheet folder's watch and its reload thread alive. Dropping it stops both.
struct Watch {
    signals: Sender<Signal>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

fn start_watch(inner: &Arc<Inner>) -> Option<Watch> {
    let folder = dir(inner);
    let (tx, rx) = channel::<Signal>();
    let events = tx.clone();
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("inbox-watch".into()).spawn(move || {
        let _watcher = watch_folder(&folder, events);
        while let Ok(signal) = rx.recv() {
            if matches!(signal, Signal::Stop) {
                return;
            }
            while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                if matches!(next, Signal::Stop) {
                    return;
                }
            }
            let Some(inner) = reach.upgrade() else { return };
            reload(&inner);
        }
    });
    match spawned {
        Ok(_) => Some(Watch { signals: tx }),
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the inbox sheet watcher");
            None
        }
    }
}

/// Only `.yaml` files count: the reload writes `.error` files into the same folder, and reacting to them would loop.
fn watch_folder(folder: &Path, signals: Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let live = signals.clone();
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|path| path.extension().is_some_and(|ext| ext == SHEET_EXTENSION))
        {
            let _ = signals.send(Signal::Change);
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, "cannot start the inbox sheet watcher");
            return None;
        }
    };
    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
        tracing::warn!(error = %e, folder = %folder.display(), "cannot watch the inbox sheets");
        return None;
    }
    let _ = live.send(Signal::WatchLive);
    Some(watcher)
}

// ---- poller ------------------------------------------------------------------

struct Job {
    address: String,
    github: Github,
    inboxes: Vec<String>,
    signature: String,
}

/// Brings the source statuses in line with the sheets: a source that is new or whose settings or wiring changed polls at once, and
/// one that left is forgotten. Returns the polled sources, each with the inboxes it feeds.
fn sync_sources(inbox: &mut InboxState) -> Vec<Job> {
    let mut jobs = Vec::new();
    for sheet in inbox.sheets.values() {
        for node in &sheet.nodes {
            let NodeKind::Github(github) = &node.kind else { continue };
            let inboxes: Vec<String> = sheet.inboxes_of(&node.id).iter().map(|target| sheet.address(&target.id)).collect();
            if inboxes.is_empty() {
                continue;
            }
            let address = sheet.address(&node.id);
            let signature = format!("{github:?}{inboxes:?}");
            let status = inbox.sources.entry(address.clone()).or_default();
            if status.signature != signature {
                status.signature.clone_from(&signature);
                status.force = true;
            }
            jobs.push(Job { address, github: github.clone(), inboxes, signature });
        }
    }
    inbox.sources.retain(|address, _| jobs.iter().any(|job| job.address == *address));
    jobs
}

/// The sources whose turn has come, marked as started, and how long until the next one is due.
fn due(state: &mut State) -> (Vec<Job>, Duration) {
    let now = Instant::now();
    let mut wait = LONGEST_NAP;
    let mut due = Vec::new();
    for job in sync_sources(&mut state.inbox) {
        let status = state.inbox.sources.get_mut(&job.address).expect("sync_sources made the status");
        let ready = status.force || status.started.is_none_or(|started| now.duration_since(started) >= job.github.interval);
        if ready {
            status.force = false;
            status.started = Some(now);
            wait = wait.min(job.github.interval);
            due.push(job);
        } else if let Some(started) = status.started {
            wait = wait.min(job.github.interval.saturating_sub(now.duration_since(started)));
        }
    }
    (due, wait)
}

/// Starts the poller. It ends with the daemon.
pub(crate) fn start(inner: &Arc<Inner>) {
    // The sheets are in force before the first call, so a client that connects at once lists them.
    follow_folder(inner);

    let (tx, rx) = channel();
    *lock(&inner.inbox.wake) = Some(tx);
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("inbox-poll".into()).spawn(move || {
        let mut next_retention = i64::MIN;
        loop {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            follow_folder(&inner);
            expire(&inner, &mut next_retention);
            let (jobs, wait) = due(&mut inner.state());
            for job in &jobs {
                if inner.stopping.load(Ordering::SeqCst) {
                    return;
                }
                poll(&inner, job);
            }
            drop(inner);
            if !wait_for_wake(&rx, wait.clamp(SHORTEST_NAP, LONGEST_NAP)) {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the inbox poller");
    }
}

/// Watches the sheet folder while it exists. A machine that never made one watches nothing: every watch is a file-system event
/// stream, and most daemons have no sheets. The folder is looked for on each turn of the poller instead, and a folder that goes
/// takes its sheets with it.
fn follow_folder(inner: &Arc<Inner>) {
    let exists = dir(inner).is_dir();
    let mut watch = lock(&inner.inbox.watch);
    match (exists, watch.is_some()) {
        (true, false) => {
            reload(inner);
            *watch = start_watch(inner);
        }
        (false, true) => {
            *watch = None;
            reload(inner);
        }
        _ => {}
    }
}

/// Waits for a wake or `wait`. False when the daemon is gone.
fn wait_for_wake(rx: &Receiver<()>, wait: Duration) -> bool {
    match rx.recv_timeout(wait) {
        Ok(()) => {
            while rx.try_recv().is_ok() {}
            true
        }
        Err(RecvTimeoutError::Timeout) => true,
        Err(RecvTimeoutError::Disconnected) => false,
    }
}

/// Makes the poller look now: a sheet changed, or a refresh named a source.
pub(crate) fn wake(inner: &Inner) {
    if let Some(tx) = lock(&inner.inbox.wake).as_ref() {
        let _ = tx.send(());
    }
}

/// Deletes expired archived items and surplus events, once per `RETENTION_EVERY_MS` of the daemon's clock.
fn expire(inner: &Arc<Inner>, next: &mut i64) {
    let now = (inner.options.clock)().timestamp().as_millisecond();
    if now < *next {
        return;
    }
    *next = now.saturating_add(RETENTION_EVERY_MS);
    match inner.state().inbox.store.prune(now, ARCHIVED_RETENTION_MS, EVENTS_PER_ITEM) {
        Ok(pruned) if pruned.items + pruned.events > 0 => tracing::info!(items = pruned.items, events = pruned.events, "inbox retention removed old rows"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "inbox retention failed"),
    }
}

fn poll(inner: &Arc<Inner>, job: &Job) {
    let answer = fetch(&inner.options.gh_program, &job.github);
    let verdicts = match &answer {
        Ok(observations) => confirm_absences(inner, job, observations),
        Err(_) => HashMap::new(),
    };
    let mut state = inner.state();
    // A sheet reloaded while `gh` ran: its answer is for settings that are gone, and the reload already queued a new poll.
    if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
        return;
    }
    let now = now_ms();
    let outcome = answer.and_then(|observations| apply(&mut state, job, &observations, &verdicts, now));
    if let Err(error) = &outcome {
        tracing::warn!(source = %job.address, %error, "inbox poll failed");
    }
    if let Some(status) = state.inbox.sources.get_mut(&job.address) {
        status.last_poll_at = Some(now);
        status.error = outcome.err();
    }
}

/// The state at the source of the items this source held and the search no longer returns, by item id: `Some` for one the source
/// answered for, `None` for one it could not find. An item the lookup did not cover has no entry. The lookup is one `gh` call for at
/// most `MAX_ABSENCE_LOOKUPS` items, and a failed call is no answer for any of them.
fn confirm_absences(inner: &Arc<Inner>, job: &Job, observations: &[Observation]) -> HashMap<String, Option<String>> {
    let present: Vec<String> = observations.iter().map(|o| o.key_id.clone()).collect();
    let candidates: Vec<(String, String)> = {
        let state = inner.state();
        if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
            return HashMap::new();
        }
        match state.inbox.store.absent_members(&job.address, &[]) {
            Ok(items) => items.into_iter().filter(|item| item.archived_at.is_none() && !present.contains(&item.key_id)).map(|item| (item.id, item.key_id)).collect(),
            Err(error) => {
                tracing::warn!(source = %job.address, %error, "cannot read the items a poll did not return");
                return HashMap::new();
            }
        }
    };
    let refs: Vec<(&str, (&str, &str, u64))> = candidates.iter().filter_map(|(id, key)| ::inbox::github::parse_key(key).map(|parts| (id.as_str(), parts))).take(MAX_ABSENCE_LOOKUPS).collect();
    if refs.is_empty() {
        return HashMap::new();
    }
    let parts: Vec<(&str, &str, u64)> = refs.iter().map(|(_, parts)| *parts).collect();
    let mut command = Command::new(&inner.options.gh_program);
    command.args(::inbox::github::lookup_args(&parts, job.github.account.as_deref())).env("GH_PROMPT_DISABLED", "1");
    let states = capture_command_capped(command, None, POLL_TIMEOUT, MAX_ANSWER)
        .map_err(|e| format!("gh did not run: {e}"))
        .and_then(|answer| if answer.code == 0 { Ok(String::from_utf8_lossy(&answer.stdout).into_owned()) } else { Err(format!("gh exited with code {}", answer.code)) })
        .and_then(|text| ::inbox::github::parse_lookup(&text, parts.len()));
    match states {
        Ok(states) => refs.iter().zip(states).map(|((id, _), state)| ((*id).to_owned(), state)).collect(),
        Err(error) => {
            tracing::warn!(source = %job.address, %error, "inbox absence lookup failed");
            HashMap::new()
        }
    }
}

fn fetch(gh: &Path, github: &Github) -> Result<Vec<Observation>, String> {
    let mut command = Command::new(gh);
    command.args(::inbox::github::search_args(&github.query, github.limit, github.account.as_deref())).env("GH_PROMPT_DISABLED", "1");
    let answer = capture_command_capped(command, None, POLL_TIMEOUT, MAX_ANSWER).map_err(|e| format!("gh did not run: {e}"))?;
    if answer.code != 0 {
        let stderr = String::from_utf8_lossy(&answer.stderr);
        let reason = stderr.trim().lines().next().unwrap_or_default();
        return Err(if reason.is_empty() { format!("gh exited with code {}", answer.code) } else { format!("gh: {reason}") });
    }
    ::inbox::github::parse_search(&String::from_utf8_lossy(&answer.stdout), github.account.as_deref().unwrap_or(::inbox::github::DEFAULT_HOST))
}

/// Writes one poll's snapshot: the items, then the source's memberships replaced by the snapshot. A snapshot that fails halfway
/// leaves the memberships as they were, because they are written last.
///
/// An item the search no longer returns keeps its membership while it is archived (it shows in the archived list), and while the
/// source has not said what became of it. `verdicts` is that answer: its state goes through the classifier like any observation, so a
/// merged item archives; an item still open, or one the source cannot find, leaves the inbox.
fn apply(state: &mut State, job: &Job, observations: &[Observation], verdicts: &HashMap<String, Option<String>>, now: i64) -> Result<(), String> {
    let store_failed = |e: InboxError| e.to_string();
    let mut ids: Vec<String> = Vec::new();
    let mut changed: Vec<String> = Vec::new();
    for observation in observations {
        let (id, outcome) = state.inbox.store.upsert(observation, now).map_err(store_failed)?;
        if ids.contains(&id) {
            continue;
        }
        if outcome != Outcome::Unchanged {
            changed.push(id.clone());
        }
        ids.push(id);
    }
    let mut keep: Vec<String> = Vec::new();
    for item in state.inbox.store.absent_members(&job.address, &ids).map_err(store_failed)? {
        let verdict = verdicts.get(&item.id);
        if let Some(Some(source_state)) = verdict
            && state.inbox.store.confirm_state(&item.id, source_state, now).map_err(store_failed)? != Outcome::Unchanged
        {
            changed.push(item.id.clone());
        }
        let archived = state.inbox.store.get(&item.id).map_err(store_failed)?.archived_at.is_some();
        // No verdict: the lookup failed or did not reach this item, so it stays until a later poll can ask.
        if archived || verdict.is_none() {
            keep.push(item.id);
        }
    }
    let mut touched = state.inbox.store.replace_source(&job.address, &job.inboxes, &ids, &keep).map_err(store_failed)?;
    for id in &changed {
        let inboxes = state.inbox.store.inboxes_of(id).map_err(store_failed)?;
        for inbox in &inboxes {
            if !touched.contains(inbox) {
                touched.push(inbox.clone());
            }
        }
        state.hub.publish(Topic::Inbox, "inbox.item", json!({ "machine": LOCAL, "item": id, "inboxes": inboxes }));
    }
    touched.iter().for_each(|inbox| publish_changed(state, inbox));
    Ok(())
}
