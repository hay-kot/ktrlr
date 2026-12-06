//! `inbox.*`: workflow sheets read from `<config home>/inbox/*.yaml`, a poller that runs their GitHub search sources through `gh`,
//! and the items and seen marks in `inbox.db`. Every daemon runs its own inbox with its own `gh` login and never copies it to
//! another machine; the hub merges and routes them (`machines::route`).
//!
//! The sheets, their source statuses and the store sit in `State`, so one lock covers every read and write and a handler never
//! holds two. `gh` runs with the lock released.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ::inbox::github_client::{ItemRef, SearchKey};
use ::inbox::graph;
use ::inbox::route::{self, NodeReport};
use ::inbox::sheet::{self, Exec, Node, NodeKind, Sheet, Source};
use ::inbox::{ARCHIVED_RETENTION_MS, Cursor, EVENTS_PER_ITEM, InboxError, InboxStore, Item, Observation, Outcome};
use flows::{Kv, KvBackend, KvWrite, OverlayKv, ScriptRuntime};
use ktrlr_ops::core::inbox::{DEFAULT_ITEM_LIMIT, InboxPreview, InboxPreviewIn, InboxPreviewOut, InboxSheetGet, InboxSheetGetIn, InboxSheetGetOut, NodePorts, NodeTypeRow, SheetGraph, InboxSheetPut, InboxSheetPutIn, InboxSheetPutOut, PreviewNode, PreviewPort, InboxItemArchive, InboxItemArchiveIn, InboxItemArchiveOut, InboxItemEvent, InboxItemList, InboxItemListIn, InboxItemListOut, InboxItemRow, InboxItemShow, InboxItemShowIn, FolderRow, InboxItemShowOut, InboxList, InboxListIn, InboxListOut, InboxRefresh, InboxRefreshIn, InboxRefreshOut, InboxRow, InboxSeen, InboxSeenIn, InboxSeenOut, SheetRow, SourceRow};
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
/// The poller looks again at least this often, so it notices a stop, and the sheet folder appearing, without a wake.
const LONGEST_NAP: Duration = Duration::from_secs(1);
const SHORTEST_NAP: Duration = Duration::from_millis(50);
/// How often the poller deletes expired archived items and surplus events.
const RETENTION_EVERY_MS: i64 = 5 * 60 * 1000;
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
    // Free: a preview polls `gh` and runs scripts, and `inbox_sheet.put` reloads the sheets, which takes the lock itself.
    router.bind_free::<InboxSheetGet>(|inner, _, input| sheet_get(inner, &input));
    router.bind_free::<InboxSheetPut>(|inner, _, input| sheet_put(inner, &input));
    router.bind_free::<InboxPreview>(|inner, _, input| preview(inner, &input));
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
    /// By script node address, `<sheet>/<node>`: what its last calls did.
    scripts: BTreeMap<String, ScriptStatus>,
    /// How many times each sheet was loaded, so the poller knows when to compile its scripts again.
    generations: BTreeMap<String, u64>,
    /// What each source returned in its last poll, by source address, for `inbox.preview`. The settings it was polled with come first.
    snapshots: BTreeMap<String, (String, Vec<Value>)>,
}

impl InboxState {
    pub(crate) fn new(store: InboxStore) -> Self {
        InboxState { store, sheets: BTreeMap::new(), errors: BTreeMap::new(), read_text: BTreeMap::new(), sources: BTreeMap::new(), scripts: BTreeMap::new(), generations: BTreeMap::new(), snapshots: BTreeMap::new() }
    }

    pub(crate) fn in_memory() -> Self {
        Self::new(InboxStore::open_in_memory().expect("an in-memory database opens"))
    }

    fn inbox_nodes(&self) -> impl Iterator<Item = (&Sheet, &Node, &sheet::InboxNode)> {
        self.sheets.values().flat_map(|sheet| {
            sheet.nodes.iter().filter_map(move |node| match &node.kind {
                NodeKind::Inbox(inbox) => Some((sheet, node, inbox)),
                NodeKind::Source(_) | NodeKind::Script(_) => None,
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

/// A script node's last run: when a message last reached it, and the last error of a call (cleared by a run without one).
#[derive(Default)]
struct ScriptStatus {
    last_run_at: Option<i64>,
    error: Option<String>,
}

#[derive(Default)]
struct SourceStatus {
    /// The source's settings and wiring, so an edit that changes either polls at once.
    signature: String,
    last_poll_at: Option<i64>,
    started: Option<Instant>,
    error: Option<String>,
    force: bool,
    /// Set with `force` by `inbox.refresh`: the poll asks the source again even when another source just did.
    refresh: bool,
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
                NodeKind::Script(_) => {
                    let status = state.inbox.scripts.get(&address);
                    sources.push(SourceRow { id: address, machine: LOCAL.to_owned(), sheet: sheet.id.clone(), node: node.id.clone(), kind: "script".to_owned(), last_poll_at: status.and_then(|s| s.last_run_at), error: status.and_then(|s| s.error.clone()) });
                }
                NodeKind::Source(source) => {
                    let status = state.inbox.sources.get(&address);
                    sources.push(SourceRow { id: address, machine: LOCAL.to_owned(), sheet: sheet.id.clone(), node: node.id.clone(), kind: source.type_name().to_owned(), last_poll_at: status.and_then(|s| s.last_poll_at), error: status.and_then(|s| s.error.clone()) });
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
            status.refresh = true;
        }
    }
    drop(state);
    wake(inner);
    Ok(InboxRefreshOut { machine: LOCAL.to_owned(), sources: wanted })
}

/// The addresses of a sheet's polled sources: the source nodes wired to an inbox, narrowed to those feeding `inbox` when given.
fn sources_of(sheet: &Sheet, inbox: Option<&str>) -> Vec<String> {
    sheet
        .nodes
        .iter()
        .filter(|node| matches!(node.kind, NodeKind::Source(_)))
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
        match check_sheet(stem, &text) {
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

/// A sheet text in full: it parses, its wires make a graph, and every script compiles. The poller compiles the scripts again for its
/// own thread; this makes sure a bad one never gets that far.
fn check_sheet(id: &str, text: &str) -> Result<Sheet, String> {
    let sheet = sheet::parse(id, text)?;
    route::compile(&sheet)?;
    Ok(sheet)
}

fn error_file(folder: &Path, stem: &str) -> PathBuf {
    folder.join(format!("{stem}.error"))
}

fn accept(inner: &Arc<Inner>, folder: &Path, sheet: Sheet, text: String) {
    let _ = std::fs::remove_file(error_file(folder, &sheet.id));
    let id = sheet.id.clone();
    let live: Vec<String> = sheet.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Source(_))).map(|node| sheet.address(&node.id)).collect();
    let scripts: Vec<String> = sheet.scripts().map(|(node, _)| node.id.clone()).collect();
    {
        let mut state = inner.state();
        *state.inbox.generations.entry(id.clone()).or_default() += 1;
        state.inbox.scripts.retain(|address, _| !address.starts_with(&format!("{id}/")) || scripts.iter().any(|node| *address == format!("{id}/{node}")));
        if let Err(e) = state.inbox.store.kv_retain_nodes(&id, &scripts) {
            tracing::warn!(error = %e, sheet = %id, "cannot drop the kv rows of script nodes that left a sheet");
        }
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
    state.inbox.generations.remove(stem);
    state.inbox.scripts.retain(|address, _| !address.starts_with(&format!("{stem}/")));
    if let Err(e) = state.inbox.store.kv_retain_nodes(stem, &[]) {
        tracing::warn!(error = %e, sheet = stem, "cannot drop the kv rows of a removed sheet");
    }
    sync_sources(&mut state.inbox);
    match state.inbox.store.retain_sources(stem, &[]) {
        Ok(lost) => lost.iter().for_each(|inbox| publish_changed(&mut state, inbox)),
        Err(e) => tracing::warn!(error = %e, sheet = stem, "cannot drop the items of a removed sheet"),
    }
    state.hub.publish(Topic::Inbox, "inbox.sheet", json!({ "machine": LOCAL, "sheet": stem, "error": null }));
}

// ---- sheet ops ---------------------------------------------------------------

fn sheet_file(inner: &Inner, id: &str) -> PathBuf {
    dir(inner).join(format!("{id}.{SHEET_EXTENSION}"))
}

/// The sheet name of an op's `sheet` input. The hub strips the machine part; one that is still there means the machine is this one.
fn sheet_name(input: &str) -> &str {
    input.strip_prefix(&format!("{LOCAL}/")).unwrap_or(input)
}

fn invalid_sheet(error: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, error).hint("inbox_sheet.get shows a sheet's file; the docs list the node types")
}

fn no_sheet(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no inbox sheet {id:?}")).hint("inbox.list shows the sheets")
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|e| {
        tracing::error!(error = %e, "inbox graph does not fit its op shape");
        RpcError::new(ErrorKind::Internal, "internal error")
    })
}

fn sheet_get(inner: &Arc<Inner>, input: &InboxSheetGetIn) -> Result<InboxSheetGetOut, RpcError> {
    let id = sheet_name(&input.sheet);
    if !sheet::valid_id(id) {
        return Err(no_sheet(id));
    }
    let text = std::fs::read_to_string(sheet_file(inner, id)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            no_sheet(id)
        } else {
            RpcError::new(ErrorKind::Unavailable, format!("cannot read the sheet file: {e}"))
        }
    })?;
    let mut error = inner.state().inbox.errors.get(id).cloned();
    let (graph, ports) = match graph::from_text(id, &text) {
        Ok(graph) => {
            let ports = sheet::parse(id, &text).map(|sheet| graph::ports(&sheet)).unwrap_or_default();
            (Some(from_json::<SheetGraph>(graph)?), from_json::<BTreeMap<String, NodePorts>>(ports)?)
        }
        Err(parse_error) => {
            error.get_or_insert(parse_error);
            (None, BTreeMap::new())
        }
    };
    Ok(InboxSheetGetOut { id: id.to_owned(), machine: LOCAL.to_owned(), text, error, graph, ports, types: from_json::<Vec<NodeTypeRow>>(graph::node_types())? })
}

fn sheet_put(inner: &Arc<Inner>, input: &InboxSheetPutIn) -> Result<InboxSheetPutOut, RpcError> {
    let id = sheet_name(&input.sheet);
    let text = match (&input.text, &input.graph) {
        (Some(text), None) => text.clone(),
        (None, Some(graph)) => graph::to_text(&serde_json::to_value(graph).map_err(|e| invalid_sheet(e.to_string()))?).map_err(invalid_sheet)?,
        _ => return Err(invalid_sheet("give text or graph, not both")),
    };
    check_sheet(id, &text).map_err(invalid_sheet)?;
    let folder = dir(inner);
    std::fs::create_dir_all(&folder).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot make the sheet folder: {e}")))?;
    let path = sheet_file(inner, id);
    let previous = std::fs::read_to_string(&path).ok();
    let created = previous.is_none() && !path.exists();
    let comments_dropped = input.graph.is_some() && previous.as_deref().is_some_and(graph::has_comments);
    // The temporary name starts with a dot and ends in `.tmp`: the reload skips it and the watcher only reacts to `.yaml`.
    let temporary = folder.join(format!(".{id}.{SHEET_EXTENSION}.tmp"));
    std::fs::write(&temporary, &text).and_then(|()| std::fs::rename(&temporary, &path)).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        RpcError::new(ErrorKind::Unavailable, format!("cannot write the sheet file: {e}"))
    })?;
    reload(inner);
    Ok(InboxSheetPutOut { id: id.to_owned(), machine: LOCAL.to_owned(), created, comments_dropped })
}

fn preview(inner: &Arc<Inner>, input: &InboxPreviewIn) -> Result<InboxPreviewOut, RpcError> {
    let id = sheet_name(&input.sheet);
    let sheet = match &input.text {
        Some(text) => check_sheet(id, text).map_err(invalid_sheet)?,
        None => inner.state().inbox.sheets.get(id).cloned().ok_or_else(|| no_sheet(id))?,
    };
    if let Some(unknown) = input.input.iter().flat_map(|input| input.keys()).find(|node| !matches!(sheet.node(node).map(|node| &node.kind), Some(NodeKind::Source(_)))) {
        return Err(invalid_sheet(format!("input names {unknown:?}, which is not a source node of the sheet")));
    }
    let runtime = route::compile(&sheet).map_err(invalid_sheet)?;

    let mut sources: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut source_errors: BTreeMap<String, String> = BTreeMap::new();
    for node in &sheet.nodes {
        let NodeKind::Source(source) = &node.kind else { continue };
        let given = input.input.as_ref().and_then(|input| input.get(&node.id));
        let messages = match given {
            Some(messages) => messages.as_array().cloned().unwrap_or_default(),
            None => {
                let settings = format!("{source:?}");
                let cached = inner.state().inbox.snapshots.get(&sheet.address(&node.id)).filter(|(polled_with, _)| *polled_with == settings).map(|(_, messages)| messages.clone());
                match cached {
                    Some(messages) => messages,
                    // Nothing polled yet, or the unsaved text changed the source: ask once and keep the answer to this call.
                    None => match fetch(inner, source, source.interval(), Instant::now()) {
                        Ok(messages) => messages,
                        Err(error) => {
                            source_errors.insert(node.id.clone(), error);
                            Vec::new()
                        }
                    },
                }
            }
        };
        sources.insert(node.id.clone(), messages);
    }

    let (overlay, kv) = OverlayKv::over(Rc::new(RefCell::new(StoreKv { inner: inner.clone(), sheet: sheet.id.clone() })));
    let run = route::run(&sheet, &runtime, &sources, &kv, &mut |writes| overlay.borrow_mut().apply(writes));

    let nodes = sheet
        .topological_order()
        .into_iter()
        .map(|node| {
            let report = run.reports.get(&node.id).cloned().unwrap_or_default();
            let (kind, items) = match &node.kind {
                NodeKind::Source(source) => (source.type_name(), Vec::new()),
                NodeKind::Script(_) => ("script", Vec::new()),
                NodeKind::Inbox(_) => {
                    let mut ids: Vec<String> = run.landed.get(&node.id).into_iter().flatten().filter_map(|message| message["id"].as_str().map(str::to_owned)).collect();
                    ids.dedup();
                    ("inbox", ids)
                }
            };
            PreviewNode {
                id: node.id.clone(),
                kind: kind.to_owned(),
                received: report.received,
                emitted: report.emitted.into_iter().map(|port| PreviewPort { count: port.count, sample: port.sample }).collect(),
                dropped: report.dropped,
                logs: report.logs,
                error: report.error.or_else(|| source_errors.get(&node.id).cloned()),
                items,
            }
        })
        .collect();
    Ok(InboxPreviewOut { machine: LOCAL.to_owned(), sheet: sheet.id, nodes })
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
    source: Source,
    /// The sheet as it was when the job was made, with its graph.
    sheet: Sheet,
    node: String,
    generation: u64,
    inboxes: Vec<String>,
    signature: String,
    /// `inbox.refresh` asked for it: no earlier answer counts.
    refresh: bool,
}

/// Brings the source statuses in line with the sheets: a source that is new or whose settings or wiring changed polls at once, and
/// one that left is forgotten. Returns the polled sources, each with the inboxes it feeds.
fn sync_sources(inbox: &mut InboxState) -> Vec<Job> {
    let mut jobs = Vec::new();
    for sheet in inbox.sheets.values() {
        for node in &sheet.nodes {
            let NodeKind::Source(source) = &node.kind else { continue };
            let inboxes: Vec<String> = sheet.inboxes_of(&node.id).iter().map(|target| sheet.address(&target.id)).collect();
            if inboxes.is_empty() {
                continue;
            }
            let address = sheet.address(&node.id);
            let scripts: Vec<_> = sheet.scripts().map(|(node, script)| (&node.id, script)).collect();
            let signature = format!("{source:?}{inboxes:?}{scripts:?}{:?}", sheet.wires);
            let status = inbox.sources.entry(address.clone()).or_default();
            if status.signature != signature {
                status.signature.clone_from(&signature);
                status.force = true;
            }
            let generation = inbox.generations.get(&sheet.id).copied().unwrap_or_default();
            jobs.push(Job { address, source: source.clone(), sheet: sheet.clone(), node: node.id.clone(), generation, inboxes, signature, refresh: false });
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
    for mut job in sync_sources(&mut state.inbox) {
        let status = state.inbox.sources.get_mut(&job.address).expect("sync_sources made the status");
        let ready = status.force || status.started.is_none_or(|started| now.duration_since(started) >= job.source.interval());
        if ready {
            job.refresh = std::mem::take(&mut status.refresh);
            status.force = false;
            status.started = Some(now);
            wait = wait.min(job.source.interval());
            due.push(job);
        } else if let Some(started) = status.started {
            wait = wait.min(job.source.interval().saturating_sub(now.duration_since(started)));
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
        // Script runtimes cannot leave the thread that made them, so the poller keeps them: one per sheet, made again when the sheet
        // loads again, which also resets the `state` of its nodes.
        let mut runtimes: HashMap<String, (u64, ScriptRuntime)> = HashMap::new();
        loop {
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            follow_folder(&inner);
            expire(&inner, &mut next_retention);
            let tick = Instant::now();
            let (jobs, wait) = due(&mut inner.state());
            prefetch(&inner, &jobs, tick);
            poll(&inner, &jobs, &mut runtimes, tick);
            runtimes.retain(|id, _| inner.state().inbox.sheets.contains_key(id));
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
    if let Err(error) = inner.state().inbox.store.kv_prune(now) {
        tracing::warn!(%error, "inbox kv expiry failed");
    }
    match inner.state().inbox.store.prune(now, ARCHIVED_RETENTION_MS, EVENTS_PER_ITEM) {
        Ok(pruned) if pruned.items + pruned.events > 0 => tracing::info!(items = pruned.items, events = pruned.events, "inbox retention removed old rows"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "inbox retention failed"),
    }
}

/// `kv` as a script reads it, from the store. Each read takes the state lock for its own length and no longer, so a script never
/// runs under it.
struct StoreKv {
    inner: Arc<Inner>,
    sheet: String,
}

impl StoreKv {
    fn now(&self) -> i64 {
        (self.inner.options.clock)().timestamp().as_millisecond()
    }

    fn commit(&self, writes: &[KvWrite]) {
        let now = self.now();
        let rows: Vec<_> = writes.iter().map(|write| (write.node.clone(), write.key.clone(), write.value.clone(), write.ttl.map(|ttl| now.saturating_add(i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX))))).collect();
        if let Err(error) = self.inner.state().inbox.store.kv_commit(&self.sheet, &rows) {
            tracing::warn!(sheet = %self.sheet, %error, "cannot write the kv rows of a script call");
        }
    }
}

impl KvBackend for StoreKv {
    fn get(&mut self, node: &str, key: &str) -> Option<String> {
        let now = self.now();
        self.inner.state().inbox.store.kv_get(&self.sheet, node, key, now).unwrap_or_else(|error| {
            tracing::warn!(sheet = %self.sheet, %error, "cannot read a kv row");
            None
        })
    }

    fn keys(&mut self, node: &str, prefix: &str) -> Vec<String> {
        let now = self.now();
        self.inner.state().inbox.store.kv_keys(&self.sheet, node, prefix, now, 1000).unwrap_or_else(|error| {
            tracing::warn!(sheet = %self.sheet, %error, "cannot list kv keys");
            Vec::new()
        })
    }
}

/// What a poll's answer becomes after the sheet's graph: the items that reach an inbox, once each (when two branches send one id,
/// the message that arrived last decides its payload), and the item keys each inbox node takes.
struct Routed {
    items: Vec<Observation>,
    routes: Vec<(String, Vec<String>)>,
    run: route::Run,
}

fn route_snapshot(inner: &Arc<Inner>, job: &Job, runtime: &ScriptRuntime, messages: Vec<Value>) -> Routed {
    let store = Rc::new(RefCell::new(StoreKv { inner: inner.clone(), sheet: job.sheet.id.clone() }));
    let kv: Kv = store.clone();
    let sources = BTreeMap::from([(job.node.clone(), messages)]);
    let run = route::run(&job.sheet, runtime, &sources, &kv, &mut |writes| store.borrow().commit(writes));
    let mut items: Vec<Observation> = Vec::new();
    let mut routes = Vec::new();
    for address in &job.inboxes {
        let node = address.strip_prefix(&format!("{}/", job.sheet.id)).unwrap_or(address);
        let mut keys: Vec<String> = Vec::new();
        for message in run.landed.get(node).into_iter().flatten() {
            let observation = match route::observation(message, job.source.type_name(), &job.source.key_scope(&job.address)) {
                Ok(observation) => observation,
                Err(error) => {
                    tracing::warn!(inbox = %address, %error, "inbox dropped a message");
                    continue;
                }
            };
            if !keys.contains(&observation.key_id) {
                keys.push(observation.key_id.clone());
            }
            match items.iter_mut().find(|known| known.key_id == observation.key_id) {
                Some(known) => *known = observation,
                None => items.push(observation),
            }
        }
        routes.push((address.clone(), keys));
    }
    Routed { items, routes, run }
}

/// What one source's poll found, before the items its answer left out are looked up.
struct Observed {
    routed: Result<Routed, String>,
    /// The ids the source's answer held.
    answered: Vec<String>,
    /// The items, as (item id, key id), the source holds and its answer did not route to an inbox.
    missing: Vec<(String, String)>,
}

/// Polls the due sources. Each source's answer is routed first; then the GitHub items any of them no longer returns are looked up
/// together, once per item and host, before each source's snapshot is written.
fn poll(inner: &Arc<Inner>, jobs: &[Job], runtimes: &mut HashMap<String, (u64, ScriptRuntime)>, now: Instant) {
    let mut observed = Vec::new();
    for job in jobs {
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        observed.push(observe(inner, job, runtimes, now));
    }
    let looked_up = look_up_missing(inner, jobs, &observed);
    for (job, observed) in jobs.iter().zip(observed) {
        let verdicts = verdicts(job, &observed, &looked_up);
        settle(inner, job, observed.routed, &verdicts);
    }
}

fn observe(inner: &Arc<Inner>, job: &Job, runtimes: &mut HashMap<String, (u64, ScriptRuntime)>, now: Instant) -> Observed {
    let answer = fetch(inner, &job.source, max_age(job), now);
    let answered: Vec<String> = answer.iter().flatten().filter_map(|message| message["id"].as_str().map(str::to_owned)).collect();
    let routed = match answer {
        Ok(messages) => compiled(runtimes, job).map(|runtime| {
            inner.state().inbox.snapshots.insert(job.address.clone(), (format!("{:?}", job.source), messages.clone()));
            route_snapshot(inner, job, runtime, messages)
        }),
        Err(error) => Err(error),
    };
    let missing = match &routed {
        Ok(routed) => missing_items(inner, job, &routed.items),
        Err(_) => Vec::new(),
    };
    Observed { routed, answered, missing }
}

/// Writes a poll's outcome, unless the sheet reloaded since the job was made: its answer is for settings that are gone, and the
/// reload already queued a new poll.
fn settle(inner: &Arc<Inner>, job: &Job, routed: Result<Routed, String>, verdicts: &HashMap<String, Option<String>>) {
    let mut state = inner.state();
    if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
        return;
    }
    let now = now_ms();
    if let Ok(routed) = &routed {
        record_scripts(&mut state.inbox, &job.sheet, &routed.run.reports, now);
    }
    let outcome = routed.and_then(|routed| apply(&mut state, job, &routed, verdicts, now));
    if let Err(error) = &outcome {
        tracing::warn!(source = %job.address, %error, "inbox poll failed");
    }
    if let Some(status) = state.inbox.sources.get_mut(&job.address) {
        status.last_poll_at = Some(now);
        status.error = outcome.err();
    }
}

/// The sheet's compiled scripts, made again when the sheet loaded since.
fn compiled<'a>(runtimes: &'a mut HashMap<String, (u64, ScriptRuntime)>, job: &Job) -> Result<&'a ScriptRuntime, String> {
    let current = runtimes.get(&job.sheet.id).is_some_and(|(generation, _)| *generation == job.generation);
    if !current {
        runtimes.insert(job.sheet.id.clone(), (job.generation, route::compile(&job.sheet).map_err(|error| format!("scripts: {error}"))?));
    }
    Ok(&runtimes[&job.sheet.id].1)
}

/// Keeps what a run did to each script node: the time it last took a message, and its last error, which a run that reached it without
/// one clears.
fn record_scripts(inbox: &mut InboxState, sheet: &Sheet, reports: &BTreeMap<String, NodeReport>, now: i64) {
    for (node, _) in sheet.scripts() {
        let Some(report) = reports.get(&node.id).filter(|report| report.received > 0) else { continue };
        let status = inbox.scripts.entry(sheet.address(&node.id)).or_default();
        status.last_run_at = Some(now);
        status.error.clone_from(&report.error);
    }
}

/// The items this source holds, not archived, that `observations` leave out.
fn missing_items(inner: &Arc<Inner>, job: &Job, observations: &[Observation]) -> Vec<(String, String)> {
    let present: Vec<&str> = observations.iter().map(|o| o.key_id.as_str()).collect();
    let state = inner.state();
    if state.inbox.sources.get(&job.address).is_none_or(|status| status.signature != job.signature) {
        return Vec::new();
    }
    match state.inbox.store.absent_members(&job.address, &[]) {
        Ok(items) => items.into_iter().filter(|item| item.archived_at.is_none() && !present.contains(&item.key_id.as_str())).map(|item| (item.id, item.key_id)).collect(),
        Err(error) => {
            tracing::warn!(source = %job.address, %error, "cannot read the items a poll did not return");
            Vec::new()
        }
    }
}

/// The GitHub state of every item a github source no longer returns, by host, from one lookup per host.
fn look_up_missing(inner: &Inner, jobs: &[Job], observed: &[Observed]) -> HashMap<Option<String>, HashMap<ItemRef, Option<String>>> {
    let mut wanted: Vec<(Option<String>, Vec<ItemRef>)> = Vec::new();
    for (job, observed) in jobs.iter().zip(observed) {
        let Source::Github(github) = &job.source else { continue };
        let refs = observed.missing.iter().filter_map(|(_, key)| ItemRef::parse(key));
        match wanted.iter_mut().find(|(host, _)| *host == github.account) {
            Some((_, list)) => list.extend(refs),
            None => wanted.push((github.account.clone(), refs.collect())),
        }
    }
    wanted
        .into_iter()
        .filter(|(_, refs)| !refs.is_empty())
        .map(|(host, refs)| {
            let lookup = inner.github.lookup(&inner.options.gh_program, host.as_deref(), &refs);
            if let Some(error) = &lookup.error {
                tracing::warn!(host = host.as_deref().unwrap_or(::inbox::github::DEFAULT_HOST), %error, "inbox absence lookup failed");
            }
            (host, lookup.states)
        })
        .collect()
}

/// The state at the source of the items this source held and its answer no longer returns, by item id: `Some` for one the source
/// answered for, `None` for one it could not find. An item that has no entry stays as it is until a later poll.
///
/// A source that answers completely (`exec`) needs no lookup: what its answer leaves out has ended. GitHub's search returns a page of
/// the matches, so the poll looks its items up, and an item whose lookup failed has no entry.
fn verdicts(job: &Job, observed: &Observed, looked_up: &HashMap<Option<String>, HashMap<ItemRef, Option<String>>>) -> HashMap<String, Option<String>> {
    match &job.source {
        Source::Exec(_) => ::inbox::exec::absence_verdicts(&observed.missing, &observed.answered).into_iter().collect(),
        Source::Github(github) => {
            let Some(states) = looked_up.get(&github.account) else { return HashMap::new() };
            observed.missing.iter().filter_map(|(id, key)| Some((id.clone(), states.get(&ItemRef::parse(key)?)?.clone()))).collect()
        }
    }
}

/// Asks a source for its items, as the messages its answer holds. A github search answered no longer than `max_age` before `now`,
/// for any source, is not asked again.
fn fetch(inner: &Inner, source: &Source, max_age: Duration, now: Instant) -> Result<Vec<Value>, String> {
    match source {
        Source::Github(github) => {
            let answer = inner.github.search(&inner.options.gh_program, &SearchKey::of(github), max_age, now)?;
            Ok(answer.into_iter().map(|observation| observation.payload).collect())
        }
        Source::Exec(exec) => fetch_exec(exec),
    }
}

/// How old a github answer a poll accepts: half the interval, so an answer another source asked for counts at most that late, and
/// none after an `inbox.refresh`.
fn max_age(job: &Job) -> Duration {
    if job.refresh { Duration::ZERO } else { job.source.interval() / 2 }
}

/// Asks every github search due now in one go, before the jobs read their answers.
fn prefetch(inner: &Inner, jobs: &[Job], now: Instant) {
    let wanted: Vec<(SearchKey, Duration)> = jobs
        .iter()
        .filter_map(|job| match &job.source {
            Source::Github(github) => Some((SearchKey::of(github), max_age(job))),
            Source::Exec(_) => None,
        })
        .collect();
    inner.github.prefetch(&inner.options.gh_program, &wanted, now);
}

/// Runs an exec source's command on this machine, in the daemon's environment plus the node's `env`. A run fails whole: a
/// timeout, an exit code that is not 0, output over `MAX_OUTPUT` or output that is not the array `exec::parse_output` reads.
fn fetch_exec(exec: &Exec) -> Result<Vec<Value>, String> {
    let mut command = shell_command(&exec.command);
    command.envs(&exec.env);
    if let Some(cwd) = &exec.cwd {
        command.current_dir(crate::agent_sessions::expand_home(cwd));
    }
    let with_stderr = |detail: String, stderr: &[u8]| match ::inbox::exec::stderr_excerpt(stderr) {
        excerpt if excerpt.is_empty() => detail,
        excerpt => format!("{detail}: {excerpt}"),
    };
    // One byte over the limit tells an output that is too long from one that is exactly at it.
    let answer = capture_command_capped(command, None, exec.timeout, ::inbox::exec::MAX_OUTPUT + 1).map_err(|e| {
        if e.kind() == std::io::ErrorKind::TimedOut { format!("the command did not finish in {} ms and was stopped", exec.timeout.as_millis()) } else { format!("the command did not run: {e}") }
    })?;
    if answer.code != 0 {
        return Err(with_stderr(format!("the command exited with code {}", answer.code), &answer.stderr));
    }
    if answer.stdout.len() > ::inbox::exec::MAX_OUTPUT {
        return Err(with_stderr(format!("the output is over {} bytes", ::inbox::exec::MAX_OUTPUT), &answer.stderr));
    }
    ::inbox::exec::parse_output(&String::from_utf8_lossy(&answer.stdout)).map_err(|error| with_stderr(error, &answer.stderr))
}

#[cfg(not(windows))]
fn shell_command(line: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(line);
    command
}

/// Windows has no `sh`; `cmd /C` is its shell for one command line.
#[cfg(windows)]
fn shell_command(line: &str) -> Command {
    let mut command = Command::new("cmd");
    command.arg("/C").arg(line);
    command
}

/// Writes one poll's snapshot: the items, then the source's memberships replaced by the snapshot. A snapshot that fails halfway
/// leaves the memberships as they were, because they are written last.
///
/// An item the search no longer returns keeps its membership while it is archived (it shows in the archived list), and while the
/// source has not said what became of it. `verdicts` is that answer: its state goes through the classifier like any observation, so a
/// merged item archives; an item still open, or one the source cannot find, leaves the inbox.
fn apply(state: &mut State, job: &Job, routed: &Routed, verdicts: &HashMap<String, Option<String>>, now: i64) -> Result<(), String> {
    let store_failed = |e: InboxError| e.to_string();
    let mut ids: Vec<String> = Vec::new();
    let mut key_ids: HashMap<&str, String> = HashMap::new();
    let mut changed: Vec<String> = Vec::new();
    for observation in &routed.items {
        let (id, outcome) = state.inbox.store.upsert(observation, now).map_err(store_failed)?;
        key_ids.insert(&observation.key_id, id.clone());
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
    let routes: Vec<(String, Vec<String>)> = routed.routes.iter().map(|(inbox, keys)| (inbox.clone(), keys.iter().filter_map(|key| key_ids.get(key.as_str()).cloned()).collect())).collect();
    let mut touched = state.inbox.store.replace_source_routed(&job.address, &routes, &keep).map_err(store_failed)?;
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
